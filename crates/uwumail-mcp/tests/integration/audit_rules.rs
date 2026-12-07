//! Regression tests for docs/security-audit-0.42.0.md.

use serde_json::{Value, json};
use uwumail_smtp::sieve::{Envelope, Folder, Target, run};
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget};

use crate::common::*;

fn hit_ids(found: &Value) -> Vec<String> {
    found["hits"].as_array().unwrap().iter().map(|h| h["id"].as_str().unwrap().to_owned()).collect()
}

/// Stores a mail in all these folders at once, as delivery does for filings with the same keywords.
async fn deliver_into(s: &Server, login: &str, raw: &str, mailboxes: Vec<MailboxTarget>) -> i64 {
    s.store
        .ingest_marked(
            IngestRequest {
                account_id: s.id(login).await,
                raw: raw.replace('\n', "\r\n").into_bytes(),
                mailboxes,
                keywords: Vec::new(),
                received_at: None,
            },
            true,
        )
        .await
        .unwrap()
        .id
}

/// The person's own active script.
async fn person_script(s: &Server, login: &str, text: &str) {
    let account = s.id(login).await;
    let script = s.store.create_sieve_script(account, Some("mine"), text.as_bytes()).await.unwrap();
    s.store.activate_sieve_script(account, Some(script.id)).await.unwrap();
}

// MCP-1 (a): setflag is refused, and an assistant rule never runs for mail marked Not for AI.
#[tokio::test]
async fn assistant_rules_leave_not_for_ai_alone() {
    let s = server().await;
    person_script(
        &s,
        "mini",
        "require [\"imap4flags\"];\nif address :is \"from\" \"arzt@example.net\" {\n    addflag \"$notForAI\";\n}\n",
    )
    .await;
    let token = s.token("mini", &["mcp:rules.read", "mcp:rules.write"]).await;
    let mut client = s.client(&token).await;

    let code = client
        .error("set_mail_rule", json!({ "name": "All read", "actions": [{ "action": "setflag", "flags": ["read"] }] }))
        .await;
    assert_eq!(code, "rule_not_allowed");

    client
        .ok(
            "set_mail_rule",
            json!({ "name": "All read", "actions": [{ "action": "addflag", "flags": ["read"] }, { "action": "keep" }] }),
        )
        .await;
    let (_, text) = s.store.active_sieve_script(s.id("mini").await).await.unwrap().unwrap();
    assert!(text.contains("if not hasflag \"$notforai\" {"), "{text}");

    let folders = [Folder { id: 1, path: "Inbox".into() }];
    let deliver = |from: &str| {
        let raw = mail_from(from, "Befund", "privat", true).replace('\n', "\r\n");
        run(text.as_bytes(), raw.as_bytes(), Envelope { from, to: "mini@example.org" }, &folders).unwrap()
    };
    let hidden = deliver("arzt@example.net");
    assert_eq!(hidden.filings.len(), 1, "{hidden:?}");
    assert_eq!(hidden.filings[0].target, Target::Inbox);
    assert_eq!(hidden.filings[0].keywords, ["$notforai"], "the assistant's rule must not touch it");
    let other = deliver("sam@example.net");
    assert_eq!(other.filings.len(), 1, "{other:?}");
    assert_eq!(other.filings[0].keywords, ["$seen"]);
}

// MCP-1 (b): a mail in a hidden folder and in the inbox is hidden.
#[tokio::test]
async fn a_mail_also_in_a_hidden_folder_is_hidden() {
    let s = server().await;
    let account = s.id("mini").await;
    let private = s.store.create_mailbox(account, "Private", None, None, 10, true).await.unwrap();
    let token = s.token_with("mini", &["mcp:mail.read"], Some(vec![private])).await;
    let mut client = s.client(&token).await;
    let seen = s.deliver("mini", &mail_from("sam@example.net", "Treffen", "Hallo", true)).await;
    let both = deliver_into(
        &s,
        "mini",
        &mail_from("arzt@example.net", "Treffen Befund", "privat", true),
        vec![MailboxTarget::Id(private), MailboxTarget::Role(MailboxRole::Inbox)],
    )
    .await;
    let record = s.store.email(account, both).await.unwrap();
    assert_eq!(record.mailbox_ids.len(), 2, "{record:?}");

    let found = client.ok("search_mail", json!({ "query": "Treffen" })).await;
    assert_eq!(hit_ids(&found), vec![format!("e{seen}")], "{found}");
    let inbox = s.mailbox("mini", MailboxRole::Inbox).await;
    let found = client.ok("search_mail", json!({ "mailboxId": format!("m{inbox}") })).await;
    assert_eq!(hit_ids(&found), vec![format!("e{seen}")], "{found}");
    assert_eq!(client.error("get_email", json!({ "id": format!("e{both}") })).await, "not_found");
}

