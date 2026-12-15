//! The spam filter over JMAP: the rule check on one's own sender list, and the server's and domains'
//! rules, the check over everything and the settings for admins only (docs/jmap-spam-admin.md).

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use uwumail_jmap::SpamSettingsAccess;
use uwumail_store::{NewAccount, Role};

use crate::common::{PASSWORD, args, basic, server_with};

const SENDERS: &str = "urn:uwumail:jmap:senders";
const SPAMADMIN: &str = "urn:uwumail:jmap:spamadmin";

/// Settings in memory, refusing a junk score above 50 like the portal's checks would.
#[derive(Default)]
struct FakeSettings {
    values: Mutex<Map<String, Value>>,
    changed_by: Mutex<Vec<String>>,
}

impl SpamSettingsAccess for FakeSettings {
    fn view(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + Send + '_>> {
        let values = self.values.lock().unwrap().clone();
        Box::pin(async move { Ok(json!({ "values": values, "locked": ["spam.bayes"], "specs": [] })) })
    }

    fn change(
        &self,
        account: uwumail_store::Account,
        _ip: String,
        changes: Map<String, Value>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), (&'static str, String)>> + Send + '_>> {
        Box::pin(async move {
            if changes.get("spam.junk_score").and_then(Value::as_f64).is_some_and(|score| score > 50.0) {
                return Err(("invalidProperties", "spam.junk_score is too high".into()));
            }
            self.values.lock().unwrap().extend(changes);
            self.changed_by.lock().unwrap().push(account.login);
            Ok(())
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn admins_look_after_the_spam_filter_and_people_check_their_own_list() {
    let settings = Arc::new(FakeSettings::default());
    settings.values.lock().unwrap().insert("spam.junk_score".into(), json!(6.0));
    let server = server_with({
        let settings = settings.clone();
        move |jmap| jmap.with_spam_settings(settings)
    })
    .await;
    server
        .store
        .create_account(NewAccount {
            address: "chef@example.org".into(),
            display_name: "Chef".into(),
            password: Some(PASSWORD.into()),
            role: Role::Admin,
            quota_bytes: 0,
            protocols: None,
        })
        .await
        .unwrap();
    let chef = server.account_id("chef@example.org").await;
    let mini = server.account_id("mini@example.org").await;
    let using = ["urn:ietf:params:jmap:core", SENDERS, SPAMADMIN];

    let session = server.session_of("chef@example.org").await;
    assert_eq!(session["accounts"][&chef]["accountCapabilities"][SPAMADMIN]["settings"], true);
    let session = server.session_of("mini@example.org").await;
    assert!(session["capabilities"].get(SPAMADMIN).is_none(), "people do not see the capability");

    let responses = server
        .api_using(
            "chef@example.org",
            &using,
            json!([
                ["SpamRule/set", { "accountId": chef, "create": {
                    "wide": { "list": "block", "value": "*nl-*" },
                    "domain": { "list": "block", "value": "spam.example.com", "scope": "domain:example.org" },
                    "word": { "type": "word", "value": "Casino", "points": 4.0 },
                    "person": { "list": "block", "value": "x@example.net", "scope": "account:mini@example.org" },
                    "past": { "list": "block", "value": "y@example.net", "expiresAt": 1 },
                } }, "0"],
                ["SpamRule/query", { "accountId": chef, "calculateTotal": true }, "1"],
                ["SpamRule/get", { "accountId": chef, "ids": ["#wide", "#word"] }, "2"],
            ]),
        )
        .await;
    let set = args(&responses, 0, "SpamRule/set");
    assert_eq!(set["created"]["word"]["value"], "casino", "{set}");
    assert_eq!(set["notCreated"]["person"]["type"], "invalidProperties", "people's lists stay theirs");
    assert_eq!(set["notCreated"]["past"]["type"], "ruleInvalid");
    assert_eq!(args(&responses, 1, "SpamRule/query")["total"], 3);
    let got = args(&responses, 2, "SpamRule/get");
    assert_eq!(got["list"][1]["points"], 4.0);
    assert_eq!(got["list"][0]["scope"], "server");
    let wide = set["created"]["wide"]["id"].as_str().unwrap().to_owned();

    // Mini's own list: a block the server already refuses, an allow the domain overrides.
    let responses = server
        .api_using(
            "mini@example.org",
            &using,
            json!([
                ["SenderList/set", { "accountId": mini, "create": {
                    "a": { "list": "block", "value": "*nl-news*" },
                    "b": { "list": "allow", "value": "boss@spam.example.com" },
                } }, "0"],
                ["SenderList/findings", { "accountId": mini }, "1"],
                ["SenderList/check", { "accountId": mini, "list": "block", "value": "*NL-NEWS*" }, "2"],
                ["SpamRule/query", { "accountId": mini }, "3"],
                ["SpamSettings/get", { "accountId": mini }, "4"],
            ]),
        )
        .await;
    let found = &args(&responses, 1, "SenderList/findings")["findings"];
    assert_eq!(found.as_array().unwrap().len(), 2, "{found}");
    assert_eq!(found[0]["kind"], "redundant");
    assert_eq!(
        found[0]["other"],
        json!({ "id": null, "type": "sender", "list": null, "kind": null, "value": "*nl-*", "scope": "server" })
    );
    assert_eq!((found[1]["kind"].as_str(), found[1]["full"].as_bool()), (Some("ineffective"), Some(true)));
    assert_eq!(found[1]["other"]["scope"], "domain:example.org");
    let checked = args(&responses, 2, "SenderList/check");
    assert_eq!(
        (checked["value"].as_str(), checked["findings"][0]["kind"].as_str()),
        (Some("*nl-news*"), Some("duplicate"))
    );
    assert_eq!(responses[3][1]["type"], "forbidden");
    assert_eq!(responses[4][1]["type"], "forbidden");

    let responses = server
        .api_using(
            "chef@example.org",
            &using,
            json!([
                ["SpamRule/findings", { "accountId": chef }, "0"],
                ["SpamRule/check", { "accountId": chef, "rule": { "list": "block", "value": "*nl-shop*" } }, "1"],
                ["SpamRule/query", { "accountId": chef, "filter": { "hasFinding": true }, "calculateTotal": true }, "2"],
                ["SpamRule/set", { "accountId": chef, "update": { (wide.as_str()): { "value": "*-nl-*" } } }, "3"],
                ["SpamSettings/get", { "accountId": chef }, "4"],
                ["SpamSettings/set", { "accountId": chef, "update": { "singleton": { "spam.junk_score": 7.5 } } }, "5"],
                ["SpamSettings/set", { "accountId": chef, "update": { "singleton": { "spam.junk_score": 99 } } }, "6"],
                ["SpamSettings/get", { "accountId": chef }, "7"],
            ]),
        )
        .await;
    let all = &args(&responses, 0, "SpamRule/findings")["findings"];
    assert_eq!(all.as_array().unwrap().len(), 2, "people's rules are checked too: {all}");
    assert_eq!(all[0]["other"]["id"], wide.as_str(), "admins see which rule it is");
    let checked = args(&responses, 1, "SpamRule/check");
    assert_eq!(checked["findings"][0]["kind"], "redundant");
    assert_eq!(args(&responses, 2, "SpamRule/query")["total"], 0, "people's rules are not listed here");
    assert_eq!(args(&responses, 3, "SpamRule/set")["updated"][&wide], Value::Null);
    let shown = args(&responses, 4, "SpamSettings/get");
    assert_eq!(
        (shown["list"][0]["spam.junk_score"].as_f64(), shown["locked"][0].as_str()),
        (Some(6.0), Some("spam.bayes"))
    );
    assert_eq!(args(&responses, 5, "SpamSettings/set")["updated"]["singleton"], Value::Null);
    assert_eq!(args(&responses, 6, "SpamSettings/set")["notUpdated"]["singleton"]["type"], "invalidProperties");
    assert_eq!(args(&responses, 7, "SpamSettings/get")["list"][0]["spam.junk_score"], 7.5);
    assert_eq!(*settings.changed_by.lock().unwrap(), vec!["chef@example.org".to_owned()]);

    let log = server.store.audit_log(50, None).await.unwrap();
    assert!(log.iter().any(|entry| entry.action == "spam.ruleChange" && entry.actor == "chef@example.org"));

    let responses = server
        .api_using(
            "chef@example.org",
            &using,
            json!([["SpamRule/set", { "accountId": chef, "destroy": [wide, "l999999"] }, "0"]]),
        )
        .await;
    let set = args(&responses, 0, "SpamRule/set");
    assert_eq!(set["destroyed"].as_array().unwrap().len(), 1);
    assert_eq!(set["notDestroyed"]["l999999"]["type"], "notFound");
}

/// An admin's app password lives on a device and may leak: it never changes the server's spam filter.
#[tokio::test(flavor = "multi_thread")]
async fn an_admins_app_password_does_not_reach_the_server_spam_filter() {
    let server = server_with(|jmap| jmap.with_spam_settings(Arc::new(FakeSettings::default()))).await;
    server
        .store
        .create_account(NewAccount {
            address: "chef@example.org".into(),
            display_name: "Chef".into(),
            password: Some(PASSWORD.into()),
            role: Role::Admin,
            quota_bytes: 0,
            protocols: None,
        })
        .await
        .unwrap();
    let chef = server.account_id("chef@example.org").await;
    let app = server
        .store
        .create_app_password(
            server.id("chef@example.org").await,
            uwumail_store::NewAppPassword {
                name: "Telefon".into(),
                scopes: vec![uwumail_store::AppScope::Mail],
                expires_at: None,
            },
        )
        .await
        .unwrap();
    let (_, response) = server
        .api_as(
            &basic("chef@example.org", &app.secret),
            &["urn:ietf:params:jmap:core", SPAMADMIN],
            json!([
                ["SpamRule/query", { "accountId": chef }, "0"],
                ["SpamSettings/get", { "accountId": chef }, "1"],
            ]),
        )
        .await;
    let responses = response["methodResponses"].as_array().unwrap();
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(response[0], "error", "{index}: {response}");
        assert_eq!(response[1]["type"], "forbidden", "{index}: {response}");
    }

    // The full login still may.
    let session = server.session_of("chef@example.org").await;
    assert!(session["capabilities"].get(SPAMADMIN).is_some());
}
