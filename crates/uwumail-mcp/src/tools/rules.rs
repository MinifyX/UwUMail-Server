//! Labels, mail rules, the vacation reply and masked addresses (docs/mcp.md, "Labels, rules,
//! vacation, masked addresses").
//!
//! Mail rules an assistant makes live in blocks of their own in the person's active Sieve script
//! (docs/sieve.md), each marked with the connection that made it:
//!
//! ```sieve
//! # uwumail-mcp: begin rule r1a2b3c4 connection p12 "Claude"
//! # uwumail-mcp: rule {"name":"Invoices","match":"all","conditions":[…],"actions":[…]}
//! if address :domain :is "from" "stadtwerke.example" {
//!     addflag "rechnungen";
//!     fileinto :mailboxid "m12" "Rechnungen";
//! }
//! # uwumail-mcp: end rule r1a2b3c4
//! ```
//!
//! The assistant never writes Sieve itself: it hands in conditions and actions, and the block is
//! generated from them, so only the allowed actions can come out. What the blocks need is required
//! on a line of its own at the top (`require [...]; # uwumail-mcp: require`), next to whatever the
//! person's own part of the script requires. The whole script is checked with the engine that runs
//! it before it is stored.

use std::collections::BTreeSet;

use chrono::{NaiveDate, NaiveDateTime, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uwumail_store::{AssistLabel, MailboxRole, NOT_FOR_AI_KEYWORD, SieveError, SieveScript};

use super::{
    CORE, Call, MASKED, Output, Tool, ToolError, ToolResult, UndoResult, Undone, VACATION, account_id, boolean, number,
    required, schema, string,
};

const READ: &str = "mcp:rules.read";
const WRITE: &str = "mcp:rules.write";
const VACATION_SCOPE: &str = "mcp:rules.vacation";

/// The base label "Not for AI": never shown to an assistant, never set or tested by its rules.
const NOT_FOR_AI_BASE: &str = "notForAI";

/// Every marker line starts so.
const MARK: &str = "# uwumail-mcp:";
/// Ends the line that requires what the assistants' blocks need.
const OWN_REQUIRE: &str = "# uwumail-mcp: require";
/// Starts the comment line that keeps a rule's definition in its block.
const RULE_LINE: &str = "# uwumail-mcp: rule ";

/// Actions an assistant's rule may never have (docs/mcp.md): they send mail somewhere, answer the
/// sender or make mail disappear. `setflag` replaces every flag, *Not for AI* the person's rules
/// added included (docs/security-audit-0.42.0.md, MCP-1).
const FORBIDDEN: &[&str] = &["redirect", "vacation", "notify", "reject", "ereject", "discard", "enclose", "setflag"];

/// The first line of every assistant block's Sieve: nothing of the rule runs for mail the
/// person's own rules marked *Not for AI* (MCP-1). `hasflag` compares without case.
const GUARD: &str = "if not hasflag \"$notforai\" {";

const MAX_CONDITIONS: usize = 10;
const MAX_ACTIONS: usize = 10;
const MAX_VALUE_CHARS: usize = 500;
const MAX_NAME_CHARS: usize = 100;
const MAX_SUBJECT_CHARS: usize = 300;
const MAX_TEXT_CHARS: usize = 20_000;
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 500;

/// The name of a script made for the assistant's rules when the person has no active one.
const SCRIPT_NAME: &str = "UwUMail";
const SCRIPT_NAME_OTHER: &str = "UwUMail AI";

pub(crate) fn tools() -> Vec<Tool> {
    let condition = json!({
        "type": "object",
        "properties": {
            "field": { "type": "string", "enum": ["from", "to", "cc", "toOrCc", "subject", "header", "body", "size", "label"] },
            "header": { "type": "string", "description": "The header's name, for field header" },
            "op": {
                "type": "string",
                "enum": ["contains", "is", "matches", "domain", "over", "under"],
                "description": "contains (default), is, matches (* and ? wildcards); domain for addresses; over/under for size",
            },
            "value": { "type": ["string", "integer"], "description": "Text to look for; bytes for size; a label's id, name or keyword for label" },
            "not": { "type": "boolean", "description": "The condition must not hold" },
        },
        "required": ["field", "value"],
        "additionalProperties": false,
    });
    let action = json!({
        "type": "object",
        "properties": {
            "action": { "type": "string", "enum": ["fileinto", "keep", "addflag", "removeflag", "stop"] },
            "mailbox": { "type": "string", "description": "For fileinto: a folder id (m12) or its path (Work/Boss)" },
            "flags": {
                "type": "array",
                "items": { "type": "string" },
                "description": "For the flag actions: read, flagged, or labels by id, name or keyword",
            },
        },
        "required": ["action"],
        "additionalProperties": false,
    });
    vec![
        Tool::read(
            "list_labels",
            "List labels",
            READ,
            "The person's labels with their descriptions, ids and keywords. A mail carries a label as its keyword.",
            schema(json!({}), &[]),
        ),
        Tool::write(
            "create_label",
            "Create a label",
            WRITE,
            "Makes a new label. The description says what belongs in it; it helps the person and the automatic \
             labelling. Can be undone while no mail carries it.",
            schema(
                json!({
                    "name": { "type": "string", "description": "Short name, as shown" },
                    "colour": { "type": "string", "description": "#rrggbb" },
                    "description": { "type": "string", "description": "What belongs in it" },
                }),
                &["name"],
            ),
        ),
        Tool::read(
            "list_mail_rules",
            "List mail rules",
            READ,
            "The person's active mail rules made by assistants (readable, with their Sieve text and which \
             connection made them), and whether the person has rules of their own (not shown).",
            schema(json!({}), &[]),
        ),
        Tool::write(
            "set_mail_rule",
            "Set a mail rule",
            WRITE,
            "Makes a mail rule for incoming mail, or changes one this connection made (give its id). Conditions \
             (all or any of them must hold; none means every mail) and actions: fileinto a folder, keep, \
             addflag/removeflag (read, flagged, labels), stop. Flag actions run first, stop last. \
             Forwarding, replying, rejecting, discarding and setflag are not allowed (rule_not_allowed). It runs \
             after the person's own rules and never for mail the person keeps from assistants. Can be undone.",
            schema(
                json!({
                    "id": { "type": "string", "description": "A rule of this connection to change" },
                    "name": { "type": "string", "description": "What the rule is for, in a few words" },
                    "match": { "type": "string", "enum": ["all", "any"], "description": "all (default) or any of the conditions" },
                    "conditions": { "type": "array", "items": condition, "maxItems": MAX_CONDITIONS },
                    "actions": { "type": "array", "items": action, "minItems": 1, "maxItems": MAX_ACTIONS },
                }),
                &["name", "actions"],
            ),
        ),
        Tool::write(
            "delete_mail_rule",
            "Delete a mail rule",
            WRITE,
            "Deletes a mail rule this connection made. Can be undone.",
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        )
        .destructive(),
        Tool::read(
            "get_vacation",
            "Get the vacation reply",
            READ,
            "The vacation reply: whether it is on, from and until when, its subject and text.",
            schema(json!({}), &[]),
        ),
        Tool::write(
            "set_vacation",
            "Set the vacation reply",
            VACATION_SCOPE,
            "Asks to switch the vacation reply on (with its text and dates) or off. It always waits for the \
             person's yes in UwUMail: the answer is status pending with an approvalId. Dates without a time \
             count in the person's time zone, toDate up to the end of that day. Dates left out mean none.",
            schema(
                json!({
                    "isEnabled": { "type": "boolean" },
                    "fromDate": { "type": "string", "description": "RFC 3339 or YYYY-MM-DD" },
                    "toDate": { "type": "string", "description": "RFC 3339 or YYYY-MM-DD" },
                    "subject": { "type": "string" },
                    "textBody": { "type": "string", "description": "The reply's text; needed to switch it on unless there is one" },
                }),
                &["isEnabled"],
            ),
        ),
        Tool::read(
            "list_masked_addresses",
            "List masked addresses",
            READ,
            "The person's masked addresses with their state (pending, enabled, disabled) and what they are for. \
             Deleted ones only with includeDeleted.",
            schema(
                json!({
                    "includeDeleted": { "type": "boolean" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT },
                    "cursor": { "type": "string" },
                }),
                &[],
            ),
        ),
        Tool::write(
            "create_masked_address",
            "Create a masked address",
            WRITE,
            "Makes a new masked address, a random address for one website or purpose that reaches the person.",
            schema(
                json!({
                    "description": { "type": "string", "description": "What it is for" },
                    "forDomain": { "type": "string", "description": "The website, as an origin like https://shop.example.com" },
                    "emailPrefix": { "type": "string", "description": "a-z, 0-9 and _, put in front of the random part" },
                    "domain": { "type": "string", "description": "One of the domains the person may use; the default otherwise" },
                }),
                &["description"],
            ),
        ),
        Tool::write(
            "disable_masked_address",
            "Disable a masked address",
            WRITE,
            "Switches a masked address off: mail to it then goes to the Trash, unseen. Can be undone.",
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        )
        .destructive(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    Some(match name {
        "list_labels" => list_labels(call).await,
        "create_label" => create_label(call, args).await,
        "list_mail_rules" => list_mail_rules(call).await,
        "set_mail_rule" => set_mail_rule(call, args).await,
        "delete_mail_rule" => delete_mail_rule(call, args).await,
        "get_vacation" => get_vacation(call).await,
        "set_vacation" => set_vacation(call, args).await,
        "list_masked_addresses" => list_masked(call, args).await,
        "create_masked_address" => create_masked(call, args).await,
        "disable_masked_address" => disable_masked(call, args).await,
        _ => return None,
    })
}

/// Undoes one of this module's actions (`undo.kind` names which).
pub(crate) async fn undo(call: &mut Call<'_>, kind: &str, undo: &Value) -> Option<super::UndoResult> {
    Some(match kind {
        "rules.labelCreated" => undo_label(call, undo).await,
        "rules.ruleSet" => undo_rule_set(call, undo).await,
        "rules.ruleDeleted" => undo_rule_deleted(call, undo).await,
        "rules.maskedDisabled" => undo_masked(call, undo).await,
        _ => return None,
    })
}

// ---- labels ----

fn hidden_label(label: &AssistLabel) -> bool {
    label.base.as_deref() == Some(NOT_FOR_AI_BASE) || label.keyword.eq_ignore_ascii_case(NOT_FOR_AI_KEYWORD)
}

fn label_id(id: i64) -> String {
    format!("g{id}")
}

/// The labels the assistant may see: all but "Not for AI".
async fn labels(call: &Call<'_>) -> Result<Vec<AssistLabel>, ToolError> {
    let store = call.store();
    let language = store.language_of(call.account.id).await?;
    store.ensure_base_labels(call.account.id, language).await?;
    Ok(store.assist_labels(call.account.id).await?.into_iter().filter(|label| !hidden_label(label)).collect())
}

fn label_json(label: &AssistLabel) -> Value {
    json!({
        "id": label_id(label.id),
        "name": label.name,
        "description": label.description,
        "keyword": label.keyword,
        "colour": label.color,
        "base": label.base,
    })
}

async fn list_labels(call: &mut Call<'_>) -> ToolResult {
    let labels = labels(call).await?;
    let mut text = format!("{} labels:", labels.len());
    for label in &labels {
        text.push_str(&format!("\n- {} ({}, keyword {})", label.name, label_id(label.id), label.keyword));
        if !label.description.is_empty() {
            text.push_str(&format!(": {}", label.description));
        }
    }
    Ok(Output::new(text, json!({ "labels": labels.iter().map(label_json).collect::<Vec<_>>() })))
}

fn colour(value: Option<String>) -> Result<Option<String>, ToolError> {
    let Some(value) = value.map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty()) else { return Ok(None) };
    let hex = value.strip_prefix('#').unwrap_or("");
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ToolError::invalid("colour", "must be #rrggbb"));
    }
    Ok(Some(value))
}

