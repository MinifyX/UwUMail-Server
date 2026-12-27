//! Folders shared between people, over JMAP: shared accounts, `shareWith`, rights and Principals.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_jmap::Jmap;
use uwumail_smtp::{DeliveryConfig, Smtp, SmtpConfig, SmtpSettings, ToneConfig};
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget, NewAccount, Role, Store};

const PASSWORD: &str = "katzenpfote-123";
const USING: [&str; 4] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:principals",
    "urn:ietf:params:jmap:vacationresponse",
];
const MINI: &str = "mini@example.org";
const NYU: &str = "nyu@example.org";

struct Server {
    router: Router,
    store: Store,
    mini: i64,
    nyu: i64,
    _dir: tempfile::TempDir,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    let mut ids = Vec::new();
    for login in [MINI, NYU] {
        let account = store
            .create_account(NewAccount {
                address: login.into(),
                display_name: login.split('@').next().unwrap().to_uppercase(),
                password: Some(PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols: None,
            })
            .await
            .unwrap();
        ids.push(account.id);
    }
    let smtp = Smtp::new(
        store.clone(),
        SmtpSettings {
            hostname: "mail.example.org".into(),
            smtp: SmtpConfig::default(),
            spam: Default::default(),
            delivery: DeliveryConfig::default(),
            tone: ToneConfig::default(),
            server_tls: None,
        },
    )
    .unwrap();
    Server { router: Jmap::new(smtp).router(), store, mini: ids[0], nyu: ids[1], _dir: dir }
}

fn basic(login: &str) -> String {
    format!("Basic {}", BASE64.encode(format!("{login}:{PASSWORD}")))
}

impl Server {
    async fn get(&self, uri: &str, login: &str) -> (StatusCode, Vec<u8>) {
        let request = Request::get(uri)
            .header(header::AUTHORIZATION, basic(login))
            .header(header::HOST, "mail.example.org")
            .body(Body::empty())
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        (status, to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap().to_vec())
    }

    async fn session(&self, login: &str) -> Value {
        let (status, body) = self.get("/jmap/session", login).await;
        assert_eq!(status, StatusCode::OK);
        serde_json::from_slice(&body).unwrap()
    }

    async fn api(&self, login: &str, calls: Value) -> Vec<Value> {
        let body = json!({ "using": USING, "methodCalls": calls });
        let request = Request::post("/jmap/api")
            .header(header::AUTHORIZATION, basic(login))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap();
        let response: Value = serde_json::from_slice(&bytes).unwrap();
        response["methodResponses"].as_array().unwrap().clone()
    }

    /// One call, its arguments.
    async fn call(&self, login: &str, name: &str, arguments: Value) -> Value {
        let responses = self.api(login, json!([[name, arguments, "0"]])).await;
        assert_eq!(responses.len(), 1);
        responses[0][1].clone()
    }

    async fn deliver(&self, account: i64, role: MailboxRole, subject: &str) -> i64 {
        let raw = format!("From: nyu@example.net\r\nTo: mini@example.org\r\nSubject: {subject}\r\n\r\nHallo\r\n");
        let request = IngestRequest {
            account_id: account,
            raw: raw.into_bytes(),
            mailboxes: vec![MailboxTarget::Role(role)],
            keywords: vec![],
            received_at: None,
        };
        self.store.ingest(request).await.unwrap().id
    }

