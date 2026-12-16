//! Filing mail and attachments into UwUDocs (docs/jmap-uwudocs.md). UwUDocs pairs with a code
//! that names its address, its transport key, an intake token and the owner's intake key. Each
//! file is framed with its head and sealed to the intake key, so UwUDocs can read it only once the
//! owner logs in; that goes in a request sealed to the pinned transport key, so plain `http://`
//! or a proxy in between learns nothing and cannot answer in UwUDocs' place.

pub mod crypto;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod wire;

use std::collections::HashMap;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::Deserialize;
use zeroize::Zeroizing;

pub use wire::IntakeHead;
use wire::{RequestHead, ResponseHead, frame, unframe};

/// What UwUDocs takes in one file.
pub const MAX_FILE: usize = 100 * 1024 * 1024;
/// UwUDocs' reply to an intake is a few bytes; anything near this is not UwUDocs.
const MAX_REPLY: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
const CODE_PREFIX: &str = "uwudocs1:";

/// Where and how to file: from a pairing code, the URL perhaps changed afterwards.
#[derive(Clone)]
pub struct Link {
    /// Without a trailing slash.
    pub url: String,
    pub server_key: [u8; 32],
    pub intake_key: [u8; 32],
    pub token: Zeroizing<String>,
}

// The token stays out of logs.
impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link").field("url", &self.url).finish_non_exhaustive()
    }
}

/// Reads a pairing code: `uwudocs1:` and base64url (no padding) of
/// `{"url", "key", "token", "intake"}`. The error is a sentence for the person who pasted it.
pub fn parse_code(code: &str) -> Result<Link, &'static str> {
    #[derive(Deserialize)]
    struct Code {
        url: String,
        key: String,
        token: String,
        intake: String,
    }
    const BROKEN: &str = "Der Verbindungscode ist unvollständig oder beschädigt. Kopiere ihn noch einmal aus UwUDocs.";
    let rest = code
        .trim()
        .strip_prefix(CODE_PREFIX)
        .ok_or("Das ist kein Verbindungscode von UwUDocs (er beginnt mit „uwudocs1:“).")?;
    let json = Zeroizing::new(data_encoding::BASE64URL_NOPAD.decode(rest.as_bytes()).map_err(|_| BROKEN)?);
    let code: Code = serde_json::from_slice(&json).map_err(|_| BROKEN)?;
    let token = Zeroizing::new(code.token);
    // It goes into a header: visible ASCII only.
    if token.is_empty() || token.len() > 512 || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(BROKEN);
    }
    Ok(Link {
        url: check_url(&code.url)?,
        server_key: key_from_hex(&code.key).ok_or("Der Serverschlüssel im Verbindungscode ist ungültig.")?,
        intake_key: key_from_hex(&code.intake).ok_or("Der Eingangsschlüssel im Verbindungscode ist ungültig.")?,
        token,
    })
}

/// Writes a pairing code, as UwUDocs does; for tests.
pub fn encode_code(url: &str, server_key: &[u8], token: &str, intake_key: &[u8]) -> String {
    let json = serde_json::json!({ "url": url, "key": hex::encode(server_key), "token": token, "intake": hex::encode(intake_key) });
    format!("{CODE_PREFIX}{}", data_encoding::BASE64URL_NOPAD.encode(json.to_string().as_bytes()))
}

/// UwUDocs' address, as `http://` or `https://` with a host and no credentials, query or
/// fragment, without a trailing slash.
pub fn check_url(url: &str) -> Result<String, &'static str> {
    const BAD: &str =
        "Die Adresse von UwUDocs muss mit https:// oder http:// beginnen, z. B. https://docs.example.com.";
    let url = url.trim().trim_end_matches('/');
    let parsed = url::Url::parse(url).map_err(|_| BAD)?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || url.len() > 2048
    {
        return Err(BAD);
    }
    Ok(url.to_owned())
}