// MCP-11: a folder below a hidden folder is hidden too.
#[tokio::test]
async fn subfolders_of_hidden_folders_are_hidden() {
    let s = server().await;
    let account = s.id("mini").await;
    let private = s.store.create_mailbox(account, "Private", None, None, 10, true).await.unwrap();
    let token = s.token_with("mini", &["mcp:mail.read"], Some(vec![private])).await;
    // Made after the connection, below the hidden folder, two levels deep.
    let medical = s.store.create_mailbox(account, "Medical", Some(private), None, 0, true).await.unwrap();
    let deeper = s.store.create_mailbox(account, "2026", Some(medical), None, 0, true).await.unwrap();
    let mut client = s.client(&token).await;
    let mut hidden = Vec::new();
    for (folder, subject) in [(medical, "Befund eins"), (deeper, "Befund zwei")] {
        let raw = mail_from("arzt@example.net", subject, "privat", true);
        hidden.push(deliver_into(&s, "mini", &raw, vec![MailboxTarget::Id(folder)]).await);
    }

    let boxes = client.ok("list_mailboxes", json!({})).await;
    let listed: Vec<&str> = boxes["mailboxes"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    for id in [private, medical, deeper] {
        assert!(!listed.contains(&format!("m{id}").as_str()), "{boxes}");
    }
    let found = client.ok("search_mail", json!({ "query": "Befund" })).await;
    assert!(hit_ids(&found).is_empty(), "{found}");
    for id in hidden {
        assert_eq!(client.error("get_email", json!({ "id": format!("e{id}") })).await, "not_found");
    }
    let code = client.error("search_mail", json!({ "mailboxId": format!("m{medical}") })).await;
    assert_eq!(code, "not_found");
}

// MCP-5 (d): the person's own rules are not shown, so neither whose mail they hide nor where it goes.
#[tokio::test]
async fn list_mail_rules_keeps_the_persons_rules_to_itself() {
    let s = server().await;
    let account = s.id("mini").await;
    let private = s.store.create_mailbox(account, "Geheimfach", None, None, 10, true).await.unwrap();
    person_script(
        &s,
        "mini",
        "require [\"imap4flags\", \"fileinto\"];\n\
         if address :is \"from\" \"arzt@example.net\" {\n    addflag \"$notForAI\";\n}\n\
         if header :contains \"subject\" \"Bewerbung\" {\n    fileinto \"Geheimfach\";\n}\n",
    )
    .await;
    // Another connection that sees the folder files into it.
    let other = s.token_with("mini", &["mcp:rules.read", "mcp:rules.write"], Some(Vec::new())).await;
    let mut other = s.client(&other).await;
    other
        .ok(
            "set_mail_rule",
            json!({ "name": "Geheimfach rule", "conditions": [{ "field": "subject", "value": "Vertrag" }],
                "actions": [{ "action": "fileinto", "mailbox": format!("m{private}") }] }),
        )
        .await;

    let token = s.token_with("mini", &["mcp:rules.read", "mcp:rules.write"], Some(vec![private])).await;
    let mut client = s.client(&token).await;
    client
        .ok(
            "set_mail_rule",
            json!({ "name": "Newsletter", "conditions": [{ "field": "subject", "value": "Newsletter" }],
                "actions": [{ "action": "addflag", "flags": ["read"] }] }),
        )
        .await;
    let result = client.tool("list_mail_rules", json!({})).await;
    let all = result.to_string();
    for secret in ["arzt@example.net", "Bewerbung", "Geheimfach", "notForAI"] {
        assert!(!all.contains(secret), "{secret} in {all}");
    }
    let structured = &result["structuredContent"];
    assert_eq!(structured["personHasRules"], true, "{structured}");
    let rules = structured["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2, "{structured}");
    let mine = rules.iter().find(|r| r["own"] == true).unwrap();
    assert_eq!(mine["name"], "Newsletter");
    assert!(mine["sieve"].as_str().unwrap().contains("Newsletter"), "{mine}");
    let theirs = rules.iter().find(|r| r["own"] == false).unwrap();
    assert!(theirs["sieve"].is_null() && theirs["definition"].is_null(), "{theirs}");
}