    async fn mailbox(&self, account: i64, role: MailboxRole) -> i64 {
        self.store.mailboxes(account).await.unwrap().into_iter().find(|m| m.role == Some(role)).unwrap().id
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn shared_folders_are_accounts_of_their_own() {
    let server = server().await;
    let (mini_account, nyu_account) = (format!("a{}", server.mini), format!("a{}", server.nyu));
    let (mini_principal, nyu_principal) = (format!("p{}", server.mini), format!("p{}", server.nyu));
    let inbox = server.mailbox(server.mini, MailboxRole::Inbox).await;
    let archive = server.mailbox(server.mini, MailboxRole::Archive).await;
    let first = server.deliver(server.mini, MailboxRole::Inbox, "eins").await;
    let private = server.deliver(server.mini, MailboxRole::Archive, "privat").await;

    // The session names the principal and has no shared account yet.
    let session = server.session(NYU).await;
    assert_eq!(session["capabilities"]["urn:ietf:params:jmap:principals"], json!({}));
    assert_eq!(
        session["accounts"][&nyu_account]["accountCapabilities"]["urn:ietf:params:jmap:principals"]["currentUserPrincipalId"],
        json!(nyu_principal)
    );
    assert!(session["accounts"][&mini_account].is_null());
    let before = session["state"].clone();
    let refused = server.call(NYU, "Mailbox/get", json!({ "accountId": mini_account })).await;
    assert_eq!(refused["type"], "accountNotFound");

    // People on the server are principals.
    let people = server.call(NYU, "Principal/get", json!({ "accountId": nyu_account, "ids": null })).await;
    let list = people["list"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    let mini = list.iter().find(|p| p["id"] == json!(mini_principal)).unwrap();
    assert_eq!(
        (mini["type"].as_str(), mini["email"].as_str(), mini["name"].as_str()),
        (Some("individual"), Some(MINI), Some("MINI"))
    );
    let found =
        server.call(NYU, "Principal/query", json!({ "accountId": nyu_account, "filter": { "text": "min" } })).await;
    assert_eq!(found["ids"], json!([mini_principal]));

    // Mini shares the inbox with Nyu for reading and keeping it read.
    let shared = server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
                format!("m{inbox}"): { format!("shareWith/{nyu_principal}"): { "mayReadItems": true, "maySetSeen": true } }
            } }),
        )
        .await;
    assert!(shared["updated"].get(format!("m{inbox}")).is_some(), "{shared}");
    let own =
        server.call(MINI, "Mailbox/get", json!({ "accountId": mini_account, "ids": [format!("m{inbox}")] })).await;
    let share_with = &own["list"][0]["shareWith"];
    assert_eq!(share_with[&nyu_principal]["mayReadItems"], true);
    assert_eq!(share_with[&nyu_principal]["maySetSeen"], true);
    assert_eq!(share_with[&nyu_principal]["mayAddItems"], false);
    assert_eq!(own["list"][0]["myRights"]["mayAdmin"], true);
    let store_rights = server.store.mailbox_acl(server.mini, inbox).await.unwrap();
    assert_eq!(store_rights[0].rights, "lrs");

