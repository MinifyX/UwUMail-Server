//! End-to-end IMAP sessions, as a mail app would talk to the server.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use uwumail_imap::Imap;
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget, NewAccount, Role, Store};

const PASSWORD: &str = "katzenpfote-123";

struct Server {
    imap: Imap,
    store: Store,
    account: i64,
    _dir: tempfile::TempDir,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    let account = store
        .create_account(NewAccount {
            address: "mini@example.org".into(),
            display_name: "Mini".into(),
            password: Some(PASSWORD.into()),
            role: Role::User,
            quota_bytes: 10 * 1024 * 1024,
            protocols: None,
        })
        .await
        .unwrap()
        .id;
    Server { imap: Imap::new(store.clone(), 1024 * 1024), store, account, _dir: dir }
}

async fn deliver(store: &Store, account: i64, subject: &str) -> u32 {
    let raw = format!(
        "From: Nyu <nyu@example.net>\r\nTo: Mini <mini@example.org>\r\nSubject: {subject}\r\nMessage-ID: <{}@example.net>\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHallo Mini, {subject}\r\n\
--b\r\nContent-Type: image/png; name=nyu.png\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--b--\r\n",
        subject.replace(' ', "-")
    );
    let request = IngestRequest {
        account_id: account,
        raw: raw.into_bytes(),
        mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
        keywords: vec![],
        received_at: None,
    };
    store.ingest(request).await.unwrap().uid as u32
}

struct Client {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
    next_tag: u32,
}

impl Client {
    async fn connect(server: &Server) -> Client {
        Client::connect_from(server, "192.0.2.7:40000").await
    }

    async fn connect_from(server: &Server, peer: &str) -> Client {
        let (client, connection) = tokio::io::duplex(4 * 1024 * 1024);
        let imap = server.imap.clone();
        let peer = peer.parse().unwrap();
        tokio::spawn(async move { imap.serve_connection(connection, peer).await });
        let (reader, writer) = tokio::io::split(client);
        let mut client = Client { reader: BufReader::new(reader), writer, next_tag: 1 };
        let greeting = client.line().await;
        assert!(greeting.starts_with("* OK [CAPABILITY IMAP4rev1"), "{greeting}");
        // The apps tell a UwUMail server by these words; changing them loses its accounts' pictures.
        assert!(greeting.trim_end().ends_with("] UwUMail IMAP ready"), "{greeting}");
        client
    }

    async fn login(server: &Server) -> Client {
        let mut client = Client::connect(server).await;
        let (_, done) = client.command(&format!("LOGIN mini@example.org \"{PASSWORD}\"")).await;
        assert!(done.contains("OK [CAPABILITY"), "{done}");
        client
    }

    /// One response line, with the data of any literals it carries inline.
    async fn line(&mut self) -> String {
        let mut text = Vec::new();
        loop {
            let mut line = Vec::new();
            let read = tokio::time::timeout(Duration::from_secs(10), self.reader.read_until(b'\n', &mut line))
                .await
                .expect("the server answered in time")
                .unwrap();
            assert!(read > 0, "the server hung up");
            text.extend_from_slice(&line);
            let trimmed = String::from_utf8_lossy(&line).trim_end().to_owned();
            let Some(size) =
                trimmed.strip_suffix('}').and_then(|s| s.rsplit_once('{')).and_then(|(_, n)| n.parse().ok())
            else {
                break;
            };
            let mut literal = vec![0u8; size];
            self.reader.read_exact(&mut literal).await.unwrap();
            text.extend_from_slice(&literal);
        }
        String::from_utf8_lossy(&text).trim_end().to_owned()
    }

    async fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).await.unwrap();
        self.writer.flush().await.unwrap();
    }

    /// Sends a command and returns the untagged answers and the tagged one.
    async fn command(&mut self, command: &str) -> (Vec<String>, String) {
        let tag = format!("t{}", self.next_tag);
        self.next_tag += 1;
        self.send(format!("{tag} {command}\r\n").as_bytes()).await;
        self.until_tagged(&tag).await
    }

    async fn until_tagged(&mut self, tag: &str) -> (Vec<String>, String) {
        let mut untagged = Vec::new();
        loop {
            let line = self.line().await;
            if line.starts_with(&format!("{tag} ")) {
                return (untagged, line);
            }
            untagged.push(line);
        }
    }
}

fn find<'a>(lines: &'a [String], needle: &str) -> &'a str {
    lines.iter().find(|line| line.contains(needle)).unwrap_or_else(|| panic!("no line with {needle:?} in {lines:#?}"))
}

