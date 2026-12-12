//! `Recipient/limits` (docs/jmap-limits.md, OMXP draft 05-jmap.md section 1.1): how large a message
//! each recipient's server takes, so a client can warn about attachments while one writes.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use uwumail_smtp::RecipientLimit;

use super::Ctx;
use crate::error::{MethodError, MethodResult};

pub const MAX_ADDRESSES: usize = 100;
/// How long the call waits for other servers. What is not known by then comes without a size; the
/// servers are still asked, and the next call knows.
const WAIT: Duration = Duration::from_secs(2);

pub async fn limits(ctx: &Ctx<'_>, args: &Value) -> MethodResult<Value> {
    let addresses = args["addresses"]
        .as_array()
        .ok_or_else(|| MethodError::invalid_arguments("addresses must be a list of strings"))?;
    if addresses.len() > MAX_ADDRESSES {
        return Err(MethodError::new("requestTooLarge", format!("at most {MAX_ADDRESSES} addresses")));
    }
    let mut wanted = Vec::new();
    let mut not_found = Vec::new();
    for address in addresses {
        let address = address.as_str().ok_or_else(|| MethodError::invalid_arguments("addresses must be strings"))?;
        match address.rsplit_once('@') {
            Some((local, domain)) if !local.is_empty() && !domain.is_empty() && address.len() <= 320 => {
                wanted.push((address.to_owned(), domain.trim_end_matches('.').to_ascii_lowercase()));
            }
            _ => not_found.push(address.to_owned()),
        }
    }

    // One task per domain, so a server that answers slowly still fills the cache after the wait.
    let mut domains: Vec<&str> = wanted.iter().map(|(_, domain)| domain.as_str()).collect();
    domains.sort_unstable();
    domains.dedup();
    let account = ctx.account.id;
    let mut tasks = tokio::task::JoinSet::new();
    for domain in domains {
        let (smtp, domain) = (ctx.jmap.smtp.clone(), domain.to_owned());
        tasks.spawn(async move { (smtp.recipient_limit(account, &domain).await, domain) });
    }
    let mut found: HashMap<String, RecipientLimit> = HashMap::new();
    let _ = tokio::time::timeout(WAIT, async {
        while let Some(Ok((limit, domain))) = tasks.join_next().await {
            found.insert(domain, limit);
        }
    })
    .await;
    tasks.detach_all();

    let list: Vec<Value> = wanted
        .into_iter()
        .map(|(address, domain)| {
            let mut entry = json!({ "address": address, "transport": "smtp" });
            if let Some(limit) = found.get(&domain) {
                entry["transport"] = json!(limit.transport);
                if let Some(size) = limit.max_message_size {
                    entry["maxMessageSize"] = json!(size);
                }
                if let Some(source) = limit.source {
                    entry["source"] = json!(source);
                }
            }
            entry
        })
        .collect();
    Ok(json!({ "accountId": ctx.account_id(), "list": list, "notFound": not_found }))
}