    // Nyu now has Mini's account, with the inbox and nothing else.
    let session = server.session(NYU).await;
    assert_ne!(session["state"], before, "the session changed");
    let account = &session["accounts"][&mini_account];
    assert_eq!(account["name"], MINI);
    assert_eq!(account["isPersonal"], false);
    assert_eq!(account["accountCapabilities"]["urn:ietf:params:jmap:mail"]["mayCreateTopLevelMailbox"], false);
    assert_eq!(
        account["accountCapabilities"]["urn:ietf:params:jmap:principals:owner"]["principalId"],
        json!(mini_principal)
    );
    let mailboxes = server.call(NYU, "Mailbox/get", json!({ "accountId": mini_account })).await;
    let list = mailboxes["list"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"], json!(format!("m{inbox}")));
    assert_eq!(list[0]["myRights"]["mayReadItems"], true);
    assert_eq!(list[0]["myRights"]["mayAddItems"], false);
    assert_eq!(list[0]["shareWith"], Value::Null, "only who may administer sees the sharing");
    let hidden =
        server.call(NYU, "Mailbox/get", json!({ "accountId": mini_account, "ids": [format!("m{archive}")] })).await;
    assert_eq!(hidden["notFound"], json!([format!("m{archive}")]));

    // Mail: only what is in the shared inbox, and only there.
    server
        .store
        .update_emails(
            server.mini,
            vec![uwumail_store::EmailUpdate {
                id: first,
                mailboxes: uwumail_store::MailboxesChange::Patch(vec![(archive, true)]),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
    let query = server.call(NYU, "Email/query", json!({ "accountId": mini_account })).await;
    assert_eq!(query["ids"], json!([format!("e{first}")]));
    let emails = server
        .call(
            NYU,
            "Email/get",
            json!({ "accountId": mini_account, "ids": [format!("e{first}"), format!("e{private}")],
                    "properties": ["mailboxIds", "subject", "blobId"] }),
        )
        .await;
    assert_eq!(emails["notFound"], json!([format!("e{private}")]));
    assert_eq!(emails["list"][0]["mailboxIds"], json!({ format!("m{inbox}"): true }));
    let blob = emails["list"][0]["blobId"].as_str().unwrap().to_owned();
    let (status, body) = server.get(&format!("/jmap/download/{mini_account}/{blob}/mail.eml"), NYU).await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Subject: eins"));
    let other = server
        .call(
            MINI,
            "Email/get",
            json!({ "accountId": mini_account, "ids": [format!("e{private}")], "properties": ["blobId"] }),
        )
        .await;
    let private_blob = other["list"][0]["blobId"].as_str().unwrap().to_owned();
    let (status, _) = server.get(&format!("/jmap/download/{mini_account}/{private_blob}/x.eml"), NYU).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Rights: seen yes, other keywords, removing and adding no.
    let set = server
        .call(
            NYU,
            "Email/set",
            json!({ "accountId": mini_account,
                    "update": { format!("e{first}"): { "keywords/$seen": true } },
                    "destroy": [format!("e{first}")] }),
        )
        .await;
    assert!(set["updated"].get(format!("e{first}")).is_some(), "{set}");
    assert_eq!(set["notDestroyed"][format!("e{first}")]["type"], "forbidden");
    // However a client spells them.
    for (keyword, allowed) in [("$flagged", false), ("$FLAGGED", false), ("$Seen", true)] {
        let set = server
            .call(
                NYU,
                "Email/set",
                json!({ "accountId": mini_account,
                        "update": { format!("e{first}"): { format!("keywords/{keyword}"): true } } }),
            )
            .await;
        let key = if allowed { "updated" } else { "notUpdated" };
        assert!(set[key].get(format!("e{first}")).is_some(), "{keyword}: {set}");
    }
    let moved = server
        .call(
            NYU,
            "Email/set",
            json!({ "accountId": mini_account, "update": { format!("e{first}"): { "mailboxIds": { format!("m{inbox}"): true } } } }),
        )
        .await;
    assert!(moved["updated"].get(format!("e{first}")).is_some(), "keeping it where it is changes nothing: {moved}");
    let still = server.store.emails_by_ids(server.mini, vec![first]).await.unwrap();
    assert!(still[0].mailbox_ids.contains(&archive), "the unshared mailbox keeps it");
    let created = server
        .call(
            NYU,
            "Email/set",
            json!({ "accountId": mini_account, "create": { "x": {
                "mailboxIds": { format!("m{inbox}"): true }, "subject": "Hallo",
                "from": [{ "email": NYU }], "textBody": [{ "partId": "1", "type": "text/plain" }],
                "bodyValues": { "1": { "value": "Hi" } } } } }),
        )
        .await;
    assert_eq!(created["notCreated"]["x"]["type"], "forbidden");
    let wrong =
        server.call(NYU, "Mailbox/set", json!({ "accountId": mini_account, "destroy": [format!("m{inbox}")] })).await;
    assert_eq!(wrong["notDestroyed"][format!("m{inbox}")]["type"], "forbidden");

    // Methods that are not about mail stay with one's own account.
    let responses = server.api(NYU, json!([["Principal/get", { "accountId": mini_account, "ids": null }, "0"]])).await;
    assert_eq!(responses[0][0], "error");
    assert_eq!(responses[0][1]["type"], "accountNotSupportedByMethod");

    // Changes in the owner's unshared folders stay out of sight.
    let state = server.call(NYU, "Email/get", json!({ "accountId": mini_account, "ids": [] })).await["state"].clone();
    server.deliver(server.mini, MailboxRole::Archive, "noch privater").await;
    let fresh = server.deliver(server.mini, MailboxRole::Inbox, "neu").await;
    let changes = server.call(NYU, "Email/changes", json!({ "accountId": mini_account, "sinceState": state })).await;
    assert_eq!(changes["created"], json!([format!("e{fresh}")]));

    // Write rights by level: now Nyu may file in and remove.
    server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
            format!("m{inbox}"): { "shareWith": { nyu_principal.clone(): "write" } } } }),
        )
        .await;
    let destroyed =
        server.call(NYU, "Email/set", json!({ "accountId": mini_account, "destroy": [format!("e{fresh}")] })).await;
    assert_eq!(destroyed["destroyed"], json!([format!("e{fresh}")]), "{destroyed}");