async fn create_label(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let name = required(args, "name")?.trim().to_owned();
    let description = string(args, "description")?.unwrap_or_default().trim().to_owned();
    let color = colour(string(args, "colour")?)?;
    if name.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD)
        || description.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD)
    {
        return Err(ToolError::invalid("name", "can't be used"));
    }
    let store = call.store();
    let language = store.language_of(call.account.id).await?;
    store.ensure_base_labels(call.account.id, language).await?;
    // The hidden label's name is taken, without saying by what.
    let all = store.assist_labels(call.account.id).await?;
    if all.iter().any(|label| hidden_label(label) && label.name.trim().eq_ignore_ascii_case(&name)) {
        return Err(ToolError::invalid("name", "can't be used; choose another name"));
    }
    let label = store.create_assist_label(call.account.id, name, description, color).await?;
    Ok(Output::new(
        format!("Made the label {} ({}, keyword {}).", label.name, label_id(label.id), label.keyword),
        json!({ "label": label_json(&label) }),
    )
    .ids(vec![label_id(label.id)])
    .undo(json!({
        "kind": "rules.labelCreated",
        "labelId": label.id,
        "name": label.name,
        "description": label.description,
        "color": label.color,
    })))
}

async fn undo_label(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let id = undo["labelId"].as_i64().ok_or_else(ToolError::internal)?;
    let store = call.store();
    let labels = store.assist_labels(call.account.id).await?;
    let Some(label) = labels.iter().find(|label| label.id == id) else {
        return Ok(Undone::Left("The label is gone already.".into()));
    };
    if Some(label.name.as_str()) != undo["name"].as_str()
        || Some(label.description.as_str()) != undo["description"].as_str()
        || label.color.as_deref() != undo["color"].as_str()
    {
        return Ok(Undone::Left("The label was changed since; it was left as it is.".into()));
    }
    let counts = store.label_counts(call.account.id).await?;
    if counts.get(&id).is_some_and(|count| count.total > 0) {
        return Ok(Undone::Left("Mail carries the label now; it was left as it is.".into()));
    }
    store.delete_assist_label(call.account.id, id).await?;
    Ok(Undone::Done)
}

// ---- mail rules: the definition ----

/// A rule as the assistant hands it in, checked; kept as JSON in its block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rule {
    name: String,
    /// `all` or `any`.
    #[serde(rename = "match")]
    matching: String,
    conditions: Vec<Condition>,
    actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Condition {
    field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header: Option<String>,
    op: String,
    /// The text; bytes for `size`; the keyword for `label`.
    value: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    not: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Action {
    /// `mailbox` is the JMAP id, `folder` its path when the rule was made (the fallback).
    Fileinto {
        mailbox: String,
        folder: String,
    },
    Keep,
    Addflag {
        flags: Vec<String>,
    },
    /// Refused since MCP-1; still read from definitions stored before.
    Setflag {
        flags: Vec<String>,
    },
    Removeflag {
        flags: Vec<String>,
    },
    Stop,
}

impl Action {
    /// Flags first, then filing, `stop` last: flags apply to the filing after them.
    fn order(&self) -> u8 {
        match self {
            Action::Addflag { .. } | Action::Setflag { .. } | Action::Removeflag { .. } => 0,
            Action::Fileinto { .. } | Action::Keep => 1,
            Action::Stop => 2,
        }
    }
}

/// A label a rule may name.
#[derive(Debug, Clone)]
struct LabelRef {
    id: i64,
    name: String,
    keyword: String,
}

/// A folder a rule may file into.
#[derive(Debug, Clone)]
struct FolderRef {
    id: i64,
    name: String,
    path: String,
}

fn not_allowed(action: &str) -> ToolError {
    ToolError::new("rule_not_allowed", format!("A mail rule of an assistant can't use {action}."))
        .with("action", json!(action))
}

/// Whether any text in `value` names the *Not for AI* keyword, in any case.
fn touches_not_for_ai(value: &Value) -> bool {
    match value {
        Value::String(text) => text.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD),
        Value::Array(list) => list.iter().any(touches_not_for_ai),
        Value::Object(map) => map
            .iter()
            .any(|(key, value)| key.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD) || touches_not_for_ai(value)),
        _ => false,
    }
}

/// The forbidden action the arguments of `set_mail_rule` ask for, if any: the first one.
fn forbidden_action(args: &Value) -> Option<String> {
    if touches_not_for_ai(args) {
        return Some("$notForAI".into());
    }
    let actions = args.get("actions")?.as_array()?;
    actions.iter().find_map(|action| {
        let name = action.get("action").and_then(Value::as_str).or_else(|| action.as_str())?;
        let lower = name.trim().to_ascii_lowercase();
        FORBIDDEN.contains(&lower.as_str()).then_some(lower)
    })
}

/// Text that goes into a Sieve string: one line, no variables.
fn text_value(field: &str, value: &str) -> Result<String, ToolError> {
    if value.trim().is_empty() {
        return Err(ToolError::invalid(field, "is empty"));
    }
    if value.chars().count() > MAX_VALUE_CHARS {
        return Err(ToolError::invalid(field, format!("at most {MAX_VALUE_CHARS} characters")));
    }
    if value.chars().any(char::is_control) {
        return Err(ToolError::invalid(field, "must not contain control characters or line breaks"));
    }
    if value.contains("${") {
        return Err(ToolError::invalid(field, "must not contain ${"));
    }
    Ok(value.to_owned())
}