/// A 32-byte key as hex.
pub fn key_from_hex(text: &str) -> Option<[u8; 32]> {
    hex::decode(text.trim()).ok()?.try_into().ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// UwUDocs could not be reached or did not answer in time.
    Network(String),
    TooLarge,
    /// UwUDocs refused. `sealed` is false when the refusal came unsealed (a proxy, or UwUDocs
    /// before opening the request): not authenticated, and often temporary.
    Refused {
        status: u16,
        message: String,
        sealed: bool,
    },
    /// The reply did not open or made no sense: another server, or a changed key.
    Protocol(&'static str),
}

impl SendError {
    /// Whether trying again later may help.
    pub fn is_temporary(&self) -> bool {
        match self {
            SendError::Network(_) => true,
            SendError::Refused { status, sealed, .. } => !sealed || *status >= 500 || *status == 429,
            SendError::TooLarge | SendError::Protocol(_) => false,
        }
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SendError::Network(e) => write!(f, "UwUDocs ist nicht erreichbar: {e}"),
            SendError::TooLarge => f.write_str("Die Datei ist größer als 100 MiB; so große nimmt UwUDocs nicht an."),
            SendError::Refused { status: 401, sealed: true, .. } => f.write_str(
                "UwUDocs kennt diese Verbindung nicht mehr (in UwUDocs getrennt?). Verbinde UwUMail mit einem neuen Code.",
            ),
            SendError::Refused { status: 409, sealed: true, .. } => f.write_str(
                "Der Eingang von UwUDocs ist voll. Melde dich in UwUDocs an, damit die wartenden Dateien übernommen werden.",
            ),
            SendError::Refused { status, message, sealed: true } => {
                write!(f, "UwUDocs lehnt die Datei ab ({status}): {message}")
            }
            SendError::Refused { status, sealed: false, .. } => {
                write!(f, "Unter der Adresse antwortet nicht UwUDocs, oder es ist gerade beschäftigt ({status}).")
            }
            SendError::Protocol(e) => write!(
                f,
                "Unerwartete Antwort: {e}. Stimmt die Adresse? Wurde UwUDocs neu aufgesetzt, verbinde mit einem neuen Code."
            ),
        }
    }
}

impl std::error::Error for SendError {}