    // Taken back: the account is gone.
    server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
            format!("m{inbox}"): { "shareWith": null } } }),
        )
        .await;
    assert!(server.session(NYU).await["accounts"][&mini_account].is_null());
    let refused = server.call(NYU, "Email/query", json!({ "accountId": mini_account })).await;
    assert_eq!(refused["type"], "accountNotFound");
}

#[tokio::test(flavor = "multi_thread")]
async fn email_copy_works_between_own_and_shared_accounts() {
    let server = server().await;
    let (mini_account, nyu_account) = (format!("a{}", server.mini), format!("a{}", server.nyu));
    let nyu_principal = format!("p{}", server.nyu);
    let inbox = server.mailbox(server.mini, MailboxRole::Inbox).await;
    let archive = server.mailbox(server.mini, MailboxRole::Archive).await;
    let nyu_archive = server.mailbox(server.nyu, MailboxRole::Archive).await;
    let shared_mail = server.deliver(server.mini, MailboxRole::Inbox, "geteilt").await;
    let private = server.deliver(server.mini, MailboxRole::Archive, "privat").await;
    let own_mail = server.deliver(server.nyu, MailboxRole::Inbox, "von nyu").await;
    let share = |rights: Value| json!({ "accountId": mini_account, "update": { format!("m{inbox}"): { format!("shareWith/{nyu_principal}"): rights } } });
    server.call(MINI, "Mailbox/set", share(json!({ "mayReadItems": true }))).await;

    // Nothing is shared the other way: Nyu's account is nothing Mini may copy from.
    let unshared = server
        .call(
            MINI,
            "Email/copy",
            json!({ "fromAccountId": nyu_account, "accountId": mini_account,
                    "create": { "x": { "id": format!("e{own_mail}"), "mailboxIds": { format!("m{inbox}"): true } } } }),
        )
        .await;
    assert_eq!(unshared["type"], "fromAccountNotFound", "{unshared}");

    // Shared → own: only what Nyu may read; reading alone does not allow taking it away.
    let responses = server
        .api(
            NYU,
            json!([["Email/copy", {
                "fromAccountId": mini_account, "accountId": nyu_account, "onSuccessDestroyOriginal": true,
                "create": {
                    "c1": { "id": format!("e{shared_mail}"), "mailboxIds": { format!("m{nyu_archive}"): true } },
                    "c2": { "id": format!("e{private}"), "mailboxIds": { format!("m{nyu_archive}"): true } }
                } }, "0"]]),
        )
        .await;
    assert_eq!(responses.len(), 2, "{responses:?}");
    let copied = &responses[0][1];
    assert_eq!(responses[0][0], "Email/copy");
    assert_eq!(copied["notCreated"]["c2"]["type"], "notFound", "unshared mail does not exist: {copied}");
    let copy_id = copied["created"]["c1"]["id"].as_str().unwrap_or_else(|| panic!("{copied}")).to_owned();
    assert_eq!(responses[1][0], "Email/set");
    assert_eq!(responses[1][1]["accountId"], json!(mini_account));
    assert_eq!(responses[1][1]["notDestroyed"][format!("e{shared_mail}")]["type"], "forbidden");
    assert!(server.store.email(server.mini, shared_mail).await.is_ok(), "the original stays");
    let copy = server
        .call(
            NYU,
            "Email/get",
            json!({ "accountId": nyu_account, "ids": [&copy_id], "properties": ["subject", "mailboxIds"] }),
        )
        .await;
    assert_eq!(copy["list"][0]["subject"], "geteilt");
    assert_eq!(copy["list"][0]["mailboxIds"], json!({ format!("m{nyu_archive}"): true }));

    // Own → shared: needs `i` on the target mailbox.
    let into = |mailbox: i64| {
        json!({ "fromAccountId": nyu_account, "accountId": mini_account,
                "create": { "x": { "id": format!("e{own_mail}"), "mailboxIds": { format!("m{mailbox}"): true } } } })
    };
    let refused = server.call(NYU, "Email/copy", into(inbox)).await;
    assert_eq!(refused["notCreated"]["x"]["type"], "forbidden", "{refused}");
    assert_eq!(refused["accountId"], json!(mini_account));

    server.call(MINI, "Mailbox/set", share(json!("write"))).await;
    let unshared_target = server.call(NYU, "Email/copy", into(archive)).await;
    assert_eq!(unshared_target["notCreated"]["x"]["type"], "forbidden", "{unshared_target}");
    let filed = server.call(NYU, "Email/copy", into(inbox)).await;
    let filed_id = filed["created"]["x"]["id"].as_str().unwrap_or_else(|| panic!("{filed}")).to_owned();
    let number: i64 = filed_id[1..].parse().unwrap();
    let in_mini = server.store.email(server.mini, number).await.unwrap();
    assert_eq!((in_mini.subject.as_str(), in_mini.mailbox_ids.clone()), ("von nyu", vec![inbox]));

    // With the right to remove, copying out moves.
    let responses = server
        .api(
            NYU,
            json!([["Email/copy", {
                "fromAccountId": mini_account, "accountId": nyu_account, "onSuccessDestroyOriginal": true,
                "create": { "m": { "id": format!("e{shared_mail}"), "mailboxIds": { format!("m{nyu_archive}"): true } } } }, "0"]]),
        )
        .await;
    assert!(responses[0][1]["created"].get("m").is_some(), "{responses:?}");
    assert_eq!(responses[1][1]["destroyed"], json!([format!("e{shared_mail}")]), "{responses:?}");
    assert!(server.store.email(server.mini, shared_mail).await.is_err(), "the original is gone");

    // Moving out of one's own account into the shared one takes it from one's own.
    let responses = server
        .api(
            NYU,
            json!([["Email/copy", {
                "fromAccountId": nyu_account, "accountId": mini_account, "onSuccessDestroyOriginal": true,
                "create": { "o": { "id": format!("e{own_mail}"), "mailboxIds": { format!("m{inbox}"): true } } } }, "0"]]),
        )
        .await;
    assert!(responses[0][1]["created"].get("o").is_some(), "{responses:?}");
    assert_eq!(responses[1][1]["accountId"], json!(nyu_account));
    assert_eq!(responses[1][1]["destroyed"], json!([format!("e{own_mail}")]), "{responses:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn query_changes_in_a_shared_account_stay_within_the_shared_folders() {
    let server = server().await;
    let mini_account = format!("a{}", server.mini);
    let inbox = server.mailbox(server.mini, MailboxRole::Inbox).await;
    let archive = server.mailbox(server.mini, MailboxRole::Archive).await;
    server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
                format!("m{inbox}"): { format!("shareWith/p{}", server.nyu): "read" } } }),
        )
        .await;
    let first = server.deliver(server.mini, MailboxRole::Inbox, "eins").await;
    server.deliver(server.mini, MailboxRole::Inbox, "zwei").await;
    let arguments = json!({ "accountId": mini_account, "sort": [{ "property": "receivedAt", "isAscending": false }] });
    let query = server.call(NYU, "Email/query", arguments.clone()).await;
    assert_eq!(query["canCalculateChanges"], true);
    let ids = |value: &Value| -> Vec<String> {
        value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect()
    };
    let old = ids(&query["ids"]);

    // New mail in both folders, and one moved out of the shared one.
    let private = server.deliver(server.mini, MailboxRole::Archive, "privat").await;
    let fresh = server.deliver(server.mini, MailboxRole::Inbox, "neu").await;
    server
        .store
        .update_emails(
            server.mini,
            vec![uwumail_store::EmailUpdate {
                id: first,
                mailboxes: uwumail_store::MailboxesChange::Replace(vec![archive]),
                ..Default::default()
            }],
        )
        .await
        .unwrap();
    let mut since = arguments.clone();
    since["sinceQueryState"] = query["queryState"].clone();
    let changes = server.call(NYU, "Email/queryChanges", since).await;
    let added: Vec<String> =
        changes["added"].as_array().unwrap().iter().map(|a| a["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(added, vec![format!("e{fresh}")], "{changes}");
    let removed = ids(&changes["removed"]);
    assert!(removed.contains(&format!("e{first}")), "{changes}");
    let mut replayed: Vec<String> = old.into_iter().filter(|id| !removed.contains(id)).collect();
    replayed.insert(0, format!("e{fresh}"));
    let now = server.call(NYU, "Email/query", arguments).await;
    assert_eq!(replayed, ids(&now["ids"]));
    assert!(!ids(&now["ids"]).contains(&format!("e{private}")));

    // Mailbox queries work there too; queries of things that are not shared are not.
    let mailboxes = server.call(NYU, "Mailbox/query", json!({ "accountId": mini_account })).await;
    let mut since = json!({ "accountId": mini_account, "sinceQueryState": mailboxes["queryState"] });
    let unchanged = server.call(NYU, "Mailbox/queryChanges", since.clone()).await;
    assert_eq!(unchanged["added"], json!([]), "{unchanged}");
    since["sinceQueryState"] = json!("0");
    let refused = server.api(NYU, json!([["EmailSubmission/queryChanges", since, "0"]])).await;
    assert_eq!(refused[0][1]["type"], "accountNotSupportedByMethod");
}

/// What the owner does in folders nobody else sees moves no state, push or change list of the
/// people they share other folders with (security-audit-0.16.0 PROTOCOLS-L2).
#[tokio::test(flavor = "multi_thread")]
async fn a_shared_account_tells_nothing_of_the_owners_other_folders() {
    let server = server().await;
    let mini_account = format!("a{}", server.mini);
    let inbox = server.mailbox(server.mini, MailboxRole::Inbox).await;
    server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
                format!("m{inbox}"): { format!("shareWith/p{}", server.nyu): "read" } } }),
        )
        .await;
    let shared = server.deliver(server.mini, MailboxRole::Inbox, "geteilt").await;
    let state = |response: &Value| response["state"].as_str().unwrap().to_owned();
    let get = json!({ "accountId": mini_account, "ids": [] });
    let before = state(&server.call(NYU, "Email/get", get.clone()).await);
    assert_eq!(before, state(&server.call(NYU, "Mailbox/get", get.clone()).await));
    let owner_before = server.store.account_modseq(server.mini).await.unwrap();
    let imap_before = server.store.imap_status(server.mini, inbox).await.unwrap().highest_modseq;

    // Mail in a folder of Mini's own, read, flagged and moved about there, and a new folder.
    let private = server.deliver(server.mini, MailboxRole::Archive, "privat").await;
    let seen = uwumail_store::EmailUpdate {
        id: private,
        keywords: uwumail_store::KeywordsChange::Replace(vec!["$seen".into(), "$flagged".into()]),
        ..Default::default()
    };
    server.store.update_emails(server.mini, vec![seen]).await.unwrap();
    server.store.create_mailbox(server.mini, "Steuer", None, None, 0, true).await.unwrap();
    assert!(server.store.account_modseq(server.mini).await.unwrap() > owner_before);

    assert_eq!(state(&server.call(NYU, "Email/get", get.clone()).await), before, "the state did not move");
    for kind in ["Email", "Mailbox", "Thread"] {
        let changes = server
            .call(NYU, &format!("{kind}/changes"), json!({ "accountId": mini_account, "sinceState": before }))
            .await;
        assert_eq!(changes["newState"], json!(before), "{changes}");
        for list in ["created", "updated", "destroyed"] {
            assert_eq!(changes[list], json!([]), "{kind} {list}: {changes}");
        }
    }
    let since: i64 = before.parse().unwrap();
    let inbox_only = vec![inbox];
    let (kinds, _) = server.store.shared_changed_kinds(server.mini, since, inbox_only.clone()).await.unwrap();
    assert!(kinds.is_empty(), "nothing to push: {kinds:?}");
    assert_eq!(server.store.imap_status(server.mini, inbox).await.unwrap().highest_modseq, imap_before);

    // Mail in the shared folder is theirs to know, and reading it there too.
    let fresh = server.deliver(server.mini, MailboxRole::Inbox, "neu").await;
    let read = uwumail_store::EmailUpdate {
        id: shared,
        keywords: uwumail_store::KeywordsChange::Replace(vec!["$seen".into()]),
        ..Default::default()
    };
    server.store.update_emails(server.mini, vec![read]).await.unwrap();
    let (kinds, _) = server.store.shared_changed_kinds(server.mini, since, inbox_only).await.unwrap();
    assert!(kinds.iter().any(|kind| kind == "Email"), "{kinds:?}");
    let changes = server.call(NYU, "Email/changes", json!({ "accountId": mini_account, "sinceState": before })).await;
    assert_eq!(changes["created"], json!([format!("e{fresh}")]), "{changes}");
    assert_eq!(changes["updated"], json!([format!("e{shared}")]), "{changes}");
    assert_eq!(changes["destroyed"], json!([]), "{changes}");
    let after = changes["newState"].as_str().unwrap().to_owned();
    assert_ne!(after, before);
    assert!(server.store.imap_status(server.mini, inbox).await.unwrap().highest_modseq > imap_before);

    // Once the sharing changes, what the client has may be out of date: it loads again.
    server
        .call(
            MINI,
            "Mailbox/set",
            json!({ "accountId": mini_account, "update": {
                format!("m{inbox}"): { format!("shareWith/p{}", server.nyu): "write" } } }),
        )
        .await;
    let refused = server.call(NYU, "Email/changes", json!({ "accountId": mini_account, "sinceState": after })).await;
    assert_eq!(refused["type"], "cannotCalculateChanges", "{refused}");
}