fn find_label<'a>(labels: &'a [LabelRef], wanted: &str) -> Option<&'a LabelRef> {
    let wanted = wanted.trim();
    labels
        .iter()
        .find(|label| label_id(label.id) == wanted)
        .or_else(|| labels.iter().find(|label| label.keyword.eq_ignore_ascii_case(wanted)))
        .or_else(|| labels.iter().find(|label| label.name.trim().eq_ignore_ascii_case(wanted)))
}

/// A flag as a keyword: read, flagged, or a label.
fn flag(value: &str, labels: &[LabelRef]) -> Result<String, ToolError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "read" | "seen" | "$seen" | "\\seen" => return Ok("$seen".into()),
        "flagged" | "flag" | "$flagged" | "\\flagged" => return Ok("$flagged".into()),
        _ => {}
    }
    find_label(labels, value)
        .map(|label| label.keyword.clone())
        .ok_or_else(|| ToolError::invalid("flags", format!("{value} is not read, flagged or a label; see list_labels")))
}

fn find_folder<'a>(folders: &'a [FolderRef], wanted: &str) -> Result<&'a FolderRef, ToolError> {
    let wanted = wanted.trim().trim_matches('/');
    if let Some(found) = folders.iter().find(|f| format!("m{}", f.id) == wanted) {
        return Ok(found);
    }
    if let Some(found) = folders.iter().find(|f| f.path.eq_ignore_ascii_case(wanted)) {
        return Ok(found);
    }
    let by_name: Vec<&FolderRef> = folders.iter().filter(|f| f.name.eq_ignore_ascii_case(wanted)).collect();
    match by_name.as_slice() {
        [one] => Ok(one),
        [] => Err(ToolError::invalid("mailbox", format!("{wanted} is not a folder; give its id or path"))),
        _ => Err(ToolError::invalid("mailbox", format!("{wanted} names several folders; give its id or path"))),
    }
}

fn condition(item: &Value, labels: &[LabelRef]) -> Result<Condition, ToolError> {
    let field = item
        .get("field")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::invalid("conditions", "each needs a field"))?;
    let op = item.get("op").and_then(Value::as_str).map(str::to_ascii_lowercase);
    let not = item.get("not").and_then(Value::as_bool).unwrap_or(false);
    let raw = match item.get("value") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(ToolError::invalid("conditions", "each needs a value")),
    };
    let text_op = |allowed: &[&str]| -> Result<String, ToolError> {
        let op = op.clone().unwrap_or_else(|| "contains".into());
        if allowed.contains(&op.as_str()) {
            Ok(op)
        } else {
            Err(ToolError::invalid("op", format!("{field} takes {}", allowed.join(", "))))
        }
    };
    let (header, op, value) = match field {
        "from" | "to" | "cc" | "toOrCc" => {
            (None, text_op(&["contains", "is", "matches", "domain"])?, text_value("value", &raw)?)
        }
        "subject" => (None, text_op(&["contains", "is", "matches"])?, text_value("value", &raw)?),
        "header" => {
            let name = item.get("header").and_then(Value::as_str).unwrap_or("").trim();
            if name.is_empty() || name.len() > 76 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return Err(ToolError::invalid("header", "a header name of letters, digits and -"));
            }
            (Some(name.to_owned()), text_op(&["contains", "is", "matches"])?, text_value("value", &raw)?)
        }
        "body" => (None, text_op(&["contains"])?, text_value("value", &raw)?),
        "size" => {
            let op = op.clone().unwrap_or_default();
            if op != "over" && op != "under" {
                return Err(ToolError::invalid("op", "size takes over or under"));
            }
            let bytes: u64 = raw
                .trim()
                .parse()
                .ok()
                .filter(|n| *n <= 1 << 30)
                .ok_or_else(|| ToolError::invalid("value", "size is a number of bytes"))?;
            (None, op, bytes.to_string())
        }
        "label" => {
            let label = find_label(labels, &raw)
                .ok_or_else(|| ToolError::invalid("value", format!("{raw} is not a label; see list_labels")))?;
            (None, "is".to_owned(), label.keyword.clone())
        }
        other => {
            return Err(ToolError::invalid(
                "field",
                format!("{other} is not one of from, to, cc, toOrCc, subject, header, body, size, label"),
            ));
        }
    };
    Ok(Condition { field: field.to_owned(), header, op, value, not })
}

fn action(item: &Value, labels: &[LabelRef], folders: &[FolderRef]) -> Result<Action, ToolError> {
    let name = item
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::invalid("actions", "each needs an action"))?;
    let lower = name.trim().to_ascii_lowercase();
    if FORBIDDEN.contains(&lower.as_str()) {
        return Err(not_allowed(&lower));
    }
    let flags = || -> Result<Vec<String>, ToolError> {
        let list = super::strings(item, "flags")?;
        if list.is_empty() {
            return Err(ToolError::invalid("flags", format!("{lower} needs flags")));
        }
        let mut out: Vec<String> = Vec::new();
        for value in &list {
            let keyword = flag(value, labels)?;
            if !out.contains(&keyword) {
                out.push(keyword);
            }
        }
        Ok(out)
    };
    Ok(match lower.as_str() {
        "fileinto" => {
            let wanted = item
                .get("mailbox")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::invalid("mailbox", "fileinto needs a mailbox"))?;
            let folder = find_folder(folders, wanted)?;
            Action::Fileinto { mailbox: format!("m{}", folder.id), folder: folder.path.clone() }
        }
        "keep" => Action::Keep,
        "addflag" => Action::Addflag { flags: flags()? },
        "removeflag" => Action::Removeflag { flags: flags()? },
        "stop" => Action::Stop,
        other => {
            return Err(ToolError::invalid(
                "action",
                format!("{other} is not one of fileinto, keep, addflag, removeflag, stop"),
            ));
        }
    })
}

/// Checks a rule as handed in and makes it the definition the Sieve is generated from.
fn check_rule(args: &Value, labels: &[LabelRef], folders: &[FolderRef]) -> Result<Rule, ToolError> {
    if let Some(action) = forbidden_action(args) {
        return Err(not_allowed(&action));
    }
    let name = required(args, "name")?.trim().to_owned();
    if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
        return Err(ToolError::invalid("name", format!("one line of at most {MAX_NAME_CHARS} characters")));
    }
    let matching = string(args, "match")?.unwrap_or_else(|| "all".into());
    if matching != "all" && matching != "any" {
        return Err(ToolError::invalid("match", "all or any"));
    }
    let conditions = match args.get("conditions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) if list.len() <= MAX_CONDITIONS => {
            list.iter().map(|item| condition(item, labels)).collect::<Result<_, _>>()?
        }
        Some(Value::Array(_)) => return Err(ToolError::invalid("conditions", format!("at most {MAX_CONDITIONS}"))),
        Some(_) => return Err(ToolError::invalid("conditions", "must be a list")),
    };
    let mut actions: Vec<Action> = match args.get("actions") {
        Some(Value::Array(list)) if list.is_empty() => return Err(ToolError::invalid("actions", "at least one")),
        Some(Value::Array(list)) if list.len() <= MAX_ACTIONS => {
            list.iter().map(|item| action(item, labels, folders)).collect::<Result<_, _>>()?
        }
        Some(Value::Array(_)) => return Err(ToolError::invalid("actions", format!("at most {MAX_ACTIONS}"))),
        _ => return Err(ToolError::invalid("actions", "is required")),
    };
    actions.sort_by_key(Action::order);
    actions.dedup_by(|a, b| matches!((a, b), (Action::Stop, Action::Stop) | (Action::Keep, Action::Keep)));
    Ok(Rule { name, matching, conditions, actions })
}

