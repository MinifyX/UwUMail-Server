//! What needs the person's yes in UwUMail: sending to strangers, deleting, the bound draft.

use serde_json::{Value, json};
use uwumail_store::MailboxRole;

use crate::common::*;

fn approval_id(result: &Value) -> i64 {
    assert_eq!(result["status"], "pending", "{result}");
    result["approvalId"].as_str().unwrap()[1..].parse().unwrap()
}

#[tokio::test]
async fn sending_to_a_stranger_waits_for_a_yes() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.write", "mcp:mail.send"]).await;
    let mut client = s.asking_client(&token, "accept").await;
    let draft =
        client.ok("create_draft", json!({ "to": ["nyu@example.org"], "subject": "Hallo", "text": "Erste Mail" })).await;
    let pending = client.ok("send_draft", json!({ "id": draft["id"] })).await;
    let id = approval_id(&pending);

    let listed = client.ok("list_approvals", json!({})).await;
    assert!(listed.to_string().contains(&format!("q{id}")), "{listed}");

    let account = s.store.account("mini@example.org").await.unwrap().unwrap();
    let status = s.jmap.decide_mcp_approval(&account, id, true).await.unwrap();
    assert!(status == "approved" || status == "done", "{status}");
    let approval = client.ok("get_approval", json!({ "approvalId": format!("q{id}") })).await;
    assert_ne!(approval["status"], "pending", "{approval}");

    assert_sent(&s, "Erste").await;
}

#[tokio::test]
async fn a_changed_draft_is_not_sent() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.write", "mcp:mail.send"]).await;
    let mut client = s.client(&token).await;
    let draft =
        client.ok("create_draft", json!({ "to": ["nyu@example.org"], "subject": "Bind", "text": "Version 1" })).await;
    let id = approval_id(&client.ok("send_draft", json!({ "id": draft["id"] })).await);
    // The assistant changes the draft after asking: the yes was for the old one.
    client.ok("update_draft", json!({ "id": draft["id"], "text": "Version 2" })).await;
    let account = s.store.account("mini@example.org").await.unwrap().unwrap();
    let decided = s.jmap.decide_mcp_approval(&account, id, true).await;
    let approval = s.store.mcp_approval(account.id, id).await.unwrap().unwrap();
    assert_eq!(approval.status, "changed", "{decided:?} {approval:?}");
    let inbox = s
        .jmap("nyu", &["urn:ietf:params:jmap:mail"], json!([["Email/query", { "accountId": format!("a{}", s.id("nyu").await), "filter": { "text": "Version" } }, "0"]]))
        .await;
    assert!(inbox[0][1]["ids"].as_array().unwrap_or_else(|| panic!("{inbox:?}")).is_empty(), "{inbox:?}");
}

#[tokio::test]
async fn deleting_needs_a_yes_and_a_no_keeps_the_mail() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.delete"]).await;
    let mut client = s.client(&token).await;
    let mail = s.deliver("mini", &mail_from("sam@example.net", "Alt", "weg damit", true)).await;
    let id = approval_id(&client.ok("delete_emails", json!({ "ids": [format!("e{mail}")] })).await);
    let account = s.store.account("mini@example.org").await.unwrap().unwrap();
    s.jmap.decide_mcp_approval(&account, id, false).await.unwrap();
    assert!(s.store.email(account.id, mail).await.is_ok());
    assert_eq!(s.store.mcp_approval(account.id, id).await.unwrap().unwrap().status, "declined");

    let id = approval_id(&client.ok("delete_emails", json!({ "ids": [format!("e{mail}")] })).await);
    s.jmap.decide_mcp_approval(&account, id, true).await.unwrap();
    assert!(s.store.email(account.id, mail).await.is_err());

    // Emptying the Trash.
    s.deliver_to("mini", &mail_from("sam@example.net", "Müll", "x", true), MailboxRole::Trash, &[]).await;
    let pending = client.ok("empty_trash", json!({})).await;
    approval_id(&pending);
}

#[tokio::test]
async fn one_person_cannot_decide_for_another() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.delete"]).await;
    let mut client = s.client(&token).await;
    let mail = s.deliver("mini", &mail_from("sam@example.net", "Alt", "x", true)).await;
    let id = approval_id(&client.ok("delete_emails", json!({ "ids": [format!("e{mail}")] })).await);
    let nyu = s.store.account("nyu@example.org").await.unwrap().unwrap();
    assert!(s.jmap.decide_mcp_approval(&nyu, id, true).await.is_err());
    assert!(s.store.email(s.id("mini").await, mail).await.is_ok());
}
