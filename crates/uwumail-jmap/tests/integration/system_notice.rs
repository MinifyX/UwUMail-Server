//! `uwuSystemNotice`: only mail the server put into the mailbox as its own notice, never mail
//! that only looks like one (sender name UwUMail, postmaster@, a header) or a copy stored over JMAP.

use serde_json::{Value, json};
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget};

use crate::common::{args, server};

const NOTICE: &str = "From: UwUMail <postmaster@example.org>\nTo: mini@example.org\nSubject: Neues App-Passwort\n\
X-UwUMail-System: 1\nAuto-Submitted: auto-generated\n\nHallo Mini\n";

#[tokio::test]
async fn only_the_servers_own_notices_are_marked() {
    let server = server().await;
    let account = server.account_id("mini@example.org").await;
    let forged = server.deliver("mini@example.org", NOTICE).await;
    let notice = server
        .store
        .ingest_system_notice(IngestRequest {
            account_id: server.id("mini@example.org").await,
            raw: NOTICE.replace('\n', "\r\n").into_bytes(),
            mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
            keywords: vec![],
            received_at: None,
        })
        .await
        .unwrap();
    let notice = format!("e{}", notice.id);
    let get = |ids: Vec<String>| json!([["Email/get", { "accountId": account, "ids": ids, "properties": ["blobId", "uwuSystemNotice"] }, "0"]]);
    let responses = server.api("mini@example.org", get(vec![forged.clone(), notice.clone()])).await;
    let list = args(&responses, 0, "Email/get")["list"].as_array().unwrap().clone();
    let marked = |id: &str| list.iter().find(|email| email["id"] == id).unwrap()["uwuSystemNotice"].clone();
    assert_eq!(marked(&forged), json!(false), "looks like a notice, was not written here");
    assert_eq!(marked(&notice), json!(true));

    // Importing the notice's own bytes again is not the server delivering it.
    let blob = list.iter().find(|email| email["id"] == notice).unwrap()["blobId"].clone();
    let inbox = server.mailbox("mini@example.org", "inbox").await;
    let responses = server
        .api(
            "mini@example.org",
            json!([["Email/import", { "accountId": account,
                "emails": { "k": { "blobId": blob, "mailboxIds": { inbox: true } } } }, "0"]]),
        )
        .await;
    let imported = args(&responses, 0, "Email/import")["created"]["k"]["id"].as_str().unwrap().to_owned();
    let responses = server.api("mini@example.org", get(vec![imported])).await;
    let list: &Value = &args(&responses, 0, "Email/get")["list"][0];
    assert_eq!(list["uwuSystemNotice"], json!(false));
}
