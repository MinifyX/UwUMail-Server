//! `Recipient/limits` (docs/jmap-limits.md): the size a recipient's server takes, while writing.

use serde_json::json;

use crate::common::server;

const CORE: &str = "urn:ietf:params:jmap:core";
const LIMITS: &str = "urn:uwumail:jmap:limits";
const MINI: &str = "mini@example.org";

#[tokio::test]
async fn own_domains_get_this_servers_limit_and_nonsense_is_not_found() {
    let server = server().await;
    let account = server.account_id(MINI).await;
    let call = |addresses: serde_json::Value| json!([["Recipient/limits", { "accountId": account, "identityId": "x", "addresses": addresses }, "0"]]);
    let responses = server.api_using(MINI, &[CORE, LIMITS], call(json!(["nyu@EXAMPLE.org", "kein-at"]))).await;
    let result = &responses[0][1];
    assert_eq!(result["list"][0]["address"], "nyu@EXAMPLE.org", "{result}");
    assert_eq!(result["list"][0]["transport"], "local");
    assert!(result["list"][0]["maxMessageSize"].as_u64().unwrap() > 0);
    assert!(result["list"][0].get("source").is_none());
    assert_eq!(result["notFound"], json!(["kein-at"]));

    let many: Vec<String> = (0..101).map(|i| format!("p{i}@example.org")).collect();
    let responses = server.api_using(MINI, &[CORE, LIMITS], call(json!(many))).await;
    assert_eq!(responses[0][1]["type"], "requestTooLarge");
    // Without the capability there is no such method.
    let responses = server.api_using(MINI, &[CORE], call(json!([]))).await;
    assert_eq!(responses[0][1]["type"], "unknownMethod");
}
