use serde_json::{Value, json};

use crate::{Authorized, Inner};

pub async fn list(_inner: &Inner, _auth: &Authorized) -> Value {
    json!({ "prompts": [] })
}
pub async fn get(_inner: &Inner, _auth: &Authorized, _params: &Value) -> Result<Value, (i64, String)> {
    Err((-32602, "unknown prompt".into()))
}