impl Rule {
    /// The extensions its Sieve needs.
    fn needs(&self) -> BTreeSet<&'static str> {
        // The guard tests a flag.
        let mut needs = BTreeSet::from(["imap4flags"]);
        for condition in &self.conditions {
            match condition.field.as_str() {
                "body" => {
                    needs.insert("body");
                }
                "label" => {
                    needs.insert("imap4flags");
                }
                _ => {}
            }
        }
        for action in &self.actions {
            match action {
                Action::Fileinto { .. } => {
                    needs.insert("fileinto");
                    needs.insert("mailboxid");
                }
                Action::Addflag { .. } | Action::Setflag { .. } | Action::Removeflag { .. } => {
                    needs.insert("imap4flags");
                }
                Action::Keep | Action::Stop => {}
            }
        }
        needs
    }

    /// The rule as Sieve: one `if` with its actions.
    fn sieve(&self) -> String {
        let tests: Vec<String> = self.conditions.iter().map(Condition::sieve).collect();
        let test = match tests.as_slice() {
            [] => "true".to_owned(),
            [one] => one.clone(),
            many => format!("{} ({})", if self.matching == "any" { "anyof" } else { "allof" }, many.join(", ")),
        };
        let mut out = format!("if {test} {{\n");
        for action in &self.actions {
            let line = match action {
                Action::Fileinto { mailbox, folder } => {
                    format!("fileinto :mailboxid {} {};", quote(mailbox), quote(folder))
                }
                Action::Keep => "keep;".to_owned(),
                Action::Addflag { flags } => format!("addflag {};", list(flags)),
                Action::Setflag { flags } => format!("setflag {};", list(flags)),
                Action::Removeflag { flags } => format!("removeflag {};", list(flags)),
                Action::Stop => "stop;".to_owned(),
            };
            out.push_str("    ");
            out.push_str(&line);
            out.push('\n');
        }
        out.push('}');
        out
    }

    /// The rule in a sentence.
    fn describe(&self) -> String {
        let conditions: Vec<String> = self.conditions.iter().map(Condition::describe).collect();
        let when = if conditions.is_empty() {
            "For every mail".to_owned()
        } else {
            format!("If {}", conditions.join(if self.matching == "any" { " or " } else { " and " }))
        };
        let actions: Vec<String> = self
            .actions
            .iter()
            .map(|action| match action {
                Action::Fileinto { folder, .. } => format!("file into {folder}"),
                Action::Keep => "keep in the inbox".to_owned(),
                Action::Addflag { flags } => format!("add {}", describe_flags(flags)),
                Action::Setflag { flags } => format!("set only {}", describe_flags(flags)),
                Action::Removeflag { flags } => format!("remove {}", describe_flags(flags)),
                Action::Stop => "stop (no later rules)".to_owned(),
            })
            .collect();
        format!("{when}: {}.", actions.join(", "))
    }
}

fn describe_flags(flags: &[String]) -> String {
    flags
        .iter()
        .map(|flag| match flag.as_str() {
            "$seen" => "read".to_owned(),
            "$flagged" => "flagged".to_owned(),
            other => format!("label {other}"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Condition {
    fn sieve(&self) -> String {
        let address = |part: &str| match self.op.as_str() {
            "domain" => format!("address :domain :is {part} {}", quote(&self.value)),
            op => format!("address :{op} {part} {}", quote(&self.value)),
        };
        let test = match self.field.as_str() {
            "from" | "to" | "cc" => address(&quote(&self.field)),
            "toOrCc" => address("[\"to\", \"cc\"]"),
            "subject" => format!("header :{} \"subject\" {}", self.op, quote(&self.value)),
            "header" => {
                format!("header :{} {} {}", self.op, quote(self.header.as_deref().unwrap_or("")), quote(&self.value))
            }
            "body" => format!("body :text :contains {}", quote(&self.value)),
            "size" => format!("size :{} {}", self.op, self.value),
            "label" => format!("anyof (header :is \"X-UwUMail-Label\" {0}, hasflag {0})", quote(&self.value)),
            _ => "false".to_owned(),
        };
        if self.not { format!("not {test}") } else { test }
    }

    fn describe(&self) -> String {
        let field = match self.field.as_str() {
            "toOrCc" => "to or cc".to_owned(),
            "header" => format!("header {}", self.header.as_deref().unwrap_or("")),
            other => other.to_owned(),
        };
        let what = match (self.field.as_str(), self.op.as_str()) {
            ("label", _) => format!("has label {}", self.value),
            ("size", op) => format!("size is {op} {} bytes", self.value),
            (_, "domain") => format!("{field} is at the domain \"{}\"", self.value),
            (_, op) => format!("{field} {op} \"{}\"", self.value),
        };
        if self.not { format!("not ({what})") } else { what }
    }
}

/// A Sieve quoted string.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

fn list(items: &[String]) -> String {
    match items {
        [one] => quote(one),
        many => format!("[{}]", many.iter().map(|item| quote(item)).collect::<Vec<_>>().join(", ")),
    }
}

// ---- mail rules: the blocks in the script ----

/// One assistant's rule in the script.
#[derive(Debug, Clone)]
struct Block {
    id: String,
    connection: i64,
    connection_name: String,
    /// First and last line (the markers), counted from 0.
    first: usize,
    last: usize,
    text: String,
    rule: Option<Rule>,
}

/// A connection's name as the marker holds it.
fn marker_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control() && *c != '"').take(60).collect()
}

fn begin_line(id: &str, connection: i64, name: &str) -> String {
    format!("{MARK} begin rule {id} connection p{connection} \"{}\"", marker_name(name))
}

fn end_line(id: &str) -> String {
    format!("{MARK} end rule {id}")
}

fn parse_begin(line: &str) -> Option<(String, i64, String)> {
    let rest = line.trim().strip_prefix(MARK)?.trim_start().strip_prefix("begin rule ")?;
    let (id, rest) = rest.split_once(' ')?;
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let (connection, rest) = rest.strip_prefix("connection p")?.split_once(' ')?;
    let name = rest.strip_prefix('"')?.strip_suffix('"')?;
    Some((id.to_owned(), connection.parse().ok()?, name.to_owned()))
}

/// The assistants' blocks of a script, in order.
fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if let Some((id, connection, connection_name)) = parse_begin(lines[index]) {
            let end = end_line(&id);
            if let Some(offset) = lines[index + 1..].iter().position(|line| line.trim() == end) {
                let last = index + 1 + offset;
                let rule = lines[index..=last]
                    .iter()
                    .find_map(|line| line.trim().strip_prefix(RULE_LINE))
                    .and_then(|json| serde_json::from_str(json).ok());
                out.push(Block {
                    id,
                    connection,
                    connection_name,
                    first: index,
                    last,
                    text: lines[index..=last].iter().map(|l| l.trim_end_matches('\r')).collect::<Vec<_>>().join("\n"),
                    rule,
                });
                index = last + 1;
                continue;
            }
        }
        index += 1;
    }
    out
}

/// A rule's whole block, its Sieve inside the guard.
fn block_text(id: &str, connection: i64, connection_name: &str, rule: &Rule) -> String {
    let definition = serde_json::to_string(rule).unwrap_or_default();
    let inner: Vec<String> = rule.sieve().split('\n').map(|line| format!("    {line}")).collect();
    format!(
        "{}\n{RULE_LINE}{definition}\n{GUARD}\n{}\n}}\n{}",
        begin_line(id, connection, connection_name),
        inner.join("\n"),
        end_line(id)
    )
}

/// Whether a block names *Not for AI* anywhere but in its guard.
fn names_not_for_ai(block: &str) -> bool {
    block.split('\n').any(|line| line.trim() != GUARD && line.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD))
}

/// The script with the block `id` replaced by `block`, or `block` added at the end.
fn with_block(text: &str, id: &str, block: &str) -> String {
    match blocks(text).into_iter().find(|b| b.id == id) {
        Some(found) => {
            let lines: Vec<&str> = text.split('\n').collect();
            let mut out: Vec<&str> = lines[..found.first].to_vec();
            out.push(block);
            out.extend_from_slice(&lines[found.last + 1..]);
            out.join("\n")
        }
        None if text.trim().is_empty() => format!("{block}\n"),
        None => format!("{}\n\n{block}\n", text.trim_end()),
    }
}

/// The script without the block `id` (and the empty line before it).
fn without_block(text: &str, id: &str) -> String {
    let Some(found) = blocks(text).into_iter().find(|b| b.id == id) else { return text.to_owned() };
    let lines: Vec<&str> = text.split('\n').collect();
    let mut first = found.first;
    if first > 0 && lines[first - 1].trim().is_empty() {
        first -= 1;
    }
    let mut out: Vec<&str> = lines[..first].to_vec();
    out.extend_from_slice(&lines[found.last + 1..]);
    let joined = out.join("\n");
    if joined.trim().is_empty() { String::new() } else { format!("{}\n", joined.trim_end()) }
}

fn is_own_require(line: &str) -> bool {
    line.trim_start().starts_with("require") && line.trim_end().ends_with(OWN_REQUIRE)
}

