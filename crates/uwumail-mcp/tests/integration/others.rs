//! Undo, resources, prompts, and the calendar, contacts, rules and people's notes tools.

use serde_json::json;
use uwumail_store::MailboxRole;

use crate::common::*;

#[tokio::test]
async fn undo_puts_things_back() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.write"]).await;
    let mut client = s.client(&token).await;
    s.know("mini", "sam@example.net").await;
    let mail = s.deliver("mini", &mail_from("sam@example.net", "Archiv", "x", true)).await;
    let inbox = s.mailbox("mini", MailboxRole::Inbox).await;
    let archive = s.mailbox("mini", MailboxRole::Archive).await;
    let moved =
        client.ok("move_emails", json!({ "ids": [format!("e{mail}")], "mailboxId": format!("m{archive}") })).await;
    assert_eq!(s.store.email(s.id("mini").await, mail).await.unwrap().mailbox_ids, vec![archive]);

    let undone = client.ok("undo_action", json!({ "actionId": moved["actionId"] })).await;
    assert_eq!(undone["status"], "undone", "{undone}");
    assert_eq!(s.store.email(s.id("mini").await, mail).await.unwrap().mailbox_ids, vec![inbox]);
    // Twice is once too often.
    assert!(client.tool("undo_action", json!({ "actionId": moved["actionId"] })).await["isError"] == true);

    // Flags, and undo from the portal.
    let flagged = client.ok("set_email_flags", json!({ "ids": [format!("e{mail}")], "flagged": true })).await;
    let activity: i64 = flagged["actionId"].as_str().unwrap()[3..].parse().unwrap();
    let account = s.store.account("mini@example.org").await.unwrap().unwrap();
    assert_eq!(s.mcp.undo_activity(&account, activity).await.unwrap(), "undone");
    assert!(!s.store.email(account.id, mail).await.unwrap().keywords.iter().any(|k| k == "$flagged"));
}

#[tokio::test]
async fn resources_and_prompts() {
    let s = server().await;
    let token = s.token("mini", &["mcp:mail.read", "mcp:calendar.read"]).await;
    let mut client = s.client(&token).await;
    let list = client.rpc("resources/list", json!({})).await;
    let uris: Vec<String> =
        list["result"]["resources"].as_array().unwrap().iter().map(|r| r["uri"].as_str().unwrap().to_owned()).collect();
    assert!(!uris.is_empty(), "{list}");
    for uri in &uris {
        let read = client.rpc("resources/read", json!({ "uri": uri })).await;
        assert!(read.get("result").is_some(), "{uri}: {read}");
    }
    let templates = client.rpc("resources/templates/list", json!({})).await;
    assert!(templates["result"]["resourceTemplates"].as_array().is_some_and(|t| !t.is_empty()), "{templates}");
    let sub = client.rpc("resources/subscribe", json!({ "uri": uris[0] })).await;
    assert!(sub.get("result").is_some(), "{sub}");

    let prompts = client.rpc("prompts/list", json!({})).await;
    let names: Vec<String> = prompts["result"]["prompts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.contains(&"daily_overview".to_owned()), "{names:?}");
    let prompt = client.rpc("prompts/get", json!({ "name": "daily_overview", "arguments": {} })).await;
    assert!(prompt["result"]["messages"].as_array().is_some_and(|m| !m.is_empty()), "{prompt}");
}

#[tokio::test]
async fn calendar_contacts_rules_and_notes() {
    let s = server().await;
    let token =
        s.token("mini", &["mcp:calendar.write", "mcp:contacts.write", "mcp:rules.write", "mcp:prm.write"]).await;
    let mut client = s.client(&token).await;

    let calendars = client.ok("list_calendars", json!({})).await;
    assert!(calendars.to_string().contains("\"id\""), "{calendars}");
    let event = client
        .ok("create_event", json!({ "title": "Zahnarzt", "start": "2026-12-10T09:00", "end": "2026-12-10T10:00" }))
        .await;
    let found = client.ok("search_events", json!({ "after": "2026-12-09", "before": "2026-12-11" })).await;
    assert!(found.to_string().contains("Zahnarzt"), "{found}");
    let undone = client.ok("undo_action", json!({ "actionId": event["actionId"] })).await;
    assert_eq!(undone["status"], "undone", "{undone}");
    let found = client.ok("search_events", json!({ "after": "2026-12-09", "before": "2026-12-11" })).await;
    assert!(!found.to_string().contains("Zahnarzt"), "{found}");

    let contact = client.ok("create_contact", json!({ "name": "Sam Beispiel", "emails": ["sam@example.net"] })).await;
    let found = client.ok("search_contacts", json!({ "text": "Sam" })).await;
    assert!(found.to_string().contains("sam@example.net"), "{found}");
    assert!(contact["actionId"].is_string());

    client.ok("list_labels", json!({})).await;
    let label = client.ok("create_label", json!({ "name": "Rechnungen" })).await;
    assert!(label["label"]["id"].is_string(), "{label}");
    let rule = client
        .ok(
            "set_mail_rule",
            json!({ "name": "Rechnungen", "conditions": [{ "field": "subject", "op": "contains", "value": "Rechnung" }],
                "actions": [{ "action": "addflag", "flags": ["Rechnungen"] }] }),
        )
        .await;
    let rules = client.ok("list_mail_rules", json!({})).await;
    assert!(rules.to_string().contains("Rechnung"), "{rules} {rule}");
    // Forwarding is never the assistant's to set up.
    let code = client
        .error(
            "set_mail_rule",
            json!({ "name": "Weg", "conditions": [], "actions": [{ "action": "redirect", "to": "evil@example.net" }] }),
        )
        .await;
    assert!(code == "rule_not_allowed" || code == "invalid_argument", "{code}");

    let sam = contact["contact"]["id"].as_str().unwrap().to_owned();
    let note = client.ok("create_person_note", json!({ "contactId": sam, "kind": "note", "text": "Mag Tee" })).await;
    assert!(note["actionId"].is_string(), "{note}");
    let notes = client.ok("get_person_notes", json!({ "contactId": sam })).await;
    assert!(notes.to_string().contains("Mag Tee"), "{notes}");
}
