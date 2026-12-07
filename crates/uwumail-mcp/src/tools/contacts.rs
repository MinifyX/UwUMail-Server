use serde_json::Value;

use super::{Call, Tool, ToolResult};

pub(crate) fn tools() -> Vec<Tool> {
    Vec::new()
}

pub(crate) async fn run(_call: &mut Call<'_>, _name: &str, _args: &Value) -> Option<ToolResult> {
    None
}

/// Undoes one of this module's actions (`undo.kind` names which).
pub(crate) async fn undo(_call: &mut Call<'_>, _kind: &str, _undo: &Value) -> Option<super::UndoResult> {
    None
}