/// A shared mailbox is an account every member has, with all its folders, new ones too; it is a
/// principal members can look up, but nobody to share with. Groups are principals of their own.
#[tokio::test(flavor = "multi_thread")]
async fn shared_mailboxes_are_shared_accounts_of_their_members() {
    let server = server().await;
    let nyu_account = format!("a{}", server.nyu);
    let support = server
        .store
        .create_shared_mailbox(uwumail_store::NewSharedMailbox {
            address: "support@example.org".into(),
            name: "Support".into(),
            quota_bytes: 0,
            members: vec![(NYU.into(), true)],
        })
        .await
        .unwrap();
    let support_account = format!("a{}", support.id);
    server.deliver(support.id, MailboxRole::Inbox, "Hilfe").await;

    let session = server.session(NYU).await;
    let account = &session["accounts"][&support_account];
    assert_eq!((account["name"].as_str(), account["isPersonal"].as_bool()), (Some("support@example.org"), Some(false)));
    assert_eq!(account["isReadOnly"], false);
    assert!(server.session(MINI).await["accounts"][&support_account].is_null(), "only for members");

    let before = server.call(NYU, "Mailbox/get", json!({ "accountId": support_account })).await;
    let folders = before["list"].as_array().unwrap().len();
    assert_eq!(folders, server.store.mailboxes(support.id).await.unwrap().len());
    assert!(before["list"].as_array().unwrap().iter().all(|m| m["myRights"]["mayAdmin"] == true));
    let emails = server.call(NYU, "Email/query", json!({ "accountId": support_account })).await;
    assert_eq!(emails["ids"].as_array().unwrap().len(), 1);

    // A folder made later is there too, made by a member.
    let inbox = server.mailbox(support.id, MailboxRole::Inbox).await;
    let created = server
        .call(
            NYU,
            "Mailbox/set",
            json!({ "accountId": support_account, "create": { "f": { "name": "Erledigt", "parentId": format!("m{inbox}") } } }),
        )
        .await;
    assert!(created["created"]["f"]["id"].is_string(), "{created}");
    let after = server.call(NYU, "Mailbox/get", json!({ "accountId": support_account })).await;
    assert_eq!(after["list"].as_array().unwrap().len(), folders + 1);

    // Principals: the shared mailbox for its members, never to share with; groups for everyone.
    server
        .store
        .create_group(uwumail_store::NewGroup {
            address: "vorstand@example.org".into(),
            name: "Vorstand".into(),
            who_may_send: uwumail_store::WhoMaySend::Anyone,
            members_may_send_as: false,
            members: vec![MINI.into()],
        })
        .await
        .unwrap();
    let principals = server.call(NYU, "Principal/get", json!({ "accountId": nyu_account, "ids": null })).await;
    let list = principals["list"].as_array().unwrap();
    let shared = list.iter().find(|p| p["id"] == json!(format!("p{}", support.id))).unwrap();
    assert_eq!((shared["type"].as_str(), shared["name"].as_str()), (Some("other"), Some("Support")));
    assert!(shared["accounts"][&support_account].is_object());
    let group = list.iter().find(|p| p["type"] == "group").unwrap();
    assert_eq!((group["email"].as_str(), group["name"].as_str()), (Some("vorstand@example.org"), Some("Vorstand")));
    let query = server.call(NYU, "Principal/query", json!({ "accountId": nyu_account })).await;
    let ids: Vec<&str> = query["ids"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!ids.contains(&format!("p{}", support.id).as_str()), "{ids:?}");
    assert!(ids.contains(&group["id"].as_str().unwrap()));
    let groups =
        server.call(NYU, "Principal/query", json!({ "accountId": nyu_account, "filter": { "type": "group" } })).await;
    assert_eq!(groups["ids"].as_array().unwrap().len(), 1);

    // Sending from the shared account itself is not how it works: the member sends as it from their own.
    let refused = server.call(NYU, "Identity/get", json!({ "accountId": support_account })).await;
    assert_eq!(refused["type"], "accountNotSupportedByMethod");
    assert!(server.store.identities(server.nyu).await.unwrap().iter().any(|i| i.email == "support@example.org"));

    // Leaving takes the account away.
    server.store.set_shared_mailbox_members("support@example.org", vec![]).await.unwrap();
    assert!(server.session(NYU).await["accounts"][&support_account].is_null());
}

