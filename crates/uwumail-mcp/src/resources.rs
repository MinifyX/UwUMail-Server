use std::sync::Arc;

use serde_json::{Value, json};
use uwumail_store::StateChange;

use crate::session::Session;
use crate::{Authorized, Inner};

pub async fn changed(_inner: &Arc<Inner>, _change: StateChange) {}
pub fn flush(_inner: &Inner) {}
pub async fn list(_inner: &Inner, _auth: &Authorized, _session: &Session) -> Result<Value, (i64, String)> {
    Ok(json!({ "resources": [] }))
}
pub fn templates() -> Value {
    json!({ "resourceTemplates": [] })
}
pub async fn read(_inner: &Inner, _auth: &Authorized, _session: &Arc<Session>, _params: &Value) -> Result<Value, (i64, String)> {
    Err((-32002, "not found".into()))
}
pub fn subscribe(_session: &Session, _params: &Value, _on: bool) -> Result<Value, (i64, String)> {
    Ok(json!({}))
}
