//! Paperless-ngx and Papra as places to file documents (docs/jmap-uwudocs.md), over their official
//! APIs. The errors are German sentences for the person; what a service answered never goes in.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use uwudocs_link::{IntakeHead, MAX_FILE};
use uwumail_store::{FilingKind, UwuDocsLink};

use crate::egress::{AssistClient, EgressError};
use crate::uwudocs::{FileError, safe_name};

const MAX_ANSWER: usize = 1024 * 1024;
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const SEND_TIMEOUT: Duration = Duration::from_secs(120);
/// How long to watch what Paperless-ngx does with a file it took.
const WATCH: Duration = Duration::from_secs(4);
const WATCH_PAUSE: Duration = Duration::from_millis(500);

/// One answer: the status, and the body when it was JSON.
type Answer = (u16, Value);

fn failed(text: impl Into<String>) -> FileError {
    FileError::Failed(text.into())
}

/// An API token as it may go into a header.
pub fn check_token(token: &str) -> Option<&str> {
    let token = token.trim();
    (!token.is_empty() && token.len() <= 512 && token.bytes().all(|b| b.is_ascii_graphic())).then_some(token)
}

/// A Papra organization's id (`org_…`) as it may go into a path.
pub fn check_organization(id: &str) -> Option<&str> {
    let id = id.trim();
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .then_some(id)
}

async fn call(
    http: &AssistClient,
    link: &UwuDocsLink,
    path: &str,
    form: Option<(String, Vec<u8>)>,
    timeout: Duration,
) -> Result<Answer, FileError> {
    let name = link.kind.name();
    let scheme = if link.kind == FilingKind::Paperless { "Token" } else { "Bearer" };
    let request = Request::builder()
        .uri(format!("{}{path}", link.url))
        .header(ACCEPT, "application/json")
        .header(AUTHORIZATION, format!("{scheme} {}", link.token));
    let request = match form {
        None => request.body(Full::default()),
        Some((content_type, body)) => {
            request.method("POST").header(CONTENT_TYPE, content_type).body(Full::new(Bytes::from(body)))
        }
    }
    .map_err(|_| failed("Die Adresse oder der Token ist ungültig."))?;
    let work = async {
        let response = http.send(request).await.map_err(|err| match err {
            // An http address on the internet is refused as unreachable, so both cases name the policy.
            EgressError::NotAllowed(_) => forbidden_address(name),
            _ if link.url.starts_with("http://") => forbidden_address(name),
            _ => failed(format!("{name} ist nicht erreichbar. Stimmt die Adresse, und ist das Zertifikat gültig?")),
        })?;
        let status = response.status().as_u16();
        let body = Limited::new(response.into_body(), MAX_ANSWER)
            .collect()
            .await
            .map_err(|_| failed(format!("Die Antwort von {name} ist abgebrochen oder zu groß.")))?
            .to_bytes();
        Ok((status, serde_json::from_slice(&body).unwrap_or_default()))
    };
    tokio::time::timeout(timeout, work)
        .await
        .unwrap_or_else(|_| Err(failed(format!("{name} hat nicht rechtzeitig geantwortet."))))
}

fn forbidden_address(name: &str) -> FileError {
    failed(format!(
        "{name} ist unter dieser Adresse nicht erreichbar oder nicht erlaubt. Adressen im lokalen Netz und http:// gehen nur, wenn der Admin Dokumentendienste im lokalen Netz erlaubt."
    ))
}

/// What a status other than success means for both services.
fn refused(kind: FilingKind, status: u16) -> FileError {
    let name = kind.name();
    failed(match status {
        300..=399 => format!(
            "Unter der Adresse wird nur weitergeleitet ({status}). Trage die Adresse ein, die {name} am Ende im Browser hat."
        ),
        401 => format!("{name} nimmt den Token nicht an. Ist er abgelaufen oder gelöscht?"),
        403 => format!("Der Token darf in {name} keine Dokumente anlegen (403)."),
        404 => format!("Unter der Adresse antwortet {name} nicht (404). Stimmt die Adresse, und ist {name} aktuell?"),
        413 => format!("Die Datei ist zu groß für {name} oder den Proxy davor."),
        429 => format!("{name} hat gerade zu viele Anfragen (429). Versuche es später noch einmal."),
        _ => format!("{name} antwortet mit einem Fehler ({status})."),
    })
}