/// Members who may send as a shared mailbox set its out-of-office reply; other members and people
/// who were only shared a folder don't.
#[tokio::test(flavor = "multi_thread")]
async fn members_who_send_as_a_shared_mailbox_set_its_vacation_reply() {
    let server = server().await;
    let support = server
        .store
        .create_shared_mailbox(uwumail_store::NewSharedMailbox {
            address: "support@example.org".into(),
            name: "Support".into(),
            quota_bytes: 0,
            members: vec![(NYU.into(), true), (MINI.into(), false)],
        })
        .await
        .unwrap();
    let support_account = format!("a{}", support.id);
    let vacation = "urn:ietf:params:jmap:vacationresponse";

    let nyu = server.session(NYU).await;
    assert!(nyu["accounts"][&support_account]["accountCapabilities"][vacation].is_object(), "{nyu}");
    let mini = server.session(MINI).await;
    assert!(mini["accounts"][&support_account]["accountCapabilities"][vacation].is_null(), "{mini}");

    let set = server
        .call(
            NYU,
            "VacationResponse/set",
            json!({ "accountId": support_account, "update": { "singleton": {
                "isEnabled": true, "textBody": "Wir sind ab 2. Januar wieder da." } } }),
        )
        .await;
    assert!(set["updated"]["singleton"].is_null() && set["updated"].is_object(), "{set}");
    let kept = server.store.vacation_response(support.id).await.unwrap();
    assert!(kept.is_enabled);
    assert_eq!(kept.text_body.as_deref(), Some("Wir sind ab 2. Januar wieder da."));
    let got = server.call(NYU, "VacationResponse/get", json!({ "accountId": support_account })).await;
    assert_eq!(got["list"][0]["isEnabled"], true, "{got}");
    // The own reply stays the own.
    assert!(!server.store.vacation_response(server.nyu).await.unwrap().is_enabled);

    for method in ["VacationResponse/get", "VacationResponse/set"] {
        let refused = server
            .call(
                MINI,
                method,
                json!({ "accountId": support_account, "update": { "singleton": { "isEnabled": false } } }),
            )
            .await;
        assert_eq!(refused["type"], "forbidden", "{method}: {refused}");
    }
    assert!(server.store.vacation_response(support.id).await.unwrap().is_enabled);
}
