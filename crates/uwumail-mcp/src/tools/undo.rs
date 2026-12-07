use serde_json::Value;

use super::{Call, Tool, ToolResult};

pub(crate) fn tools() -> Vec<Tool> {
    Vec::new()
}

pub(crate) async fn run(_call: &mut Call<'_>, _name: &str, _args: &Value) -> Option<ToolResult> {
    None
}