/// Whether the service is there and takes the token, with requests that only read.
pub async fn check(http: &AssistClient, link: &UwuDocsLink) -> Result<(), FileError> {
    let get = |path: String| async move { call(http, link, &path, None, CHECK_TIMEOUT).await };
    let not_there = || failed(format!("Unter der Adresse antwortet nicht {}. Stimmt sie?", link.kind.name()));
    if link.kind == FilingKind::Paperless {
        // Any signed-in user may read these; whether the token may add documents shows only when filing.
        return match get("/api/statistics/".into()).await? {
            (200, answer) if answer["documents_total"].is_number() => Ok(()),
            (200, _) => Err(not_there()),
            (403, _) => Err(refused(link.kind, 401)),
            (status, _) => Err(refused(link.kind, status)),
        };
    }
    let permissions = match get("/api/api-keys/current".into()).await? {
        (200, answer) => answer["apiKey"]["permissions"].as_array().cloned().ok_or_else(not_there)?,
        (status, _) => return Err(refused(link.kind, status)),
    };
    if !permissions.iter().any(|p| p == "documents:create") {
        return Err(failed("Dem API-Schlüssel fehlt in Papra das Recht, Dokumente anzulegen (documents:create)."));
    }
    if permissions.iter().any(|p| p == "organizations:read") {
        match get(format!("/api/organizations/{}", link.organization_id.as_deref().unwrap_or_default())).await?.0 {
            200 => {}
            400 | 403 | 404 => {
                return Err(failed("Diese Organisation gibt es in Papra nicht, oder du gehörst nicht dazu."));
            }
            status => return Err(refused(link.kind, status)),
        }
    }
    Ok(())
}

/// Puts one file into the service.
pub async fn send(http: &AssistClient, link: &UwuDocsLink, head: &IntakeHead, bytes: &[u8]) -> Result<(), FileError> {
    let name = link.kind.name();
    if bytes.len() > MAX_FILE {
        return Err(failed(format!("Die Datei ist größer als 100 MiB; so große gehen nicht an {name}.")));
    }
    let paperless = link.kind == FilingKind::Paperless;
    let (path, field) = if paperless {
        ("/api/documents/post_document/".to_owned(), "document")
    } else {
        let organization = link.organization_id.as_deref().unwrap_or_default();
        (format!("/api/organizations/{organization}/documents"), "file")
    };
    let created = chrono::DateTime::from_timestamp(head.created_at, 0).filter(|_| paperless).map(|at| at.to_rfc3339());
    // Paperless-ngx takes a file for a mail by its first line, and knows neither DKIM-Signature nor
    // Authentication-Results there: it would file the raw source as plain text.
    let mail = paperless && head.content_type == "message/rfc822";
    let bytes = if mail && !bytes.starts_with(b"Received:") {
        [b"Return-Path: <>\r\n", bytes].concat()
    } else {
        bytes.to_vec()
    };
    let form = multipart(field, head, created.as_deref(), &bytes)?;
    match call(http, link, &path, Some(form), SEND_TIMEOUT).await? {
        (200..=299, answer) if paperless => match answer.as_str() {
            Some(task) => watch(http, link, task, mail).await,
            None => Err(failed(format!("Unter der Adresse antwortet nicht {name}. Stimmt sie?"))),
        },
        (200..=299, answer) if answer["document"].is_object() => Ok(()),
        (200..=299, _) => Err(failed(format!("Unter der Adresse antwortet nicht {name}. Stimmt sie?"))),
        (400, _) if mail => Err(failed(
            "Paperless-ngx nimmt ganze Mails nur an, wenn dort die Verarbeitung von E-Mails eingeschaltet ist (Tika und Gotenberg). Anhänge wie PDFs kannst du trotzdem einzeln ablegen.",
        )),
        (400, _) => Err(failed(format!("{name} lehnt die Datei ab. Vermutlich kennt es diesen Dateityp nicht."))),
        (409, _) => Err(FileError::AlreadyThere),
        (403, _) if !paperless => Err(failed(
            "Papra lehnt die Datei ab (403): Entweder gehörst du nicht mehr zur Organisation, oder ihr Speicher ist voll.",
        )),
        (status, _) => Err(refused(link.kind, status)),
    }
}

