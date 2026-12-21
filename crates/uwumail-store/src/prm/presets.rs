//! Settings presets (docs/plans/prm-channels.md §11): per area `off | balanced | on`, worked out
//! from the stored values (anything else is `custom`), and global presets that set every area at
//! once. One table here, so the apps, the webmail and the portal agree.

use serde_json::{Map, Value, json};

/// The PRM switch (§11.1) and the start page; not part of any preset.
pub const ENABLED_KEY: &str = "prm.enabled";
pub const START_KEY: &str = "prm.start";

/// An area's settings: key, then its value in `off`, `balanced`, `on`. Unset keys count as their
/// `balanced` value.
type Row = (&'static str, Choice, [&'static str; 3]);

#[derive(Clone, Copy)]
enum Choice {
    Bool,
    Ai,
    Rhythm,
    Prompt,
}

const CONTACTS: &[Row] = &[
    ("prm.afterMeeting", Choice::Bool, ["false", "true", "true"]),
    ("prm.chatImport", Choice::Bool, ["false", "true", "true"]),
    ("prm.callLog", Choice::Bool, ["false", "false", "true"]),
    ("prm.photos", Choice::Bool, ["false", "false", "true"]),
    ("prm.ai.notes", Choice::Ai, ["off", "claude", "claude"]),
    ("prm.ai.chats", Choice::Ai, ["off", "local", "claude"]),
    ("prm.ai.mail", Choice::Ai, ["off", "local", "local"]),
    ("prm.payments", Choice::Bool, ["false", "true", "true"]),
    ("prm.rhythm", Choice::Rhythm, ["off", "weekly", "weekly"]),
    ("prm.cheatSheet", Choice::Bool, ["false", "true", "true"]),
];

/// Space (docs/jmap-space.md): the AI sorts captured notes; the journal's extras; the December
/// offer of a year review. The evening review is off in `balanced`: the review worker only looks
/// at accounts that stored `true`.
const SPACE: &[Row] = &[
    ("space.ai", Choice::Bool, ["false", "true", "true"]),
    ("space.journal.mood", Choice::Bool, ["false", "true", "true"]),
    ("space.journal.photos", Choice::Bool, ["false", "true", "true"]),
    ("space.journal.prompts", Choice::Prompt, ["off", "list", "ai"]),
    ("space.journal.review", Choice::Bool, ["false", "false", "true"]),
    ("space.review.december", Choice::Bool, ["false", "true", "true"]),
];

const AREAS: &[(&str, &[Row])] = &[("contacts", CONTACTS), ("space", SPACE)];
const AREA_PRESETS: [&str; 3] = ["off", "balanced", "on"];
/// Global presets and the area preset each stands for.
const GLOBAL_PRESETS: [(&str, &str); 3] = [("quiet", "off"), ("balanced", "balanced"), ("all", "on")];

fn value(choice: Choice, text: &str) -> Value {
    match choice {
        Choice::Bool => Value::Bool(text == "true"),
        Choice::Ai | Choice::Rhythm | Choice::Prompt => Value::String(text.into()),
    }
}

/// Checks a preset-managed key or the switch; `None` when `key` is none of them.
pub fn validate(key: &str, v: &Value) -> Option<Result<(), String>> {
    if key == ENABLED_KEY {
        return Some(if v.is_boolean() { Ok(()) } else { Err(format!("{key} must be true or false")) });
    }
    if key == START_KEY {
        return Some(match v.as_str() {
            Some("today" | "all") => Ok(()),
            _ => Err(format!("{key} must be today or all")),
        });
    }
    let (_, choice, _) = AREAS.iter().flat_map(|(_, rows)| rows.iter()).find(|(name, _, _)| *name == key)?;
    let ok = match choice {
        Choice::Bool => v.is_boolean(),
        Choice::Ai => matches!(v.as_str(), Some("off" | "local" | "claude")),
        Choice::Rhythm => matches!(v.as_str(), Some("off" | "weekly")),
        Choice::Prompt => matches!(v.as_str(), Some("off" | "list" | "ai")),
    };
    Some(if ok { Ok(()) } else { Err(format!("{key} has a value it does not take")) })
}

/// The value of a preset-managed key nobody set: its `balanced` value.
pub fn default_value(key: &str) -> Option<Value> {
    let (_, choice, presets) = AREAS.iter().flat_map(|(_, rows)| rows.iter()).find(|(name, _, _)| *name == key)?;
    Some(value(*choice, presets[1]))
}

/// Whether an area's values are those of its preset number `i`.
fn fits(rows: &[Row], values: &Map<String, Value>, i: usize) -> bool {
    rows.iter().all(|(key, choice, presets)| {
        let current = values.get(*key).cloned().unwrap_or_else(|| value(*choice, presets[1]));
        current == value(*choice, presets[i])
    })
}