fn number_after(text: &str, prefix: &str) -> u64 {
    let start = text.find(prefix).unwrap_or_else(|| panic!("{prefix} not in {text}")) + prefix.len();
    text[start..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

#[tokio::test]
async fn guesses_at_one_login_from_many_networks_are_spaced_out() {
    // security-audit-0.16.0 PROTOCOLS-8: ten wrong passwords for one login, each from a network of
    // its own, and the next try waits, even with the right password and from yet another network.
    let server = server().await;
    // At once, so the pause after each wrong password is waited out only once.
    let mut guesses = tokio::task::JoinSet::new();
    for network in 0..10 {
        let mut client = Client::connect_from(&server, &format!("198.51.100.{network}:40000")).await;
        guesses.spawn(async move { client.command("LOGIN mini@example.org wrong-password").await.1 });
    }
    while let Some(denied) = guesses.join_next().await {
        let denied = denied.unwrap();
        assert!(denied.contains("NO [AUTHENTICATIONFAILED]"), "{denied}");
    }
    let mut client = Client::connect_from(&server, "203.0.113.9:40000").await;
    let (_, refused) = client.command(&format!("LOGIN mini@example.org \"{PASSWORD}\"")).await;
    assert!(refused.contains("NO [UNAVAILABLE]"), "{refused}");

    // The count is the server's, not IMAP's own: wrong passwords at the portal or over SMTP count
    // here as well.
    let store = &server.store;
    let before = (0..10).map(|n| format!("2001:db8:{n}::1").parse().unwrap());
    for ip in before {
        store.auth_limiter().record_failure(ip, "nyu@example.org");
    }
    let (_, refused) = client.command("LOGIN nyu@example.org whatever-password").await;
    assert!(refused.contains("NO [UNAVAILABLE]"), "{refused}");
}

#[tokio::test]
async fn a_connection_that_does_not_log_in_is_closed_in_time() {
    // security-audit-0.16.0 PROTOCOLS-17: a NOOP every minute, or an AUTHENTICATE challenge nobody
    // answers, kept a connection slot before login for ever. The clock is the test's own.
    let server = server().await;
    tokio::time::pause();
    let mut busy = Client::connect(&server).await;
    // A NOOP a little less than a minute apart each, for three minutes; half a minute after the
    // last one the three minutes are over, long before a minute without a command would be.
    for wait in [59, 59, 59, 30] {
        busy.send(b"n NOOP\r\n").await;
        let answer = busy.line().await;
        assert!(answer.starts_with("n OK"), "{answer}");
        tokio::time::advance(Duration::from_secs(wait)).await;
    }
    let bye = busy.line().await;
    assert!(bye.starts_with("* BYE"), "NOOP after NOOP kept the connection: {bye}");

    let mut silent = Client::connect(&server).await;
    silent.send(b"a AUTHENTICATE PLAIN\r\n").await;
    assert_eq!(silent.line().await, "+");
    tokio::time::advance(Duration::from_secs(61)).await;
    let bye = silent.line().await;
    assert!(bye.starts_with("* BYE"), "{bye}");
}

#[tokio::test]
async fn apps_log_in_list_select_and_fetch() {
    let server = server().await;
    let mut client = Client::connect(&server).await;
    let (_, denied) = client.command("LOGIN mini@example.org falsch").await;
    assert!(denied.contains("NO [AUTHENTICATIONFAILED]"), "{denied}");
    let (_, early) = client.command("SELECT INBOX").await;
    assert!(early.contains("BAD"), "{early}");
    // AUTHENTICATE PLAIN with the initial response right away (SASL-IR).
    let plain = base64_plain("mini@example.org", PASSWORD);
    let (_, done) = client.command(&format!("AUTHENTICATE PLAIN {plain}")).await;
    assert!(done.contains("OK"), "{done}");

    let (lines, _) = client.command("LIST \"\" \"*\"").await;
    assert!(find(&lines, "\"INBOX\"").contains("\\HasNoChildren"));
    assert!(find(&lines, "\"Sent\"").contains("\\Sent"));
    assert!(find(&lines, "\"Junk\"").contains("\\Junk"));

    let first = deliver(&server.store, server.account, "Katzenfutter").await;
    let (lines, done) = client.command("SELECT INBOX").await;
    assert!(done.contains("OK [READ-WRITE]"), "{done}");
    find(&lines, "* 1 EXISTS");
    find(&lines, "[UIDVALIDITY ");
    find(&lines, "[HIGHESTMODSEQ ");
    find(&lines, "[UNSEEN 1]");

    let (lines, _) = client
        .command(&format!(
            "UID FETCH {first} (FLAGS RFC822.SIZE ENVELOPE BODYSTRUCTURE BODY.PEEK[HEADER.FIELDS (SUBJECT)])"
        ))
        .await;
    let fetched = find(&lines, "FETCH");
    assert!(fetched.starts_with(&format!("* 1 FETCH (UID {first} FLAGS () RFC822.SIZE ")), "{fetched}");
    assert!(fetched.contains("\"Katzenfutter\" ((\"Nyu\" NIL \"nyu\" \"example.net\"))"), "{fetched}");
    assert!(fetched.contains("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"utf-8\")"), "{fetched}");
    assert!(fetched.contains("\"MIXED\" (\"BOUNDARY\" \"b\")"), "{fetched}");
    assert!(fetched.contains("BODY[HEADER.FIELDS (SUBJECT)] {25}\r\nSubject: Katzenfutter\r\n\r\n"), "{fetched}");

    // Reading a part without PEEK marks the message as seen.
    let (lines, _) = client.command("FETCH 1 BODY[1]").await;
    let fetched = find(&lines, "FETCH");
    assert!(fetched.contains("BODY[1] {24}\r\nHallo Mini, Katzenfutter"), "{fetched}");
    assert!(fetched.contains("FLAGS (\\Seen)"), "{fetched}");
    let (lines, _) = client.command("FETCH 1 BODY.PEEK[2]<0.4>").await;
    assert!(find(&lines, "FETCH").contains("BODY[2]<0> {4}\r\niVBO"));

    let (_, done) = client.command("LOGOUT").await;
    assert!(done.contains("OK"));
}

#[tokio::test]
async fn append_store_search_move_and_expunge() {
    let server = server().await;
    let mut client = Client::login(&server).await;

    // A synchronizing literal waits for the server's go-ahead.
    let message = "From: mini@example.org\r\nTo: leni@example.org\r\nSubject: Entwurf\r\n\r\nNoch nicht fertig\r\n";
    client.send(format!("a1 APPEND Drafts (\\Draft) {{{}}}\r\n", message.len()).as_bytes()).await;
    assert!(client.line().await.starts_with("+ "));
    client.send(format!("{message}\r\n").as_bytes()).await;
    let (_, done) = client.until_tagged("a1").await;
    assert!(done.contains("OK [APPENDUID "), "{done}");
    // LITERAL+ needs no go-ahead.
    let second = "Subject: Zweiter Entwurf\r\n\r\nText\r\n";
    client.send(format!("a2 APPEND Drafts {{{}+}}\r\n{second}\r\n", second.len()).as_bytes()).await;
    let (_, done) = client.until_tagged("a2").await;
    assert!(done.contains("OK [APPENDUID "), "{done}");

    let (lines, _) = client.command("SELECT Drafts").await;
    find(&lines, "* 2 EXISTS");
    let (lines, done) = client.command("STORE 1 +FLAGS (\\Flagged $Forwarded)").await;
    assert!(done.contains("OK"), "{done}");
    assert!(find(&lines, "* 1 FETCH").contains("FLAGS (\\Draft \\Flagged $Forwarded)"));
    let (lines, _) = client.command("SEARCH FLAGGED").await;
    assert_eq!(find(&lines, "* SEARCH"), "* SEARCH 1");
    let (lines, _) = client.command("UID SEARCH RETURN (COUNT ALL) SUBJECT entwurf").await;
    assert!(find(&lines, "ESEARCH").ends_with(") UID COUNT 2 ALL 1:2"));
    let (lines, _) = client.command("SEARCH TEXT fertig").await;
    assert_eq!(find(&lines, "* SEARCH"), "* SEARCH 1");
    let (lines, _) = client.command("SEARCH HEADER TO LENI HEADER subject ENTWURF").await;
    assert_eq!(find(&lines, "* SEARCH"), "* SEARCH 1");
    // More keys than any mail app sends are refused (security-audit-0.16.0 PANIC-4).
    let (_, done) = client.command(&format!("SEARCH {}", vec!["HEADER X-A b"; 101].join(" "))).await;
    assert!(done.contains("BAD"), "{done}");

    let (_, done) = client.command("CREATE Projekte/UwUMail").await;
    assert!(done.contains("OK"), "{done}");
    let (lines, _) = client.command("LIST \"\" \"Projekte*\"").await;
    assert!(find(&lines, "\"Projekte\"").contains("\\HasChildren"));
    find(&lines, "\"Projekte/UwUMail\"");

    let (lines, done) = client.command("UID MOVE 1 Projekte/UwUMail").await;
    assert!(find(&lines, "[COPYUID ").ends_with("1 1] Moved"), "{lines:?}");
    find(&lines, "* 1 EXPUNGE");
    assert!(done.contains("OK"), "{done}");
    let (lines, _) = client.command("STATUS Projekte/UwUMail (MESSAGES UIDNEXT UNSEEN SIZE)").await;
    assert!(find(&lines, "* STATUS").contains("(MESSAGES 1 UIDNEXT 2 UNSEEN 1 SIZE "), "{lines:?}");

    let (_, done) = client.command("STORE 1 +FLAGS.SILENT (\\Deleted)").await;
    assert!(done.contains("OK"), "{done}");
    let (lines, done) = client.command("UID EXPUNGE 1:*").await;
    find(&lines, "* 1 EXPUNGE");
    assert!(done.contains("OK"), "{done}");
    let (lines, _) = client.command("STATUS Drafts (MESSAGES)").await;
    assert!(find(&lines, "* STATUS").contains("(MESSAGES 0)"));

    let (_, done) = client.command("RENAME Projekte/UwUMail Archiv/UwUMail").await;
    assert!(done.contains("OK"), "{done}");
    let (_, done) = client.command("DELETE Archiv/UwUMail").await;
    assert!(done.contains("OK"), "{done}");
    let (_, done) = client.command("SELECT Archiv/UwUMail").await;
    assert!(done.contains("NO [NONEXISTENT]"), "{done}");
    let (lines, _) = client.command("GETQUOTAROOT INBOX").await;
    find(&lines, "* QUOTAROOT \"INBOX\" \"\"");
    assert!(find(&lines, "* QUOTA ").contains("(STORAGE "));
}

#[tokio::test]
async fn changes_arrive_while_idling_and_through_qresync() {
    let server = server().await;
    let mut client = Client::login(&server).await;
    let (lines, _) = client.command("ENABLE QRESYNC").await;
    assert_eq!(find(&lines, "ENABLED"), "* ENABLED QRESYNC");
    let first = deliver(&server.store, server.account, "eins").await;
    let second = deliver(&server.store, server.account, "zwei").await;
    let (lines, _) = client.command("SELECT INBOX").await;
    let validity = number_after(find(&lines, "UIDVALIDITY"), "UIDVALIDITY ");
    let modseq = number_after(find(&lines, "HIGHESTMODSEQ"), "HIGHESTMODSEQ ");

    // Another app flags one message and deletes the other while this one is idle.
    client.send(b"i1 IDLE\r\n").await;
    assert!(client.line().await.starts_with("+ "));
    let mut other = Client::login(&server).await;
    other.command("SELECT INBOX").await;
    other.command(&format!("UID STORE {first} +FLAGS (\\Flagged)")).await;
    let line = client.line().await;
    assert!(line.starts_with("* 1 FETCH (FLAGS (\\Flagged) UID 1 MODSEQ ("), "{line}");
    other.command(&format!("UID STORE {second} +FLAGS (\\Deleted)")).await;
    other.command("EXPUNGE").await;
    let mut seen = Vec::new();
    while !seen.iter().any(|line: &String| line.starts_with("* VANISHED")) {
        seen.push(client.line().await);
    }
    assert!(seen.contains(&format!("* VANISHED {second}")), "{seen:?}");
    let third = deliver(&server.store, server.account, "drei").await;
    let mut seen = Vec::new();
    while !seen.iter().any(|line: &String| line.contains("EXISTS")) {
        seen.push(client.line().await);
    }
    assert!(seen.contains(&"* 2 EXISTS".to_owned()), "{seen:?}");
    client.send(b"DONE\r\n").await;
    let (_, done) = client.until_tagged("i1").await;
    assert!(done.contains("OK"), "{done}");

    // Coming back later with the old state.
    let mut later = Client::login(&server).await;
    later.command("ENABLE QRESYNC").await;
    let (lines, _) = later.command(&format!("SELECT INBOX (QRESYNC ({validity} {modseq} 1:{second}))")).await;
    find(&lines, &format!("* VANISHED (EARLIER) {second}"));
    assert!(find(&lines, &format!("UID {first} ")).contains("FLAGS (\\Flagged)"));
    let (lines, _) = later.command(&format!("UID FETCH 1:* (FLAGS) (CHANGEDSINCE {modseq} VANISHED)")).await;
    find(&lines, &format!("* VANISHED (EARLIER) {second}"));
    find(&lines, &format!("UID {third} "));
}

#[tokio::test]
async fn mailbox_names_are_modified_utf7_until_the_client_takes_utf8() {
    let server = server().await;
    let mut client = Client::login(&server).await;
    let (_, done) = client.command("CREATE \"Entw&APw-rfe/Gr&APwA3w-e\"").await;
    assert!(done.contains("OK"), "{done}");
    let (lines, _) = client.command("LIST \"\" \"Entw*\"").await;
    find(&lines, "\"Entw&APw-rfe/Gr&APwA3w-e\"");
    client.command("ENABLE UTF8=ACCEPT").await;
    let (lines, _) = client.command("LIST \"\" \"Entw*\"").await;
    find(&lines, "\"Entwürfe/Grüße\"");
    let (_, done) = client.command("SELECT \"Entwürfe/Grüße\"").await;
    assert!(done.contains("OK"), "{done}");
}

/// security-audit-0.8.0 A-1: a LIST pattern built to make a backtracking matcher run for ever, against
/// a long name of the account's own, is answered in time.
#[tokio::test]
async fn a_hostile_list_pattern_is_answered_in_time() {
    let server = server().await;
    let mut client = Client::login(&server).await;
    let (_, done) = client.command(&format!("CREATE \"{}\"", "a".repeat(255))).await;
    assert!(done.contains("OK"), "{done}");
    let (lines, done) = client.command(&format!("LIST \"\" \"{}b\"", "*a".repeat(127))).await;
    assert!(done.contains("OK"), "{done}");
    assert!(lines.is_empty(), "{lines:?}");
}

#[tokio::test]
async fn broken_and_oversized_input_is_refused() {
    let server = server().await;
    let mut client = Client::connect(&server).await;
    let (_, bad) = client.command("FROBNICATE").await;
    assert!(bad.contains("BAD"), "{bad}");
    client.send(b"t9 LOGIN {99999999}\r\n").await;
    let answer = client.line().await;
    assert!(answer.starts_with("t9 BAD"), "{answer}");
    let (_, still) = client.command("CAPABILITY").await;
    assert!(still.contains("OK"), "the session goes on: {still}");
}

fn base64_plain(login: &str, password: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(format!("\0{login}\0{password}"))
}

#[tokio::test]
async fn the_day_sent_is_the_senders_own() {
    // Half past midnight in Vienna is still the day before in UTC.
    let server = server().await;
    let mut client = Client::login(&server).await;
    let message = "From: nyu@example.net\r\nDate: Tue, 10 Mar 2026 00:30:00 +0100\r\n\r\nHi\r\n";
    client.send(format!("a1 APPEND Drafts {{{}+}}\r\n{message}\r\n", message.len()).as_bytes()).await;
    assert!(client.until_tagged("a1").await.1.contains("OK"));
    client.command("SELECT Drafts").await;
    for (criteria, expected) in [
        ("SENTON 10-Mar-2026", "* SEARCH 1"),
        ("SENTON 9-Mar-2026", "* SEARCH"),
        ("SENTSINCE 10-Mar-2026", "* SEARCH 1"),
        ("SENTBEFORE 10-Mar-2026", "* SEARCH"),
        ("SENTBEFORE 1-Apr-2026", "* SEARCH 1"),
    ] {
        let (lines, done) = client.command(&format!("SEARCH {criteria}")).await;
        assert!(done.contains("OK"), "{done}");
        assert_eq!(find(&lines, "* SEARCH"), expected, "{criteria}");
    }
}

#[tokio::test]
async fn too_many_list_patterns_are_refused_and_long_ones_match_nothing() {
    let server = server().await;
    let mut client = Client::login(&server).await;
    let (lines, done) = client.command("LIST \"\" (INBOX Drafts)").await;
    assert!(done.contains("OK") && lines.len() == 2, "{lines:?} {done}");
    let (_, done) = client.command(&format!("LIST \"\" ({})", vec!["x*"; 101].join(" "))).await;
    assert!(done.contains("BAD"), "{done}");
    let (lines, done) = client.command(&format!("LIST \"\" \"{}\"", "*".repeat(5000))).await;
    assert!(done.contains("OK") && lines.is_empty(), "{lines:?} {done}");
}

#[tokio::test]
async fn a_client_that_reads_nothing_is_let_go() {
    let server = server().await;
    tokio::time::pause();
    // The greeting does not fit, and nobody reads it.
    let (_client, connection) = tokio::io::duplex(16);
    let session = server.imap.serve_connection(connection, "192.0.2.7:40000".parse().unwrap());
    tokio::time::timeout(Duration::from_secs(600), session).await.expect("the connection is closed");
}

/// Before a login, a literal may not be bigger than a command.
///
/// `APPEND` is allowed a whole message, and the reader sets that much aside the moment the size is
/// announced — before the bytes arrive and before anyone has said who they are. A stranger could
/// send one short line per connection and make the server hold a message's worth of memory for as
/// long as the login takes to time out.
#[tokio::test]
async fn before_a_login_a_literal_may_not_be_bigger_than_a_command() {
    let server = server().await;
    let mut stranger = Client::connect(&server).await;
    // Under this server's append limit (1 MiB), over what a command may be.
    stranger.send(b"x1 APPEND INBOX {900000}\r\n").await;
    let answer = stranger.line().await;
    assert!(answer.starts_with("x1 NO") || answer.starts_with("x1 BAD"), "a stranger was allowed it: {answer}");
    assert!(!answer.starts_with("+ "), "the server offered to take the data: {answer}");

    // Logged in, the same size is welcome: this is a real APPEND of a real message.
    let mut member = Client::login(&server).await;
    member.send(b"x2 APPEND INBOX {900000}\r\n").await;
    let ready = member.line().await;
    assert!(ready.starts_with("+ "), "a member was refused their own message: {ready}");
}

/// Before a login only literals as big as a user name or a password are taken, and those still
/// work. A stranger announcing 64 KiB is refused: synchronizing, with BAD before any data is asked
/// for; non-synchronizing (the bytes are on their way already), with BYE.
#[tokio::test]
async fn before_a_login_only_small_literals_are_taken() {
    let server = server().await;
    let mut client = Client::connect(&server).await;
    client.send(b"t1 LOGIN {65536}\r\n").await;
    let answer = client.line().await;
    assert!(answer.starts_with("t1 BAD"), "{answer}");

    // A password sent as a literal, as some apps do, logs in as ever.
    client.send(b"t2 LOGIN mini@example.org {15}\r\n").await;
    let ready = client.line().await;
    assert!(ready.starts_with("+ "), "{ready}");
    client.send(format!("{PASSWORD}\r\n").as_bytes()).await;
    let (_, done) = client.until_tagged("t2").await;
    assert!(done.contains("OK"), "{done}");

    let mut stranger = Client::connect(&server).await;
    stranger.send(b"t1 LOGIN {65536+}\r\n").await;
    let bye = stranger.line().await;
    assert!(bye.starts_with("* BYE"), "{bye}");
    let mut rest = Vec::new();
    stranger.reader.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "the connection ends: {}", String::from_utf8_lossy(&rest));
}

/// An OAuth access token for `account`, as an app gets it through the portal (docs/oauth.md).
pub(crate) async fn oauth_token(store: &Store, account: i64, scopes: Vec<&'static str>) -> String {
    // RFC 7636 appendix B.
    let (verifier, challenge) =
        ("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let client = store.register_oauth_client("Test app", vec!["http://127.0.0.1/cb".into()]).await.unwrap();
    let code = store
        .create_oauth_code(uwumail_store::NewOAuthCode {
            client_id: client.id,
            account_id: account,
            redirect_uri: "http://127.0.0.1/cb".into(),
            scopes,
            code_challenge: challenge.into(),
            nonce: None,
            auth_time: 0,
        })
        .await
        .unwrap();
    let tokens = store.redeem_oauth_code(&code, client.id, "http://127.0.0.1/cb", verifier).await.unwrap().unwrap();
    tokens.access_token
}

pub(crate) fn base64(text: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// Mail apps sign in with an OAuth access token: OAUTHBEARER (RFC 7628) and XOAUTH2.
#[tokio::test]
async fn apps_sign_in_with_oauth_tokens() {
    let server = server().await;
    let token = oauth_token(&server.store, server.account, vec!["mail"]).await;

    let mut client = Client::connect(&server).await;
    let (untagged, _) = client.command("CAPABILITY").await;
    let listed = find(&untagged, "* CAPABILITY");
    assert!(listed.contains("AUTH=OAUTHBEARER") && listed.contains("AUTH=XOAUTH2"), "{listed}");
    let message =
        base64(&format!("n,a=mini@example.org,\x01host=mail.example.org\x01port=993\x01auth=Bearer {token}\x01\x01"));
    let (_, done) = client.command(&format!("AUTHENTICATE OAUTHBEARER {message}")).await;
    assert!(done.contains("OK"), "{done}");
    let (_, selected) = client.command("SELECT INBOX").await;
    assert!(selected.contains("OK"), "{selected}");

    // XOAUTH2, with the token after the continuation.
    let mut client = Client::connect(&server).await;
    client.send(b"x1 AUTHENTICATE XOAUTH2\r\n").await;
    assert!(client.line().await.starts_with('+'));
    client
        .send(format!("{}\r\n", base64(&format!("user=Mini@example.org\x01auth=Bearer {token}\x01\x01"))).as_bytes())
        .await;
    let (_, done) = client.until_tagged("x1").await;
    assert!(done.contains("OK"), "{done}");

    // A refused token gets the error challenge first, then NO once the app answered it.
    let mut client = Client::connect(&server).await;
    let message = base64(&format!("n,,\x01auth=Bearer {token}x\x01\x01"));
    client.send(format!("x2 AUTHENTICATE OAUTHBEARER {message}\r\n").as_bytes()).await;
    let challenge = client.line().await;
    let challenge = challenge.strip_prefix("+ ").expect("a challenge");
    use base64::Engine as _;
    let error: serde_json::Value =
        serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(challenge).unwrap()).unwrap();
    assert_eq!(error["status"], "invalid_token");
    assert_eq!(error["scope"], "mail");
    client.send(b"AQ==\r\n").await;
    let (_, refused) = client.until_tagged("x2").await;
    assert!(refused.contains("NO [AUTHENTICATIONFAILED]"), "{refused}");

    // A token names its own account: another login in the message does not fit it, and a token
    // for sending only does not open mailboxes.
    let sending = oauth_token(&server.store, server.account, vec!["smtp"]).await;
    for message in [
        format!("n,a=nyu@example.org,\x01auth=Bearer {token}\x01\x01"),
        format!("n,,\x01auth=Bearer {sending}\x01\x01"),
    ] {
        let mut client = Client::connect(&server).await;
        client.send(format!("x3 AUTHENTICATE OAUTHBEARER {}\r\n", base64(&message)).as_bytes()).await;
        assert!(client.line().await.starts_with("+ "));
        client.send(b"AQ==\r\n").await;
        let (_, refused) = client.until_tagged("x3").await;
        assert!(refused.contains("NO"), "{refused}");
    }
}

/// A connection stays open for hours: it has to end with its login, not outlive it. It used to go
/// on after the app password was revoked, the account trashed, or even purged and its row id given
/// to someone else (security audit 0.16.0 STORE-1).
#[tokio::test]
async fn a_connection_ends_with_its_login() {
    let server = server().await;
    let app = server
        .store
        .create_app_password(
            server.account,
            uwumail_store::NewAppPassword {
                name: "phone".into(),
                scopes: vec![uwumail_store::AppScope::Mail],
                expires_at: None,
            },
        )
        .await
        .unwrap();
    let mut phone = Client::connect(&server).await;
    let (_, done) = phone.command(&format!("LOGIN mini@example.org \"{}\"", app.secret)).await;
    assert!(done.contains("OK [CAPABILITY"), "{done}");
    let mut laptop = Client::login(&server).await;
    let (_, done) = phone.command("SELECT INBOX").await;
    assert!(done.contains("OK"), "{done}");

    // Revoking the app password ends the phone's connection at its next command, not the laptop's.
    server.store.revoke_app_password(server.account, app.app_password.id).await.unwrap();
    phone.send(b"t9 NOOP\r\n").await;
    let bye = phone.line().await;
    assert!(bye.starts_with("* BYE"), "{bye}");
    let (_, done) = laptop.command("NOOP").await;
    assert!(done.contains("OK"), "{done}");

    // Moving the account to the trash ends the rest.
    server.store.trash_account("mini@example.org").await.unwrap();
    laptop.send(b"t9 SELECT INBOX\r\n").await;
    let bye = laptop.line().await;
    assert!(bye.starts_with("* BYE"), "{bye}");
}

/// A label's keyword set or cleared with STORE is the person labeling by hand: the labels learn from
/// it (docs/jmap-assist.md, "Learning from the person").
#[tokio::test]
async fn labels_learn_from_store() {
    let server = server().await;
    let label =
        server.store.create_assist_label(server.account, "Rechnungen".into(), String::new(), None).await.unwrap();
    deliver(&server.store, server.account, "Rechnung eins").await;
    let mut client = Client::login(&server).await;
    assert!(client.command("SELECT INBOX").await.1.contains("OK"));
    assert!(client.command("STORE 1 +FLAGS (rechnungen $Forwarded)").await.1.contains("OK"));
    assert!(client.command("STORE 1 -FLAGS ($Forwarded)").await.1.contains("OK"));
    let training = server.store.label_training().await.unwrap();
    assert_eq!(training.iter().map(|t| (t.label_id, t.positive)).collect::<Vec<_>>(), [(label.id, true)]);
    let knowledge =
        server.store.label_knowledge(server.account, "nyu@example.net".into(), vec![], vec![]).await.unwrap();
    assert_eq!(knowledge.senders.get(&label.id), Some(&1));

    assert!(client.command("STORE 1 FLAGS (\\Seen)").await.1.contains("OK"));
    let training = server.store.label_training().await.unwrap();
    assert_eq!(training.last().map(|t| (t.label_id, t.positive)), Some((label.id, false)));
    let knowledge =
        server.store.label_knowledge(server.account, "nyu@example.net".into(), vec![], vec![]).await.unwrap();
    // Taken off by hand: the sender's mail does not get the label by itself any more.
    assert_eq!(knowledge.senders.get(&label.id), Some(&-1));
}

/// A decoy login (docs/honeypot.md) opens a fake mailbox full of mail, never Mini's, and shuts
/// the attacker's address for Mini.
#[tokio::test]
async fn a_decoy_login_sees_fake_mail_and_shuts_the_address_for_real_accounts() {
    let mut server = server().await;
    server.imap = Imap::new(server.store.clone(), 50 * 1024 * 1024);
    deliver(&server.store, server.account, "Nur fuer Mini").await;
    server.store.add_honeypot_decoy("admin@example.net", "de").await.unwrap();

    let mut client = Client::connect_from(&server, "203.0.113.9:40000").await;
    // The answer to ID says nothing about the honeypot and is the same before and after the login.
    let (id, _) = client.command("ID (\"name\" \"Probe\" \"version\" \"1\")").await;
    assert_eq!(id.len(), 1, "{id:?}");
    assert_eq!(id[0].trim_end(), "* ID (\"name\" \"UwUMail\" \"vendor\" \"UwUMail\")");
    let (_, done) = client.command("LOGIN admin@example.net irgendwas").await;
    assert!(done.contains("OK"), "{done}");
    assert_eq!(client.command("ID (\"name\" \"Other\")").await.0, id);
    // The fake mailbox holds 10 MB, so no bigger APPEND is read either.
    assert!(done.contains(&format!("APPENDLIMIT={}]", uwumail_store::HONEYPOT_QUOTA_BYTES)), "{done}");
    let (lines, done) = client.command("SELECT INBOX").await;
    assert!(done.contains("OK"), "{done}");
    let exists = number_after(find(&lines, " EXISTS"), "* ");
    assert!(exists > 0, "the fake mailbox has mail");
    let (lines, _) = client.command("UID SEARCH SUBJECT \"Nur fuer Mini\"").await;
    assert_eq!(find(&lines, "* SEARCH").trim(), "* SEARCH", "Mini's mail is not there");
    // Each log line is a write on the main store: one session logs its first 50 commands only.
    for _ in 0..60 {
        client.command("NOOP").await;
    }
    client.command("LOGOUT").await;

    let mut client = Client::connect_from(&server, "203.0.113.9:40001").await;
    client.command("ID (\"name\" \"Mini's app\")").await;
    let (_, denied) = client.command(&format!("LOGIN mini@example.org \"{PASSWORD}\"")).await;
    assert!(denied.contains("NO [AUTHENTICATIONFAILED]"), "{denied}");
    let events = server.store.honeypot_events(Some("203.0.113.9".into()), None, 100).await.unwrap();
    let login = events.iter().find(|e| e.kind == "login" && e.protocol == "imap").expect("the login is logged");
    assert_eq!((login.client.as_str(), login.detail.as_str()), ("name: Probe, version: 1", "other"));
    let commands: Vec<_> = events.iter().filter(|e| e.kind == "command").collect();
    assert_eq!(commands.len(), 50);
    assert!(commands.iter().all(|e| e.client == "name: Other"), "an ID after the login has a line and stays");
    assert!(events.iter().all(|e| !e.client.contains("Mini")), "nothing about a real account's login");
}
