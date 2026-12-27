//! A small SMTP client for delivering to other servers and relays.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{Instant, timeout};
use tokio_rustls::TlsConnector;

use crate::Context;
use crate::stream::{BoxIo, Stream};

/// Makes the connections to other servers, for delivery and for the checks. Without one, they
/// start from this machine.
pub trait Connector: Send + Sync {
    /// Connects to `address`, giving up after `limit`.
    fn connect(
        &self,
        address: SocketAddr,
        limit: Duration,
    ) -> Pin<Box<dyn Future<Output = std::io::Result<BoxIo>> + Send + '_>>;
}

/// A plain TCP connection from this machine.
pub async fn connect_directly(address: SocketAddr, limit: Duration) -> std::io::Result<BoxIo> {
    Ok(Box::new(tcp(address, limit).await?))
}

async fn tcp(address: SocketAddr, limit: Duration) -> std::io::Result<TcpStream> {
    let socket = timeout(limit, TcpStream::connect(address)).await.map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, format!("connecting to {address} timed out"))
    })??;
    let _ = socket.set_nodelay(true);
    Ok(socket)
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub code: u16,
    pub text: String,
}

impl Reply {
    pub fn is_positive(&self) -> bool {
        (200..400).contains(&self.code)
    }

    pub fn is_permanent(&self) -> bool {
        self.code >= 500
    }
}

impl std::fmt::Display for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.code, self.text)
    }
}

#[derive(Debug, Default, Clone)]
pub struct Capabilities {
    pub starttls: bool,
    pub size: Option<usize>,
    pub smtputf8: bool,
    pub eight_bit_mime: bool,
}

pub struct Client {
    stream: Stream,
    pending: Vec<u8>,
    command_timeout: Duration,
    /// When the commands of the whole session have to be done; the message itself has its own limit.
    deadline: Option<Instant>,
    /// The last EHLO offered `AUTH LOGIN` but not `PLAIN`.
    login_only: bool,
    /// The address the connection leaves from, when it starts on this machine.
    local_ip: Option<IpAddr>,
}

impl Client {
    /// Connects through the server's [`Connector`], if it has one.
    pub async fn connect(
        ctx: &Context,
        addr: SocketAddr,
        connect_timeout: Duration,
        command_timeout: Duration,
    ) -> std::io::Result<Client> {
        let (stream, local_ip) = match ctx.connector() {
            Some(connector) => (connector.connect(addr, connect_timeout).await?, None),
            None => {
                let socket = tcp(addr, connect_timeout).await?;
                let local_ip = socket.local_addr().ok().map(|local| local.ip());
                (Box::new(socket) as BoxIo, local_ip)
            }
        };
        Ok(Client {
            stream: Stream::Plain(stream),
            pending: Vec::new(),
            command_timeout,
            deadline: None,
            login_only: false,
            local_ip,
        })
    }

    /// Ends the session at `deadline`, however busy the other side keeps it.
    pub fn until(mut self, deadline: Instant) -> Client {
        self.deadline = Some(deadline);
        self
    }

    /// How long the next command may take.
    fn command_limit(&self) -> Duration {
        self.deadline.map_or(self.command_timeout, |deadline| {
            self.command_timeout.min(deadline.saturating_duration_since(Instant::now()))
        })
    }

    /// The address the connection leaves from, if it starts on this machine.
    pub fn local_ip(&self) -> Option<IpAddr> {
        self.local_ip
    }

    pub fn is_tls(&self) -> bool {
        self.stream.is_tls()
    }