/// Paperless-ngx reads a file only after it took it, and refuses a duplicate only then.
// shortcut: watches a few seconds only, a failure after that shows just in Paperless-ngx; note the task
// and ask again later if people miss it.
async fn watch(http: &AssistClient, link: &UwuDocsLink, task: &str, mail: bool) -> Result<(), FileError> {
    if check_organization(task).is_none() {
        return Ok(());
    }
    let until = tokio::time::Instant::now() + WATCH;
    let path = format!("/api/tasks/?task_id={task}");
    loop {
        // A token without the right to see tasks, or no answer: the file was taken all the same.
        let Ok((200, answer)) = call(http, link, &path, None, WATCH).await else { return Ok(()) };
        // A list up to API version 9, pages since version 10.
        let found = if answer.is_array() { &answer[0] } else { &answer["results"][0] };
        match found["status"].as_str().unwrap_or_default().to_ascii_lowercase().as_str() {
            "success" => return Ok(()),
            "failure" => {
                let duplicate = found["result_data"]["duplicate_of"].is_number()
                    || found["result"].as_str().is_some_and(|text| text.contains("It is a duplicate of"));
                return Err(if duplicate {
                    FileError::AlreadyThere
                } else if mail {
                    failed(
                        "Paperless-ngx hat die Mail angenommen, konnte sie aber nicht verarbeiten. Ganze Mails brauchen dort Tika und Gotenberg; den Grund zeigt es unter „Dateiaufgaben“. Anhänge wie PDFs kannst du einzeln ablegen.",
                    )
                } else {
                    failed(
                        "Paperless-ngx hat die Datei angenommen, konnte sie aber nicht verarbeiten. Den Grund zeigt es unter „Dateiaufgaben“.",
                    )
                });
            }
            _ => {}
        }
        if tokio::time::Instant::now() + WATCH_PAUSE >= until {
            return Ok(());
        }
        tokio::time::sleep(WATCH_PAUSE).await;
    }
}

/// The content type and body of a form with the file in `field`.
fn multipart(
    field: &str,
    head: &IntakeHead,
    created: Option<&str>,
    bytes: &[u8],
) -> Result<(String, Vec<u8>), FileError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| failed("Der Server konnte die Datei nicht vorbereiten."))?;
    let boundary = format!("uwumail-{}", hex::encode(random));
    // Both come from the mail: nothing in them may end the header.
    let filename = safe_name(&head.filename);
    let content_type = Some(head.content_type.as_str())
        .filter(|t| t.contains('/') && t.bytes().all(|b| b.is_ascii_graphic()))
        .unwrap_or("application/octet-stream");
    let mut body = Vec::with_capacity(bytes.len() + 1024);
    if let Some(created) = created {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"created\"\r\n\r\n{created}\r\n").as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_from_a_mail_or_a_form_breaks_out_of_a_header() {
        assert_eq!(check_token(" abc123 "), Some("abc123"));
        assert!(check_token("a b").is_none() && check_token("a\r\nX: y").is_none() && check_token("").is_none());
        assert_eq!(check_organization("org_abc-1"), Some("org_abc-1"));
        assert!(check_organization("../x").is_none() && check_organization("").is_none());

        let head = IntakeHead {
            filename: "a\"\r\nX: y.pdf".into(),
            content_type: "text/plain\r\nX: y".into(),
            created_at: 0,
            source: None,
        };
        let (_, body) = multipart("file", &head, None, b"x").unwrap();
        let body = String::from_utf8(body).unwrap();
        assert!(
            body.contains("filename=\"a___X_ y.pdf\"\r\nContent-Type: application/octet-stream\r\n\r\nx\r\n"),
            "{body}"
        );
    }
}