/// The capabilities a script's `require` commands name.
fn declared(text: &str) -> BTreeSet<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = BTreeSet::new();
    let mut in_require = false;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '#' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                i += 1;
                let mut value = String::new();
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    value.push(chars[i]);
                    i += 1;
                }
                if in_require {
                    out.insert(value);
                }
            }
            ';' => in_require = false,
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                if word.eq_ignore_ascii_case("require") {
                    in_require = true;
                } else if word.eq_ignore_ascii_case("text") && chars.get(i) == Some(&':') {
                    // A multi-line string runs up to a line with a single dot.
                    let rest: String = chars[i..].iter().collect();
                    let mut lines = rest.split_inclusive('\n');
                    let mut skipped = lines.next().map(|l| l.chars().count()).unwrap_or(0);
                    let mut found = false;
                    for line in lines {
                        skipped += line.chars().count();
                        if line.trim_end_matches(['\r', '\n']) == "." {
                            found = true;
                            break;
                        }
                    }
                    i += if found { skipped } else { chars.len() - i };
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// The script with the assistants' `require` line made to fit its blocks.
fn fix_requires(text: &str) -> String {
    let rest = text.split('\n').filter(|line| !is_own_require(line)).collect::<Vec<_>>().join("\n");
    let have = declared(&rest);
    let mut need = BTreeSet::new();
    for block in blocks(&rest) {
        if let Some(rule) = block.rule {
            need.extend(rule.needs());
        }
    }
    let missing: Vec<String> = need.into_iter().filter(|n| !have.contains(*n)).map(quote).collect();
    if missing.is_empty() {
        return rest;
    }
    format!("require [{}]; {OWN_REQUIRE}\n{rest}", missing.join(", "))
}

/// A block as the assistant may see it: lines naming *Not for AI* left out, the guard kept.
fn redact(text: &str) -> String {
    text.split('\n')
        .filter(|line| line.trim() == GUARD || !line.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The person's own part of the script: without the assistants' blocks and their `require`.
fn own_part(text: &str) -> String {
    let found = blocks(text);
    let kept: Vec<&str> = text
        .split('\n')
        .enumerate()
        .filter(|(n, line)| !is_own_require(line) && !found.iter().any(|b| (b.first..=b.last).contains(n)))
        .map(|(_, line)| line)
        .collect();
    kept.join("\n").trim().to_owned()
}

fn new_rule_id() -> String {
    let mut bytes = [0u8; 4];
    getrandom::fill(&mut bytes).expect("the system RNG failed");
    format!("r{}", hex::encode(bytes))
}

fn sieve_error(err: SieveError) -> ToolError {
    match err {
        SieveError::TooLarge => ToolError::new("limit_reached", "The Sieve script would be larger than 64 KiB."),
        SieveError::TooMany => ToolError::new("limit_reached", "The person has as many Sieve scripts as there may be."),
        SieveError::NotFound => ToolError::not_found("The Sieve script"),
        SieveError::Store(err) => err.into(),
        other => ToolError::new("invalid_arguments", other.to_string()),
    }
}

/// Checks a script with the engine that runs it.
fn validate(text: &str) -> Result<(), ToolError> {
    uwumail_smtp::sieve::validate(text.as_bytes()).map_err(|why| {
        let why = if why.to_ascii_lowercase().contains(NOT_FOR_AI_KEYWORD) { "it is not valid".into() } else { why };
        ToolError::new("invalid_arguments", format!("The Sieve script would not be valid: {why}"))
    })
}

/// Stores the script: the one it came from, or a new active one.
async fn save(call: &Call<'_>, script: Option<&SieveScript>, text: &str) -> Result<i64, ToolError> {
    let text = if text.trim().is_empty() { "keep;\n" } else { text };
    validate(text)?;
    let store = call.store();
    let account = call.account.id;
    if let Some(script) = script {
        store.update_sieve_script(account, script.id, None, Some(text.as_bytes())).await.map_err(sieve_error)?;
        return Ok(script.id);
    }
    // A new script, so scripts the person switched off stay off.
    let names: Vec<String> = store.sieve_scripts(account).await?.into_iter().map(|s| s.name).collect();
    let name = [SCRIPT_NAME, SCRIPT_NAME_OTHER].into_iter().find(|name| !names.iter().any(|n| n == name));
    let created = store.create_sieve_script(account, name, text.as_bytes()).await.map_err(sieve_error)?;
    store.activate_sieve_script(account, Some(created.id)).await.map_err(sieve_error)?;
    Ok(created.id)
}

/// The folders of the own account the connection sees, with their paths.
async fn folders(call: &mut Call<'_>) -> Result<Vec<FolderRef>, ToolError> {
    let own = call.account.id;
    let mailboxes = call.store().mailboxes(own).await?;
    let view = call.view().await;
    let path = |id: i64| {
        let mut parts = Vec::new();
        let mut next = Some(id);
        while let Some(current) = next {
            let Some(mailbox) = mailboxes.iter().find(|m| m.id == current) else { break };
            parts.push(if mailbox.role == Some(MailboxRole::Inbox) {
                "INBOX".to_owned()
            } else {
                mailbox.name.clone()
            });
            next = mailbox.parent_id;
            if parts.len() > 20 {
                break;
            }
        }
        parts.reverse();
        parts.join("/")
    };
    Ok(mailboxes
        .iter()
        .filter(|m| view.mailbox_visible(own, m.id))
        .map(|m| FolderRef { id: m.id, name: m.name.clone(), path: path(m.id) })
        .collect())
}

/// Whether a block may be shown as it is: made from a definition (not changed by hand) and filing
/// only into folders the connection sees, so it names nothing hidden from it (MCP-5).
fn shown(block: &Block, visible: impl Fn(i64) -> bool) -> bool {
    block.rule.as_ref().is_some_and(|rule| {
        rule.actions.iter().all(|action| match action {
            Action::Fileinto { mailbox, .. } => {
                mailbox.strip_prefix('m').and_then(|id| id.parse().ok()).is_some_and(&visible)
            }
            _ => true,
        })
    })
}

fn rule_json(block: &Block, own: bool, shown: bool) -> Value {
    let rule = block.rule.as_ref().filter(|_| shown);
    json!({
        "id": block.id,
        "connectionId": format!("p{}", block.connection),
        "connectionName": block.connection_name,
        "own": own,
        "name": rule.map(|r| r.name.clone()),
        "description": rule.map(Rule::describe).unwrap_or_else(|| hidden_rule(block)),
        "definition": rule,
        "sieve": if shown { json!(redact(&block.text)) } else { Value::Null },
    })
}

/// What is said of a block that is not shown.
fn hidden_rule(block: &Block) -> String {
    if block.rule.is_some() {
        "(files into a folder this connection doesn't see)".into()
    } else {
        "(changed by hand)".into()
    }
}

/// Lists the assistants' rules. The person's own part of the script is never shown, only that there
/// is one: its rules are how mail is kept from assistants, and what they test (whose mail, which
/// folder) is what they keep hidden (MCP-5).
async fn list_mail_rules(call: &mut Call<'_>) -> ToolResult {
    let Some((script, text)) = call.store().active_sieve_script(call.account.id).await? else {
        return Ok(Output::new(
            "The person has no active mail rules.",
            json!({ "active": false, "rules": [], "personHasRules": false }),
        ));
    };
    let own = call.account.id;
    let mine = call.connection.id;
    let found = blocks(&text);
    let view = call.view().await;
    let visible: Vec<bool> = found.iter().map(|b| shown(b, |id| view.mailbox_visible(own, id))).collect();
    let rules: Vec<Value> =
        found.iter().zip(&visible).map(|(b, shown)| rule_json(b, b.connection == mine, *shown)).collect();
    let person = !own_part(&text).is_empty();
    let mut out = format!("Active script \"{}\".", script.name);
    if found.is_empty() {
        out.push_str(" No rules made by assistants.");
    }
    for (block, shown) in found.iter().zip(&visible) {
        let who = if block.connection == mine { "this connection".to_owned() } else { block.connection_name.clone() };
        let what = block.rule.as_ref().filter(|_| *shown).map(Rule::describe).unwrap_or_else(|| hidden_rule(block));
        out.push_str(&format!("\n- Rule {} by {who}: {what}", block.id));
    }
    if person {
        out.push_str(
            "\nThe person also has rules of their own; they are not shown to assistants. Rules made here run \
             after them.",
        );
    } else {
        out.push_str("\nThe person has no rules of their own.");
    }
    Ok(Output::new(out, json!({ "active": true, "scriptName": script.name, "rules": rules, "personHasRules": person })))
}

/// The block `id` of a script, which must be this connection's.
fn own_block(text: &str, id: &str, connection: i64) -> Result<Block, ToolError> {
    let block = blocks(text).into_iter().find(|b| b.id == id).ok_or_else(|| ToolError::not_found("The rule"))?;
    if block.connection != connection {
        return Err(ToolError::new(
            "forbidden",
            "This rule was made by another connection; only the person or that connection can change it.",
        ));
    }
    Ok(block)
}

async fn set_mail_rule(call: &mut Call<'_>, args: &Value) -> ToolResult {
    if let Some(action) = forbidden_action(args) {
        return Err(not_allowed(&action));
    }
    let labels: Vec<LabelRef> =
        labels(call).await?.into_iter().map(|l| LabelRef { id: l.id, name: l.name, keyword: l.keyword }).collect();
    let folders = folders(call).await?;
    let rule = check_rule(args, &labels, &folders)?;
    let active = call.store().active_sieve_script(call.account.id).await?;
    let text = active.as_ref().map(|(_, text)| text.clone()).unwrap_or_default();
    let connection = call.connection.id;
    let (id, before) = match string(args, "id")? {
        Some(id) => {
            let block = own_block(&text, id.trim(), connection)?;
            (block.id, Some(block.text))
        }
        None => (new_rule_id(), None),
    };
    let block = block_text(&id, connection, &call.connection.name, &rule);
    if names_not_for_ai(&block) {
        return Err(not_allowed("$notForAI"));
    }
    let new_text = fix_requires(&with_block(&text, &id, &block));
    let script_id = save(call, active.as_ref().map(|(s, _)| s), &new_text).await?;
    let description = rule.describe();
    let changed = if before.is_some() { "Changed" } else { "Made" };
    Ok(Output::new(
        format!("{changed} the mail rule {id}: {description}"),
        json!({ "id": id, "name": rule.name, "description": description, "definition": rule, "sieve": rule.sieve() }),
    )
    .ids(vec![id.clone()])
    .undo(json!({ "kind": "rules.ruleSet", "ruleId": id, "scriptId": script_id, "before": before, "after": block })))
}

async fn delete_mail_rule(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?.trim().to_owned();
    let Some((script, text)) = call.store().active_sieve_script(call.account.id).await? else {
        return Err(ToolError::not_found("The rule"));
    };
    let block = own_block(&text, &id, call.connection.id)?;
    let new_text = fix_requires(&without_block(&text, &id));
    save(call, Some(&script), &new_text).await?;
    Ok(Output::new(format!("Deleted the mail rule {id}."), json!({ "id": id, "deleted": true }))
        .ids(vec![id.clone()])
        .undo(json!({ "kind": "rules.ruleDeleted", "ruleId": id, "scriptId": script.id, "block": block.text })))
}

/// The script an undo works on, if it is still there.
async fn undo_script(call: &Call<'_>, undo: &Value) -> Result<Option<(SieveScript, String)>, ToolError> {
    let id = undo["scriptId"].as_i64().ok_or_else(ToolError::internal)?;
    Ok(call.store().sieve_script(call.account.id, id).await?)
}

async fn undo_rule_set(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let (Some(id), Some(after)) = (undo["ruleId"].as_str(), undo["after"].as_str()) else {
        return Err(ToolError::internal());
    };
    let Some((script, text)) = undo_script(call, undo).await? else {
        return Ok(Undone::Left("The Sieve script is gone.".into()));
    };
    match blocks(&text).into_iter().find(|b| b.id == id) {
        Some(block) if block.text == after => {}
        Some(_) => return Ok(Undone::Left("The rule was changed since; it was left as it is.".into())),
        None => return Ok(Undone::Left("The rule is gone already.".into())),
    }
    let new_text = match undo["before"].as_str() {
        Some(before) => with_block(&text, id, before),
        None => without_block(&text, id),
    };
    let new_text = fix_requires(&new_text);
    if validate(&new_text).is_err() {
        return Ok(Undone::Left("The script changed so that the rule can't be put back.".into()));
    }
    save(call, Some(&script), &new_text).await?;
    Ok(Undone::Done)
}

async fn undo_rule_deleted(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let (Some(id), Some(block)) = (undo["ruleId"].as_str(), undo["block"].as_str()) else {
        return Err(ToolError::internal());
    };
    let Some((script, text)) = undo_script(call, undo).await? else {
        return Ok(Undone::Left("The Sieve script is gone.".into()));
    };
    if blocks(&text).iter().any(|b| b.id == id) {
        return Ok(Undone::Left("A rule with this id is there again.".into()));
    }
    let new_text = fix_requires(&with_block(&text, id, block));
    if validate(&new_text).is_err() {
        return Ok(Undone::Left("The script changed so that the rule can't be put back.".into()));
    }
    save(call, Some(&script), &new_text).await?;
    Ok(Undone::Done)
}

// ---- the vacation reply ----

fn utc_secs(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text).ok().map(|t| t.timestamp())
}

fn utc_text(secs: i64) -> String {
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

/// A date the assistant gives: RFC 3339, a local date and time, or a local date (its start, or
/// for `end` the start of the next day).
fn parse_when(text: &str, tz: Tz, end: bool) -> Option<i64> {
    let text = text.trim();
    if let Some(secs) = utc_secs(text) {
        return Some(secs);
    }
    let local = |naive: NaiveDateTime| tz.from_local_datetime(&naive).earliest().map(|t| t.timestamp());
    for format in ["%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M", "%Y-%m-%d %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, format) {
            return local(naive);
        }
    }
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    let date = if end { date.succ_opt()? } else { date };
    local(date.and_hms_opt(0, 0, 0)?)
}

async fn vacation_now(call: &Call<'_>) -> Result<Value, ToolError> {
    let output = call
        .method(&[VACATION], "VacationResponse/get", json!({ "accountId": account_id(call.account.id), "ids": null }))
        .await?;
    Ok(output["list"].get(0).cloned().unwrap_or_else(|| json!({ "isEnabled": false })))
}

async fn get_vacation(call: &mut Call<'_>) -> ToolResult {
    let vacation = vacation_now(call).await?;
    let from = match vacation["fromDate"].as_str().and_then(utc_secs) {
        Some(secs) => Some(call.time(secs).await),
        None => None,
    };
    let to = match vacation["toDate"].as_str().and_then(utc_secs) {
        Some(secs) => Some(call.time(secs).await),
        None => None,
    };
    let enabled = vacation["isEnabled"].as_bool().unwrap_or(false);
    let subject = vacation["subject"].as_str().map(str::to_owned);
    let body = vacation["textBody"].as_str().map(str::to_owned);
    let mut text = if enabled { "The vacation reply is on".to_owned() } else { "The vacation reply is off".to_owned() };
    if let Some(from) = &from {
        text.push_str(&format!(", from {from}"));
    }
    if let Some(to) = &to {
        text.push_str(&format!(", until {to}"));
    }
    text.push('.');
    if let Some(subject) = &subject {
        text.push_str(&format!("\nSubject: {subject}"));
    }
    if let Some(body) = &body {
        text.push_str(&format!("\nText:\n{body}"));
    }
    Ok(Output::new(
        text,
        json!({ "isEnabled": enabled, "fromDate": from, "toDate": to, "subject": subject, "textBody": body }),
    ))
}

fn limited(field: &str, text: String, max: usize) -> Result<String, ToolError> {
    if text.chars().count() > max {
        return Err(ToolError::invalid(field, format!("at most {max} characters")));
    }
    Ok(text)
}

async fn set_vacation(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let enable = boolean(args, "isEnabled")?.ok_or_else(|| ToolError::invalid("isEnabled", "is required"))?;
    let current = vacation_now(call).await?;
    let (kind, patch, details, said) = if enable {
        let tz = call.tz().await;
        let date = |key: &str, end: bool| -> Result<Option<i64>, ToolError> {
            match string(args, key)? {
                None => Ok(None),
                Some(text) if text.trim().is_empty() => Ok(None),
                Some(text) => parse_when(&text, tz, end)
                    .map(Some)
                    .ok_or_else(|| ToolError::invalid(key, "must be RFC 3339 or YYYY-MM-DD")),
            }
        };
        let from = date("fromDate", false)?;
        let to = date("toDate", true)?;
        if let (Some(from), Some(to)) = (from, to)
            && from >= to
        {
            return Err(ToolError::invalid("toDate", "must be after fromDate"));
        }
        if to.is_some_and(|to| to <= chrono::Utc::now().timestamp()) {
            return Err(ToolError::invalid("toDate", "is in the past"));
        }
        let subject = match string(args, "subject")? {
            Some(subject) => Some(subject.trim().to_owned()).filter(|s| !s.is_empty()),
            None => current["subject"].as_str().map(str::to_owned),
        };
        let subject = subject.map(|s| limited("subject", s, MAX_SUBJECT_CHARS)).transpose()?;
        if subject.as_deref().is_some_and(|s| s.chars().any(char::is_control)) {
            return Err(ToolError::invalid("subject", "must be one line"));
        }
        let body = match string(args, "textBody")? {
            Some(body) => body,
            None => current["textBody"].as_str().unwrap_or_default().to_owned(),
        };
        if body.trim().is_empty() {
            return Err(ToolError::invalid("textBody", "is required to switch the vacation reply on"));
        }
        let body = limited("textBody", body, MAX_TEXT_CHARS)?;
        let (from, to) = (from.map(utc_text), to.map(utc_text));
        let patch = json!({
            "isEnabled": true,
            "fromDate": from,
            "toDate": to,
            "subject": subject,
            "textBody": body,
            "htmlBody": null,
        });
        let details =
            json!({ "isEnabled": true, "fromDate": from, "toDate": to, "subject": subject, "textBody": body });
        ("vacation", patch, details, "Asked to switch the vacation reply on.")
    } else {
        if current["isEnabled"].as_bool() != Some(true) {
            return Ok(Output::new("The vacation reply is off already.", json!({ "status": "unchanged" })));
        }
        let details = json!({
            "isEnabled": false,
            "fromDate": current["fromDate"],
            "toDate": current["toDate"],
            "subject": current["subject"],
            "textBody": current["textBody"],
        });
        ("vacationOff", json!({ "isEnabled": false }), details, "Asked to switch the vacation reply off.")
    };
    let language = call.store().language_of(call.account.id).await?;
    let summary = super::summary::text(language, kind, &[("c", call.connection.name.as_str())]);
    let action = json!({
        "using": [CORE, VACATION],
        "calls": [["VacationResponse/set", { "accountId": account_id(call.account.id), "update": { "singleton": patch } }, "c0"]],
        "bind": [],
    });
    let approval = call.approval(kind, summary, details, action).await?;
    Ok(call.pending(&approval, said).await)
}

// ---- masked addresses ----

async fn masked_get(call: &Call<'_>, ids: Option<Vec<String>>) -> Result<Vec<Value>, ToolError> {
    let output = call
        .method(&[MASKED], "MaskedEmail/get", json!({ "accountId": account_id(call.account.id), "ids": ids }))
        .await?;
    Ok(output["list"].as_array().cloned().unwrap_or_default())
}

async fn list_masked(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let deleted = boolean(args, "includeDeleted")?.unwrap_or(false);
    let limit = number(args, "limit")?.map(|n| n as usize).unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let start: usize = match string(args, "cursor")? {
        Some(cursor) => cursor.parse().map_err(|_| ToolError::invalid("cursor", "is not a cursor of this list"))?,
        None => 0,
    };
    let all: Vec<Value> = masked_get(call, None)
        .await?
        .into_iter()
        .filter(|m| deleted || m["state"].as_str() != Some("deleted"))
        .collect();
    let page: Vec<Value> = all.iter().skip(start).take(limit).cloned().collect();
    let next = (start + page.len() < all.len()).then(|| (start + page.len()).to_string());
    let mut items = Vec::new();
    let mut text = format!("{} masked addresses", all.len());
    if start > 0 || next.is_some() {
        text.push_str(&format!(" ({} to {} here)", start + 1, start + page.len()));
    }
    text.push(':');
    for masked in &page {
        let created = match masked["createdAt"].as_str().and_then(utc_secs) {
            Some(secs) => Some(call.time(secs).await),
            None => None,
        };
        let last = match masked["lastMessageAt"].as_str().and_then(utc_secs) {
            Some(secs) => Some(call.time(secs).await),
            None => None,
        };
        let id = masked["id"].as_str().unwrap_or_default();
        let email = masked["email"].as_str().unwrap_or_default();
        let state = masked["state"].as_str().unwrap_or_default();
        let description = masked["description"].as_str().unwrap_or_default();
        let site = masked["forDomain"].as_str().unwrap_or_default();
        text.push_str(&format!("\n- {email} ({id}, {state})"));
        if !description.is_empty() {
            text.push_str(&format!(": {description}"));
        }
        if !site.is_empty() {
            text.push_str(&format!(" [{site}]"));
        }
        items.push(json!({
            "id": id,
            "email": email,
            "state": state,
            "description": description,
            "forDomain": site,
            "url": masked["url"],
            "createdAt": created,
            "createdBy": masked["createdBy"],
            "lastMessageAt": last,
        }));
    }
    Ok(Output::new(text, json!({ "maskedAddresses": items, "total": all.len(), "nextCursor": next })))
}

async fn create_masked(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let description = required(args, "description")?.trim().to_owned();
    let mut object = json!({ "state": "enabled", "description": description });
    for key in ["forDomain", "emailPrefix", "domain"] {
        if let Some(value) = string(args, key)?.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
            object[key] = json!(value);
        }
    }
    let output = call
        .set(
            &[MASKED],
            "MaskedEmail/set",
            json!({ "accountId": account_id(call.account.id), "create": { "k": object } }),
        )
        .await?;
    let created = &output["created"]["k"];
    let id = created["id"].as_str().ok_or_else(ToolError::internal)?.to_owned();
    let email = created["email"].as_str().unwrap_or_default().to_owned();
    Ok(Output::new(
        format!("Made the masked address {email} ({id}) for {description}."),
        json!({ "id": id, "email": email, "state": created["state"], "description": description }),
    )
    .ids(vec![id]))
}

async fn masked_state(call: &Call<'_>, id: &str, state: &str) -> Result<(), ToolError> {
    call.set(
        &[MASKED],
        "MaskedEmail/set",
        json!({ "accountId": account_id(call.account.id), "update": { id: { "state": state } } }),
    )
    .await
    .map(|_| ())
}

async fn disable_masked(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?.trim().to_owned();
    let found = masked_get(call, Some(vec![id.clone()])).await?;
    let masked = found.into_iter().next().ok_or_else(|| ToolError::not_found("The masked address"))?;
    let email = masked["email"].as_str().unwrap_or_default().to_owned();
    let before = match masked["state"].as_str() {
        Some("disabled") => {
            return Ok(Output::new(
                format!("{email} is off already."),
                json!({ "id": id, "email": email, "state": "disabled" }),
            ));
        }
        Some("deleted") | None => return Err(ToolError::not_found("The masked address")),
        // It can never go back to pending: undo switches it on.
        Some(_) => "enabled",
    };
    masked_state(call, &id, "disabled").await?;
    Ok(Output::new(
        format!("Switched {email} off: mail to it now goes to the Trash."),
        json!({ "id": id, "email": email, "state": "disabled" }),
    )
    .ids(vec![id.clone()])
    .undo(json!({ "kind": "rules.maskedDisabled", "id": id, "before": before })))
}

async fn undo_masked(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let (Some(id), Some(before)) = (undo["id"].as_str(), undo["before"].as_str()) else {
        return Err(ToolError::internal());
    };
    let found = masked_get(call, Some(vec![id.to_owned()])).await?;
    match found.first().and_then(|m| m["state"].as_str()) {
        Some("disabled") => {}
        Some(_) => return Ok(Undone::Left("The masked address was changed since; it was left as it is.".into())),
        None => return Ok(Undone::Left("The masked address is gone.".into())),
    }
    masked_state(call, id, before).await?;
    Ok(Undone::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(args: Value) -> Result<Rule, ToolError> {
        let labels = vec![
            LabelRef { id: 3, name: "Rechnung".into(), keyword: "rechnung".into() },
            LabelRef { id: 7, name: "Newsletter".into(), keyword: "newsletter".into() },
        ];
        let folders = vec![
            FolderRef { id: 1, name: "Inbox".into(), path: "INBOX".into() },
            FolderRef { id: 12, name: "Boss".into(), path: "Work/Boss".into() },
        ];
        check_rule(&args, &labels, &folders)
    }

    #[test]
    fn generates_sieve_with_flags_first_and_stop_last() {
        let rule = check(json!({
            "name": "Invoices from the utility",
            "conditions": [
                { "field": "from", "op": "domain", "value": "stadtwerke.example" },
                { "field": "subject", "value": "Rechnung \"März\"" },
            ],
            "actions": [
                { "action": "stop" },
                { "action": "fileinto", "mailbox": "work/boss" },
                { "action": "addflag", "flags": ["Rechnung", "read"] },
            ],
        }))
        .unwrap();
        assert_eq!(
            rule.sieve(),
            "if allof (address :domain :is \"from\" \"stadtwerke.example\", header :contains \"subject\" \
             \"Rechnung \\\"März\\\"\") {\n    addflag [\"rechnung\", \"$seen\"];\n    \
             fileinto :mailboxid \"m12\" \"Work/Boss\";\n    stop;\n}"
        );
        assert_eq!(rule.needs(), BTreeSet::from(["fileinto", "imap4flags", "mailboxid"]));
        assert!(rule.describe().starts_with("If from is at the domain"), "{}", rule.describe());
    }

    #[test]
    fn conditions_any_not_size_label_and_none() {
        let rule = check(json!({
            "name": "x",
            "match": "any",
            "conditions": [
                { "field": "size", "op": "over", "value": 1000000 },
                { "field": "label", "value": "g7", "not": true },
                { "field": "toOrCc", "op": "is", "value": "me@example.org" },
                { "field": "body", "value": "unsubscribe" },
            ],
            "actions": [{ "action": "keep" }],
        }))
        .unwrap();
        assert_eq!(
            rule.sieve(),
            "if anyof (size :over 1000000, not anyof (header :is \"X-UwUMail-Label\" \"newsletter\", hasflag \
             \"newsletter\"), address :is [\"to\", \"cc\"] \"me@example.org\", body :text :contains \"unsubscribe\") \
             {\n    keep;\n}"
        );
        assert_eq!(rule.needs(), BTreeSet::from(["body", "imap4flags"]));
        let always = check(json!({ "name": "y", "actions": [{ "action": "addflag", "flags": ["flagged"] }] })).unwrap();
        assert_eq!(always.sieve(), "if true {\n    addflag \"$flagged\";\n}");
    }

    #[test]
    fn forbidden_actions_are_refused_by_name() {
        for name in ["redirect", "vacation", "notify", "reject", "ereject", "discard", "enclose", "Redirect", "setflag"]
        {
            let err = check(
                json!({ "name": "x", "actions": [{ "action": "keep" }, { "action": name, "address": "a@b.c" }] }),
            )
            .unwrap_err();
            assert_eq!(err.code, "rule_not_allowed", "{name}");
            assert_eq!(err.data["action"], json!(name.to_ascii_lowercase()));
        }
        assert_eq!(
            check(json!({ "name": "x", "actions": [{ "action": "fly" }] })).unwrap_err().code,
            "invalid_arguments"
        );
    }

    #[test]
    fn not_for_ai_is_refused_anywhere() {
        let cases = [
            json!({ "name": "x", "actions": [{ "action": "addflag", "flags": ["$notForAI"] }] }),
            json!({ "name": "x", "actions": [{ "action": "removeflag", "flags": ["$NOTFORAI"] }] }),
            json!({ "name": "x", "conditions": [{ "field": "label", "value": "$notforai" }], "actions": [{ "action": "stop" }] }),
            json!({ "name": "hide $notforai", "actions": [{ "action": "keep" }] }),
        ];
        for args in cases {
            assert_eq!(check(args.clone()).unwrap_err().code, "rule_not_allowed", "{args}");
        }
        // Unknown labels and folders are no labels or folders.
        let unknown_label = json!({ "name": "x", "actions": [{ "action": "addflag", "flags": ["Not for AI"] }] });
        assert_eq!(check(unknown_label).unwrap_err().code, "invalid_arguments");
        let unknown_folder = json!({ "name": "x", "actions": [{ "action": "fileinto", "mailbox": "m99" }] });
        assert_eq!(check(unknown_folder).unwrap_err().code, "invalid_arguments");
    }

    #[test]
    fn values_cannot_break_out() {
        let subject = |value: &str| {
            check(
                json!({ "name": "x", "conditions": [{ "field": "subject", "value": value }], "actions": [{ "action": "keep" }] }),
            )
        };
        assert!(subject("a\nstop;").is_err());
        assert!(subject("${1}").is_err());
        let header = json!({ "name": "x", "conditions": [{ "field": "header", "header": "X-A\"b", "value": "v" }], "actions": [{ "action": "keep" }] });
        assert!(check(header).is_err());
        let rule = subject("a\\\" ; discard; \"").unwrap();
        let text = fix_requires(&with_block("", "r1", &block_text("r1", 1, "C", &rule)));
        assert!(uwumail_smtp::sieve::validate(text.as_bytes()).is_ok(), "{text}");
        assert_eq!(blocks(&text)[0].rule.as_ref(), Some(&rule));
    }

    #[test]
    fn blocks_merge_requires_and_validate() {
        let person = "require [\"fileinto\"];\n# my rules\nif header :contains \"subject\" \"spam\" {\n    fileinto \"Junk\";\n}\n";
        let first = check(json!({
            "name": "Boss",
            "conditions": [{ "field": "from", "value": "boss@" }],
            "actions": [{ "action": "fileinto", "mailbox": "m12" }, { "action": "addflag", "flags": ["flagged"] }],
        }))
        .unwrap();
        let text = fix_requires(&with_block(person, "r1", &block_text("r1", 5, "Cl\"aude", &first)));
        assert!(
            text.starts_with(
                "require [\"imap4flags\", \"mailboxid\"]; # uwumail-mcp: require\nrequire [\"fileinto\"];"
            ),
            "{text}"
        );
        assert!(uwumail_smtp::sieve::validate(text.as_bytes()).is_ok(), "{text}");
        let found = blocks(&text);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].id.as_str(), found[0].connection, found[0].connection_name.as_str()), ("r1", 5, "Claude"));
        assert_eq!(found[0].rule.as_ref(), Some(&first));
        assert_eq!(own_part(&text), person.trim());

        // A second rule, then the first one changed: the order stays.
        let second = check(json!({
            "name": "Big",
            "conditions": [{ "field": "size", "op": "over", "value": "5000000" }],
            "actions": [{ "action": "keep" }],
        }))
        .unwrap();
        let text = fix_requires(&with_block(&text, "r2", &block_text("r2", 6, "Other", &second)));
        let changed = check(json!({ "name": "Boss", "actions": [{ "action": "stop" }] })).unwrap();
        let text = fix_requires(&with_block(&text, "r1", &block_text("r1", 5, "Claude", &changed)));
        let ids: Vec<String> = blocks(&text).into_iter().map(|b| b.id).collect();
        assert_eq!(ids, ["r1", "r2"]);
        // Only the guard needs more than the person declared now.
        assert!(text.starts_with("require [\"imap4flags\"]; # uwumail-mcp: require\n"), "{text}");
        assert!(uwumail_smtp::sieve::validate(text.as_bytes()).is_ok(), "{text}");

        // Taking both out leaves the person's script as it was.
        let text = fix_requires(&without_block(&without_block(&text, "r1"), "r2"));
        assert_eq!(text, person);
    }

    #[test]
    fn assistant_rules_skip_not_for_ai_mail() {
        use uwumail_smtp::sieve::{Envelope, Folder, Target, run};

        let person =
            "require [\"imap4flags\"];\nif header :contains \"from\" \"boss@\" {\n    addflag \"$notForAI\";\n}\n";
        let rule = check(json!({
            "name": "Everything read and filed",
            "actions": [{ "action": "addflag", "flags": ["read"] }, { "action": "fileinto", "mailbox": "m12" }],
        }))
        .unwrap();
        let block = block_text("r1", 5, "Claude", &rule);
        assert!(block.contains(GUARD) && !names_not_for_ai(&block), "{block}");
        let text = fix_requires(&with_block(person, "r1", &block));
        let folders = [Folder { id: 1, path: "Inbox".into() }, Folder { id: 12, path: "Work/Boss".into() }];
        let deliver = |from: &str| {
            let message = format!("From: {from}\r\nTo: mini@example.org\r\nSubject: Hi\r\n\r\nHello\r\n");
            run(text.as_bytes(), message.as_bytes(), Envelope { from, to: "mini@example.org" }, &folders).unwrap()
        };
        // The person's mail kept from assistants: the rule does nothing, the keyword stays.
        let hidden = deliver("boss@example.com");
        assert_eq!(hidden.filings.len(), 1, "{hidden:?}");
        assert_eq!(hidden.filings[0].target, Target::Inbox);
        assert_eq!(hidden.filings[0].keywords, ["$notforai"]);
        // Any other mail: the rule runs.
        let other = deliver("friend@example.net");
        assert_eq!(other.filings.len(), 1, "{other:?}");
        assert_eq!(other.filings[0].keywords, ["$seen"]);
        assert!(matches!(&other.filings[0].target, Target::Folder { name, .. } if name == "Work/Boss"));
        // The block as listed keeps its guard and stays balanced.
        assert!(redact(&block).contains(GUARD));
    }

    #[test]
    fn declared_skips_comments_and_strings() {
        let text = "# require \"body\";\n/* require \"copy\"; */\nrequire [\"fileinto\", \"imap4flags\"];\n\
                    require \"variables\";\nif header :is \"x\" \"require\" { keep; }";
        assert_eq!(
            declared(text),
            BTreeSet::from(["fileinto".to_owned(), "imap4flags".to_owned(), "variables".to_owned()])
        );
    }

    #[test]
    fn redaction_hides_not_for_ai() {
        let text =
            "require [\"imap4flags\"];\nif header :contains \"from\" \"bank\" {\n    addflag \"$notForAI\";\n}\n";
        assert!(!redact(text).to_ascii_lowercase().contains("notforai"));
    }

    #[test]
    fn dates_in_the_persons_zone() {
        let tz: Tz = "Europe/Berlin".parse().unwrap();
        assert_eq!(parse_when("2026-12-24", tz, false).map(utc_text).as_deref(), Some("2026-12-23T23:00:00Z"));
        assert_eq!(parse_when("2026-12-24", tz, true).map(utc_text).as_deref(), Some("2026-12-24T23:00:00Z"));
        assert_eq!(parse_when("2026-12-24T10:00:00Z", tz, true).map(utc_text).as_deref(), Some("2026-12-24T10:00:00Z"));
        assert_eq!(parse_when("2026-12-24T10:00", tz, false).map(utc_text).as_deref(), Some("2026-12-24T09:00:00Z"));
        assert!(parse_when("next week", tz, false).is_none());
    }
}