    /// Upgrades the connection to TLS (after STARTTLS, or right away for implicit TLS).
    pub async fn tls_handshake(self, config: Arc<ClientConfig>, host: &str) -> std::io::Result<Client> {
        let Client { stream, pending, command_timeout, deadline, login_only, local_ip } = self;
        let Stream::Plain(socket) = stream else {
            return Ok(Client { stream, pending, command_timeout, deadline, login_only, local_ip });
        };
        let name = ServerName::try_from(host.trim_end_matches('.').to_owned())
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))?;
        let tls = timeout(Duration::from_secs(30), TlsConnector::from(config).connect(name, socket))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "TLS handshake timed out"))??;
        // Nothing the server sent before the handshake may be trusted afterwards.
        let (stream, pending) = (Stream::Client(Box::new(tls)), Vec::new());
        Ok(Client { stream, pending, command_timeout, deadline, login_only, local_ip })
    }

    /// Reads one complete (possibly multi-line) reply.
    pub async fn read_reply(&mut self) -> std::io::Result<Reply> {
        self.read_reply_with(self.command_limit()).await
    }

    /// `limit` is for the whole reply: one that comes a few bytes at a time does not start it anew.
    pub async fn read_reply_with(&mut self, limit: Duration) -> std::io::Result<Reply> {
        timeout(limit, self.next_reply())
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "the server did not answer in time"))?
    }

    async fn next_reply(&mut self) -> std::io::Result<Reply> {
        let mut lines: Vec<String> = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line).trim_end().to_owned();
                if line.len() < 3 || !line.as_bytes()[..3].iter().all(u8::is_ascii_digit) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("bad SMTP reply: {line}"),
                    ));
                }
                let last = line.as_bytes().get(3) != Some(&b'-');
                lines.push(line);
                if last {
                    let code = lines[0][..3].parse().unwrap_or(0);
                    let text = lines.iter().map(|l| l.get(4..).unwrap_or_default()).collect::<Vec<_>>().join("\n");
                    return Ok(Reply { code, text });
                }
                if lines.len() > 100 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "SMTP reply too long"));
                }
            }
            if self.pending.len() > 64 * 1024 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "SMTP reply line too long"));
            }
            let read = self.stream.read(&mut buf).await?;
            if read == 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "the server closed the connection"));
            }
            self.pending.extend_from_slice(&buf[..read]);
        }
    }

    pub async fn send(&mut self, command: &str) -> std::io::Result<Reply> {
        self.write(command.as_bytes()).await?;
        self.read_reply().await
    }

    async fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        timeout(self.command_limit(), async {
            self.stream.write_all(bytes).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "sending to the server timed out"))?
    }

    pub async fn ehlo(&mut self, hostname: &str) -> std::io::Result<(Reply, Capabilities)> {
        let reply = self.send(&format!("EHLO {hostname}\r\n")).await?;
        let mut caps = Capabilities::default();
        let (mut plain, mut login) = (false, false);
        if reply.is_positive() {
            for line in reply.text.lines().skip(1) {
                let upper = line.to_ascii_uppercase();
                let mut words = upper.split_whitespace();
                match words.next() {
                    Some("STARTTLS") => caps.starttls = true,
                    Some("SMTPUTF8") => caps.smtputf8 = true,
                    Some("8BITMIME") => caps.eight_bit_mime = true,
                    Some("SIZE") => caps.size = words.next().and_then(|s| s.parse().ok()).filter(|&s| s > 0),
                    Some("AUTH") => {
                        for mechanism in words {
                            plain |= mechanism == "PLAIN";
                            login |= mechanism == "LOGIN";
                        }
                    }
                    _ => {}
                }
            }
        }
        self.login_only = login && !plain;
        Ok((reply, caps))
    }

    /// Logs in with a password: `AUTH PLAIN`, or `LOGIN` at a server that offers only that.
    pub async fn auth_password(&mut self, username: &str, password: &str) -> std::io::Result<Reply> {
        if self.login_only {
            let mut reply = self.send("AUTH LOGIN\r\n").await?;
            for answer in [username, password] {
                if reply.code != 334 {
                    return Ok(reply);
                }
                reply = self.send(&format!("{}\r\n", BASE64.encode(answer))).await?;
            }
            return Ok(reply);
        }
        let mut token = Vec::with_capacity(username.len() + password.len() + 2);
        token.push(0);
        token.extend_from_slice(username.as_bytes());
        token.push(0);
        token.extend_from_slice(password.as_bytes());
        self.send(&format!("AUTH PLAIN {}\r\n", BASE64.encode(token))).await
    }

    /// Logs in with an OAuth access token (SASL XOAUTH2), the way Microsoft and Google take one. A
    /// refused token is answered with a 334 carrying the reason; the empty line after it gets the final
    /// no.
    pub async fn auth_xoauth2(&mut self, username: &str, token: &str) -> std::io::Result<Reply> {
        let reply = self.send(&format!("AUTH XOAUTH2 {}\r\n", crate::provider_oauth::xoauth2(username, token))).await?;
        if reply.code == 334 {
            return self.send("\r\n").await;
        }
        Ok(reply)
    }

    /// Sends the message body after a 354 and returns the final reply.
    pub async fn data(&mut self, raw: &[u8], data_timeout: Duration) -> std::io::Result<Reply> {
        let body = dot_stuff(raw);
        timeout(data_timeout, async {
            self.stream.write_all(&body).await?;
            self.stream.flush().await
        })
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "sending the message timed out"))??;
        self.read_reply_with(data_timeout).await
    }

    pub async fn quit(mut self) {
        let _ = timeout(Duration::from_secs(5), self.send("QUIT\r\n")).await;
        let _ = self.stream.shutdown().await;
    }
}