fn tls_config() -> rustls::ClientConfig {
    let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the default TLS versions")
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The error and what caused it, as one line.
fn chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

/// Puts one file into the owner's UwUDocs intake.
pub async fn send(link: &Link, head: IntakeHead, bytes: &[u8]) -> Result<(), SendError> {
    if bytes.len() > MAX_FILE {
        return Err(SendError::TooLarge);
    }
    let head = serde_json::to_vec(&head).expect("serializable head");
    let plain = Zeroizing::new(frame(&head, bytes));
    let (sealed, _) = crypto::seal_request(&link.intake_key, &plain)
        .map_err(|_| SendError::Protocol("Eingangsschlüssel ungültig"))?;
    drop(plain);
    let request = RequestHead {
        method: "POST".into(),
        path: "/api/intake".into(),
        headers: HashMap::from([("x-intake-token".to_owned(), link.token.to_string())]),
        ts: now(),
    };
    let request = Zeroizing::new(serde_json::to_vec(&request).expect("serializable head"));
    let plain = Zeroizing::new(frame(&request, &sealed));
    drop(sealed);
    let (wire, reply_key) =
        crypto::seal_request(&link.server_key, &plain).map_err(|_| SendError::Protocol("Serverschlüssel ungültig"))?;
    drop(plain);

    let mut http = HttpConnector::new();
    http.set_connect_timeout(Some(CONNECT_TIMEOUT));
    http.enforce_http(false);
    let connector = hyper_rustls::HttpsConnectorBuilder::new()
        .with_tls_config(tls_config())
        .https_or_http()
        .enable_http1()
        .wrap_connector(http);
    let client = Client::builder(TokioExecutor::new()).build(connector);
    let length = wire.len();
    let request = Request::post(format!("{}/api/sealed", link.url))
        .header("content-type", "application/octet-stream")
        .header("content-length", length)
        .body(Full::new(Bytes::from(wire)))
        .map_err(|_| SendError::Network("die Adresse ist ungültig".into()))?;
    let work = async {
        let response = client.request(request).await.map_err(|err| SendError::Network(chain(&err)))?;
        let status = response.status();
        let body = Limited::new(response.into_body(), MAX_REPLY)
            .collect()
            .await
            .map_err(|err| SendError::Network(chain(&*err)))?
            .to_bytes();
        if !status.is_success() {
            return Err(SendError::Refused { status: status.as_u16(), message: String::new(), sealed: false });
        }
        let plain = reply_key.open(&body).map_err(|_| SendError::Protocol("Antwort nicht vom gepinnten Server"))?;
        let (head, body) = unframe(&plain).ok_or(SendError::Protocol("Antwort beschädigt"))?;
        let head: ResponseHead = serde_json::from_slice(head).map_err(|_| SendError::Protocol("Antwort beschädigt"))?;
        if (200..300).contains(&head.status) {
            return Ok(());
        }
        let message = serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(200).collect());
        Err(SendError::Refused { status: head.status, message, sealed: true })
    };
    tokio::time::timeout(REQUEST_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err(SendError::Network("keine Antwort innerhalb von 120 Sekunden".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_codes() {
        let code = encode_code("https://docs.example.com/", &[1; 32], "tok-en_1", &[2; 32]);
        let link = parse_code(&format!("  {code}\n")).unwrap();
        assert_eq!(link.url, "https://docs.example.com");
        assert_eq!((link.server_key, link.intake_key, link.token.as_str()), ([1; 32], [2; 32], "tok-en_1"));
        assert!(!format!("{link:?}").contains("tok-en_1"));

        assert!(parse_code("uwudocs2:abc").unwrap_err().contains("kein Verbindungscode"));
        assert!(parse_code("uwudocs1:%%%").unwrap_err().contains("beschädigt"));
        assert!(parse_code(&code[..code.len() - 4]).unwrap_err().contains("beschädigt"));
        let short = encode_code("https://docs.example.com", &[1; 16], "t", &[2; 32]);
        assert!(parse_code(&short).unwrap_err().contains("Serverschlüssel"));
        let intake = encode_code("https://docs.example.com", &[1; 32], "t", &[2; 33]);
        assert!(parse_code(&intake).unwrap_err().contains("Eingangsschlüssel"));
        for url in [
            "ftp://docs.example.com",
            "docs.example.com",
            "https://a:b@docs.example.com",
            "https://docs.example.com/?x",
        ] {
            let bad = encode_code(url, &[1; 32], "t", &[2; 32]);
            assert!(parse_code(&bad).unwrap_err().contains("Adresse"), "{url}");
        }
        let token = encode_code("https://docs.example.com", &[1; 32], "a b", &[2; 32]);
        assert!(parse_code(&token).is_err());
        assert_eq!(check_url("http://192.0.2.7:8080/").unwrap(), "http://192.0.2.7:8080");
    }

    #[tokio::test]
    async fn files_go_into_the_intake_sealed_twice() {
        let docs = fake::Fake::start("intake-token").await;
        let link = parse_code(&docs.code).unwrap();
        let head = IntakeHead {
            filename: "Rechnung.pdf".into(),
            content_type: "application/pdf".into(),
            created_at: 7,
            source: None,
        };
        send(&link, head.clone(), b"%PDF-1.4\n").await.unwrap();
        assert_eq!(docs.received(), vec![(head.clone(), b"%PDF-1.4\n".to_vec())]);

        // A revoked token: UwUDocs answers sealed, and that is not worth trying again.
        let revoked = Link { token: Zeroizing::new("other".into()), ..link.clone() };
        let err = send(&revoked, head.clone(), b"x").await.unwrap_err();
        assert_eq!(err, SendError::Refused { status: 401, message: "unauthorized".into(), sealed: true });
        assert!(!err.is_temporary());

        // Another transport key (a new UwUDocs, or someone in between) is never trusted.
        let wrong = Link { server_key: [9; 32], ..link.clone() };
        assert!(matches!(send(&wrong, head.clone(), b"x").await, Err(SendError::Refused { sealed: false, .. })));
        assert_eq!(docs.received().len(), 1);

        let big = vec![0; MAX_FILE + 1];
        assert_eq!(send(&link, head, &big).await, Err(SendError::TooLarge));
    }
}