fn area_preset(rows: &[Row], values: &Map<String, Value>) -> &'static str {
    (0..AREA_PRESETS.len()).find(|i| fits(rows, values, *i)).map_or("custom", |i| AREA_PRESETS[i])
}

/// `{ "all": …, "areas": { "contacts": … } }` for these settings.
pub fn current(values: &Map<String, Value>) -> Value {
    let areas: Map<String, Value> =
        AREAS.iter().map(|(area, rows)| ((*area).to_owned(), json!(area_preset(rows, values)))).collect();
    // An area whose `on` equals its `balanced` (a single switch) fits both global presets.
    let all = GLOBAL_PRESETS
        .iter()
        .find(|(_, preset)| {
            let i = AREA_PRESETS.iter().position(|p| p == preset).unwrap_or(1);
            AREAS.iter().all(|(_, rows)| fits(rows, values, i))
        })
        .map_or("custom", |(name, _)| name);
    json!({ "all": all, "areas": areas })
}

/// Every preset and what it sets, for clients.
pub fn table() -> Value {
    let areas: Map<String, Value> = AREAS
        .iter()
        .map(|(area, rows)| {
            let presets: Map<String, Value> = AREA_PRESETS
                .iter()
                .enumerate()
                .map(|(i, preset)| {
                    let keys: Map<String, Value> =
                        rows.iter().map(|(key, choice, p)| ((*key).to_owned(), value(*choice, p[i]))).collect();
                    ((*preset).to_owned(), Value::Object(keys))
                })
                .collect();
            ((*area).to_owned(), Value::Object(presets))
        })
        .collect();
    let all: Map<String, Value> = GLOBAL_PRESETS
        .iter()
        .map(|(name, preset)| {
            let set: Map<String, Value> = AREAS.iter().map(|(area, _)| ((*area).to_owned(), json!(preset))).collect();
            ((*name).to_owned(), Value::Object(set))
        })
        .collect();
    json!({ "areas": areas, "all": all })
}

/// The writes of a preset: `area` `None` for a global one.
pub fn writes(area: Option<&str>, preset: &str) -> Result<Vec<(String, Option<Value>)>, String> {
    let (areas, preset): (Vec<&(&str, &[Row])>, &str) = match area {
        None => {
            let (_, preset) = GLOBAL_PRESETS
                .iter()
                .find(|(name, _)| *name == preset)
                .ok_or_else(|| "preset must be quiet, balanced or all".to_owned())?;
            (AREAS.iter().collect(), preset)
        }
        Some(area) => {
            let found = AREAS.iter().find(|(name, _)| *name == area).ok_or_else(|| format!("unknown area {area}"))?;
            (vec![found], preset)
        }
    };
    let index = AREA_PRESETS.iter().position(|p| *p == preset).ok_or("preset must be off, balanced or on")?;
    Ok(areas
        .into_iter()
        .flat_map(|(_, rows)| rows.iter())
        .map(|(key, choice, presets)| ((*key).to_owned(), Some(value(*choice, presets[index]))))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_worked_out_from_the_values() {
        let mut values = Map::new();
        assert_eq!(
            current(&values),
            json!({ "all": "balanced", "areas": { "contacts": "balanced", "space": "balanced" } })
        );
        for (key, v) in writes(None, "quiet").unwrap() {
            values.insert(key, v.unwrap());
        }
        assert_eq!(current(&values)["all"], "quiet");
        values.insert("prm.callLog".into(), json!(true));
        assert_eq!(current(&values), json!({ "all": "custom", "areas": { "contacts": "custom", "space": "off" } }));
        for (key, v) in writes(Some("contacts"), "on").unwrap().into_iter().chain(writes(Some("space"), "on").unwrap())
        {
            assert_eq!(validate(&key, v.as_ref().unwrap()), Some(Ok(())));
            values.insert(key, v.unwrap());
        }
        assert_eq!(current(&values)["all"], "all");
        assert!(writes(None, "on").is_err());
        assert!(writes(Some("spam"), "on").is_err());
        assert_eq!(validate("prm.ai.chats", &json!("someone")).map(|r| r.is_err()), Some(true));
        assert_eq!(validate("theme", &json!("dark")), None);
        assert_eq!(table()["areas"]["contacts"]["off"]["prm.ai.chats"], "off");
        assert_eq!(table()["areas"]["space"]["balanced"]["space.ai"], true);
        assert_eq!(table()["areas"]["space"]["on"]["space.journal.prompts"], "ai");
        assert_eq!(default_value("space.journal.review"), Some(json!(false)));
    }
}