/// Dot-stuffs a message and terminates it with `CRLF.CRLF`. A CR or LF on its own becomes CRLF
/// first: a receiver that takes one of them for the end of a line would otherwise see a line of
/// its own where this server saw none, and a lone `.` there ends the message early (SMTP
/// smuggling, security-audit-0.16.0 SMTP-9). RFC 5322 allows neither on its own.
pub fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 64);
    let mut line_start = true;
    let mut bytes = raw.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\r' | b'\n' => {
                if byte == b'\r' {
                    bytes.next_if_eq(&b'\n');
                }
                out.extend_from_slice(b"\r\n");
                line_start = true;
            }
            _ => {
                if line_start && byte == b'.' {
                    out.push(b'.');
                }
                out.push(byte);
                line_start = false;
            }
        }
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b".\r\n");
    out
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    use super::*;

    fn client_on(stream: tokio::io::DuplexStream) -> Client {
        Client {
            stream: Stream::Plain(Box::new(stream)),
            pending: Vec::new(),
            command_timeout: Duration::from_secs(5),
            local_ip: None,
            deadline: None,
            login_only: false,
        }
    }

    /// A server that sends a byte now and then stays inside no timeout for ever: the limit counts
    /// for the whole reply, and the deadline for the whole attempt.
    #[tokio::test(start_paused = true)]
    async fn a_reply_that_drips_in_runs_out_of_time() {
        async fn drip(limit: impl FnOnce(Client) -> Client) -> Duration {
            let (ours, mut theirs) = tokio::io::duplex(4096);
            let server = tokio::spawn(async move {
                while theirs.write_all(b"2").await.is_ok() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
            let begun = tokio::time::Instant::now();
            assert!(limit(client_on(ours)).send("NOOP").await.is_err());
            server.abort();
            begun.elapsed()
        }
        assert_eq!(drip(|client| client).await.as_secs(), 5);
        let soon = Instant::now() + Duration::from_secs(2);
        assert!(drip(move |client| client.until(soon)).await.as_secs() <= 2);
    }

    #[tokio::test]
    async fn a_server_that_only_offers_login_gets_login() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut heard = Vec::new();
            for reply in [
                "250-mx.example.net\r\n250 AUTH LOGIN\r\n",
                "334 VXNlcm5hbWU6\r\n",
                "334 UGFzc3dvcmQ6\r\n",
                "235 2.7.0 Accepted\r\n",
            ] {
                let mut line = String::new();
                theirs.read_line(&mut line).await.unwrap();
                heard.push(line);
                theirs.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
            heard
        });
        let mut client = client_on(ours);
        client.ehlo("mx.example.org").await.unwrap();
        assert_eq!(client.auth_password("mini", "secret").await.unwrap().code, 235);
        let heard = server.await.unwrap();
        assert_eq!(heard[1..], ["AUTH LOGIN\r\n", "bWluaQ==\r\n", "c2VjcmV0\r\n"]);
    }

    /// XOAUTH2 as Microsoft and Google answer it: 235 for a good token; for a bad one a 334 with the
    /// reason, the empty line the client owes it, and then the no.
    #[tokio::test]
    async fn xoauth2_logs_in_and_answers_the_error_challenge() {
        let (ours, theirs) = tokio::io::duplex(4096);
        let server = tokio::spawn(async move {
            let mut theirs = BufReader::new(theirs);
            let mut heard = Vec::new();
            for reply in [
                "235 2.7.0 Accepted\r\n",
                "334 eyJzdGF0dXMiOiI0MDEifQ==\r\n",
                "535 5.7.3 Authentication unsuccessful\r\n",
            ] {
                let mut line = String::new();
                theirs.read_line(&mut line).await.unwrap();
                heard.push(line);
                theirs.get_mut().write_all(reply.as_bytes()).await.unwrap();
            }
            heard
        });
        let mut client = client_on(ours);
        assert_eq!(client.auth_xoauth2("mini@example.org", "good").await.unwrap().code, 235);
        assert_eq!(client.auth_xoauth2("mini@example.org", "bad").await.unwrap().code, 535);
        let heard = server.await.unwrap();
        assert_eq!(
            heard[0],
            format!("AUTH XOAUTH2 {}\r\n", crate::provider_oauth::xoauth2("mini@example.org", "good"))
        );
        assert!(heard[1].starts_with("AUTH XOAUTH2 "));
        assert_eq!(heard[2], "\r\n", "the error challenge is answered with an empty line");
    }

    #[test]
    fn stuffs_dots_and_terminates() {
        assert_eq!(dot_stuff(b"a\r\n.b\r\n..c"), b"a\r\n..b\r\n...c\r\n.\r\n");
        assert_eq!(dot_stuff(b".\nx\n"), b"..\r\nx\r\n.\r\n");
    }

    #[test]
    fn a_lone_cr_or_lf_cannot_end_the_message_early() {
        // Every way a lax receiver could read a line holding only a dot is a stuffed line here.
        assert_eq!(dot_stuff(b"a\r.\rb"), b"a\r\n..\r\nb\r\n.\r\n");
        assert_eq!(dot_stuff(b"a\n.\r\nb"), b"a\r\n..\r\nb\r\n.\r\n");
        assert_eq!(dot_stuff(b"a\r\n.\rb\r"), b"a\r\n..\r\nb\r\n.\r\n");
        let sent = dot_stuff(b"x\r.\r\nMAIL FROM:<a@example.com>\n\r");
        let crs = sent.iter().filter(|b| **b == b'\r').count();
        let lfs = sent.iter().filter(|b| **b == b'\n').count();
        assert_eq!((crs, sent.windows(2).filter(|pair| pair == b"\r\n").count()), (lfs, lfs), "CRLF only");
        assert_eq!(sent.windows(5).filter(|w| w == b"\r\n.\r\n").count(), 1, "only the real end");
    }
}
