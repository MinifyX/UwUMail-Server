//! Contact tools (docs/mcp.md, "Tools → Contacts"): the person's address books through JMAP
//! Contacts. Adding an address to the contacts does not make it known; only mail both ways does.

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{
    CONTACTS, Call, FENCE_NOTE, Output, Tool, ToolError, ToolResult, UndoResult, Undone, account_id, jmap_error,
    number, required, schema, string, strings,
};

const READ: &str = "mcp:contacts.read";
const WRITE: &str = "mcp:contacts.write";

/// Contacts per page of `search_contacts`, by default and at most.
const DEFAULT_LIMIT: u64 = 25;
const MAX_LIMIT: u64 = 100;

/// What the server keeps up by itself; left out when comparing a card for undo.
const SERVER_FIELDS: &[&str] = &["updated"];

/// What can't be written back when a card is put back as it was.
const FIXED: &[&str] = &["id", "uid", "@type", "updated", "created", "version"];

pub(crate) fn tools() -> Vec<Tool> {
    let fields = json!({
        "name": { "type": "string", "description": "The full name." },
        "givenName": { "type": "string" },
        "surname": { "type": "string" },
        "emails": { "type": "array", "items": { "type": "string" } },
        "phones": { "type": "array", "items": { "type": "string" } },
        "company": { "type": "string" },
        "jobTitle": { "type": "string" },
        "addresses": { "type": "array", "items": { "type": "string" }, "description": "Postal addresses, one line each." },
        "birthday": { "type": "string", "description": "YYYY-MM-DD, or --MM-DD without the year." },
        "note": { "type": "string" },
    });
    let mut create = fields.clone();
    create["addressBookId"] = json!({ "type": "string", "description": "The default address book if left out." });
    let mut update = fields;
    update["id"] = json!({ "type": "string" });
    update["addressBookId"] = json!({ "type": "string", "description": "Moves the contact to this address book." });
    vec![
        Tool::read(
            "search_contacts",
            "Search contacts",
            READ,
            &format!(
                "Contacts of the person's own and shared address books by name, address, phone or company. \
                 Without anything, all of them. {FENCE_NOTE}"
            ),
            schema(
                json!({
                    "text": { "type": "string", "description": "Words in names, addresses, phones, companies, notes." },
                    "email": { "type": "string" },
                    "phone": { "type": "string" },
                    "company": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_LIMIT },
                    "cursor": { "type": "string", "description": "nextCursor of the previous page." },
                }),
                &[],
            ),
        ),
        Tool::read(
            "get_contact",
            "Get a contact",
            READ,
            &format!("One contact with all its fields. {FENCE_NOTE}"),
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        ),
        Tool::write(
            "create_contact",
            "Create a contact",
            WRITE,
            "A new contact, e.g. from a mail's signature. Needs a name or an email address. Adding an address to \
             the contacts does not make it known.",
            schema(create, &[]),
        ),
        Tool::write(
            "update_contact",
            "Change a contact",
            WRITE,
            "Changes the given fields of a contact; lists (emails, phones, addresses) replace the old ones, an \
             empty string or list removes a field.",
            schema(update, &["id"]),
        ),
        Tool::write(
            "delete_contact",
            "Delete a contact",
            WRITE,
            "Deletes a contact. It can be undone.",
            schema(json!({ "id": { "type": "string" } }), &["id"]),
        )
        .destructive(),
    ]
}

pub(crate) async fn run(call: &mut Call<'_>, name: &str, args: &Value) -> Option<ToolResult> {
    Some(match name {
        "search_contacts" => search_contacts(call, args).await,
        "get_contact" => get_contact(call, args).await,
        "create_contact" => create_contact(call, args).await,
        "update_contact" => update_contact(call, args).await,
        "delete_contact" => delete_contact(call, args).await,
        _ => return None,
    })
}

/// Undoes one of this module's actions (`undo.kind` names which).
pub(crate) async fn undo(call: &mut Call<'_>, kind: &str, undo: &Value) -> Option<UndoResult> {
    Some(match kind {
        "contacts.created" => undo_created(call, undo).await,
        "contacts.updated" => undo_updated(call, undo).await,
        "contacts.deleted" => undo_deleted(call, undo).await,
        _ => return None,
    })
}

// ------------------------------------------------------------------------------------------------
// Helpers

/// The answer of call `n` of a request; a method error becomes the tool's error.
fn answer(responses: &[(String, Value)], n: usize) -> Result<&Value, ToolError> {
    let (name, output) = responses.get(n).ok_or_else(ToolError::internal)?;
    if name == "error" {
        return Err(jmap_error(output));
    }
    Ok(output)
}

fn check_id(id: &str) -> Result<(), ToolError> {
    if id.len() > 1 && id.starts_with('k') {
        Ok(())
    } else {
        Err(ToolError::invalid("id", "must be a contact id (k12)"))
    }
}

/// The address books the person sees, by id: name and whether they may write.
async fn address_books(call: &Call<'_>) -> Result<HashMap<String, Value>, ToolError> {
    let output = call
        .method(
            &[CONTACTS],
            "AddressBook/get",
            json!({ "accountId": account_id(call.account.id), "properties": ["id", "name", "isDefault", "myRights"] }),
        )
        .await?;
    Ok(book_map(&output))
}

fn book_map(output: &Value) -> HashMap<String, Value> {
    output["list"]
        .as_array()
        .map(|list| list.iter().filter_map(|b| Some((b["id"].as_str()?.to_owned(), b.clone()))).collect())
        .unwrap_or_default()
}

/// A card whole, or none.
async fn snapshot(call: &Call<'_>, id: &str) -> Result<Option<Value>, ToolError> {
    let output = call
        .method(&[CONTACTS], "ContactCard/get", json!({ "accountId": account_id(call.account.id), "ids": [id] }))
        .await?;
    Ok(output["list"].get(0).filter(|c| c.is_object()).cloned())
}

/// The values of a JSContact map (`emails`, `phones`, …) in key order.
fn entries(card: &Value, key: &str) -> Vec<Value> {
    let mut list: Vec<(&String, &Value)> = card[key].as_object().map(|m| m.iter().collect()).unwrap_or_default();
    list.sort_by_key(|(k, _)| *k);
    list.into_iter().map(|(_, v)| v.clone()).collect()
}

/// The label of an entry: its contexts and features, e.g. `work`, `mobile`.
fn label(entry: &Value) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for key in ["contexts", "features"] {
        if let Some(map) = entry[key].as_object() {
            words.extend(map.iter().filter(|(_, v)| **v == json!(true)).map(|(k, _)| k.clone()));
        }
    }
    if let Some(text) = entry["label"].as_str() {
        words.push(text.to_owned());
    }
    (!words.is_empty()).then(|| words.join(", "))
}

fn full_name(card: &Value) -> String {
    if let Some(full) = card["name"]["full"].as_str().filter(|f| !f.trim().is_empty()) {
        return full.to_owned();
    }
    let parts: Vec<&str> = card["name"]["components"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|c| c["kind"].as_str() != Some("separator"))
                .filter_map(|c| c["value"].as_str())
                .collect()
        })
        .unwrap_or_default();
    parts.join(" ")
}

fn component(card: &Value, kind: &str) -> Option<String> {
    card["name"]["components"]
        .as_array()?
        .iter()
        .find(|c| c["kind"].as_str() == Some(kind))
        .and_then(|c| c["value"].as_str())
        .map(str::to_owned)
}

fn postal(address: &Value) -> Option<String> {
    if let Some(full) = address["full"].as_str().filter(|f| !f.trim().is_empty()) {
        return Some(full.to_owned());
    }
    let parts: Vec<&str> = address["components"]
        .as_array()?
        .iter()
        .filter(|c| c["kind"].as_str() != Some("separator"))
        .filter_map(|c| c["value"].as_str())
        .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn birthday(card: &Value) -> Option<String> {
    let map = card["anniversaries"].as_object()?;
    let date = &map.values().find(|a| a["kind"].as_str() == Some("birth"))?["date"];
    let (month, day) = (date["month"].as_u64()?, date["day"].as_u64()?);
    Some(match date["year"].as_u64() {
        Some(year) => format!("{year:04}-{month:02}-{day:02}"),
        None => format!("--{month:02}-{day:02}"),
    })
}

/// A card as the model gets it: structured, and as text with the notes fenced.
fn show(call: &Call<'_>, card: &Value, books: &HashMap<String, Value>, full: bool) -> (Value, String) {
    let id = card["id"].as_str().unwrap_or_default();
    let book = card["addressBookIds"].as_object().and_then(|m| m.keys().next().cloned());
    let book_name = book.as_ref().and_then(|b| books.get(b)).and_then(|b| b["name"].as_str()).unwrap_or("").to_owned();
    let name = full_name(card);
    let emails: Vec<Value> = entries(card, "emails")
        .iter()
        .filter_map(|e| Some(json!({ "email": e["address"].as_str()?, "label": label(e) })))
        .collect();
    let phones: Vec<Value> = entries(card, "phones")
        .iter()
        .filter_map(|p| Some(json!({ "phone": p["number"].as_str()?, "label": label(p) })))
        .collect();
    let companies: Vec<String> =
        entries(card, "organizations").iter().filter_map(|o| o["name"].as_str().map(str::to_owned)).collect();
    let titles: Vec<String> =
        entries(card, "titles").iter().filter_map(|t| t["name"].as_str().map(str::to_owned)).collect();
    let addresses: Vec<String> = entries(card, "addresses").iter().filter_map(postal).collect();
    let notes: Vec<String> =
        entries(card, "notes").iter().filter_map(|n| n["note"].as_str().map(str::to_owned)).collect();
    let birthday = birthday(card);
    let online: Vec<String> = entries(card, "onlineServices")
        .iter()
        .filter_map(|s| s["uri"].as_str().or_else(|| s["user"].as_str()).map(str::to_owned))
        .collect();
    let mut structured = json!({
        "id": id,
        "addressBookId": book,
        "addressBook": book_name,
        "name": name,
        "givenName": component(card, "given"),
        "surname": component(card, "surname"),
        "kind": card["kind"].as_str().unwrap_or("individual"),
        "emails": emails,
        "phones": phones,
        "companies": companies,
        "jobTitles": titles,
        "birthday": birthday,
    });
    if full {
        structured["addresses"] = json!(addresses);
        structured["online"] = json!(online);
        structured["notes"] = json!(notes);
        structured["updated"] = card["updated"].clone();
    }

    let mut text = format!("{id}: {}", if name.is_empty() { "(no name)" } else { name.as_str() });
    if !book_name.is_empty() {
        text.push_str(&format!(" [{book_name}]"));
    }
    let show_list = |items: Vec<String>| items.join(", ");
    let email_list: Vec<String> = emails
        .iter()
        .map(|e| match e["label"].as_str() {
            Some(label) => format!("{} ({label})", e["email"].as_str().unwrap_or_default()),
            None => e["email"].as_str().unwrap_or_default().to_owned(),
        })
        .collect();
    let phone_list: Vec<String> = phones
        .iter()
        .map(|p| match p["label"].as_str() {
            Some(label) => format!("{} ({label})", p["phone"].as_str().unwrap_or_default()),
            None => p["phone"].as_str().unwrap_or_default().to_owned(),
        })
        .collect();
    for (title, items) in [
        ("Email", show_list(email_list)),
        ("Phone", show_list(phone_list)),
        ("Company", show_list(companies)),
        ("Job title", show_list(titles)),
    ] {
        if !items.is_empty() {
            text.push_str(&format!("\n  {title}: {items}"));
        }
    }
    if let Some(day) = &birthday {
        text.push_str(&format!("\n  Birthday: {day}"));
    }
    if full {
        for address in &addresses {
            text.push_str(&format!("\n  Address: {address}"));
        }
        if !online.is_empty() {
            text.push_str(&format!("\n  Online: {}", online.join(", ")));
        }
        if !notes.is_empty() {
            // Notes may come from imports: they are someone else's text.
            text.push_str(&format!("\n  Notes:\n{}", call.fence(&notes.join("\n\n"), &[("from", "contact notes")])));
        }
    } else if !notes.is_empty() {
        text.push_str("\n  Has notes (get_contact shows them).");
    }
    (structured, text)
}

// ------------------------------------------------------------------------------------------------
// Reading

async fn search_contacts(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let limit = number(args, "limit")?.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let position: u64 = match string(args, "cursor")? {
        Some(cursor) => cursor.parse().map_err(|_| ToolError::invalid("cursor", "is not a cursor of this tool"))?,
        None => 0,
    };
    let mut filter = Map::new();
    for (arg, condition) in [("text", "text"), ("email", "email"), ("phone", "phone"), ("company", "organization")] {
        if let Some(value) = string(args, arg)?.filter(|v| !v.trim().is_empty()) {
            filter.insert(condition.into(), json!(value));
        }
    }
    let account = account_id(call.account.id);
    let responses = call
        .jmap(
            &[CONTACTS],
            vec![
                ("AddressBook/get", json!({ "accountId": account, "properties": ["id", "name"] })),
                (
                    "ContactCard/query",
                    json!({ "accountId": account, "filter": if filter.is_empty() { Value::Null } else { Value::Object(filter) },
                            "sort": [{ "property": "name/given" }, { "property": "name/surname" }],
                            "position": position, "limit": limit, "calculateTotal": true }),
                ),
                (
                    "ContactCard/get",
                    json!({ "accountId": account,
                            "#ids": { "resultOf": "c1", "name": "ContactCard/query", "path": "/ids" } }),
                ),
            ],
        )
        .await?;
    let books = book_map(answer(&responses, 0)?);
    let query = answer(&responses, 1)?;
    let got = answer(&responses, 2)?;
    let total = query["total"].as_u64().unwrap_or(0);
    let ids: Vec<&str> =
        query["ids"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let by_id: HashMap<&str, &Value> = got["list"]
        .as_array()
        .map(|l| l.iter().filter_map(|c| Some((c["id"].as_str()?, c))).collect())
        .unwrap_or_default();
    let mut contacts = Vec::new();
    let mut texts = Vec::new();
    for id in &ids {
        let Some(card) = by_id.get(id) else { continue };
        let (structured, text) = show(call, card, &books, false);
        contacts.push(structured);
        texts.push(text);
    }
    let next = position + ids.len() as u64;
    let next_cursor = (next < total && !ids.is_empty()).then(|| next.to_string());
    let mut text = format!("{} of {total} contacts.", ids.len());
    if !texts.is_empty() {
        text.push('\n');
        text.push_str(&texts.join("\n"));
    }
    if let Some(cursor) = &next_cursor {
        text.push_str(&format!("\nMore with cursor {cursor}."));
    }
    Ok(Output::new(text, json!({ "contacts": contacts, "total": total, "nextCursor": next_cursor })))
}

async fn get_contact(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_id(&id)?;
    let card = snapshot(call, &id).await?.ok_or_else(|| ToolError::not_found("The contact"))?;
    let books = address_books(call).await?;
    let (structured, text) = show(call, &card, &books, true);
    Ok(Output::new(text, json!({ "contact": structured })))
}

// ------------------------------------------------------------------------------------------------
// Writing

/// A JSContact birthday.
fn birth_date(text: &str) -> Result<Value, ToolError> {
    let bad = || ToolError::invalid("birthday", "must be YYYY-MM-DD or --MM-DD");
    let text = text.trim();
    let (year, rest) = match text.strip_prefix("--") {
        Some(rest) => (None, rest),
        None => {
            let (year, rest) = text.split_once('-').ok_or_else(bad)?;
            (Some(year.parse::<u32>().map_err(|_| bad())?), rest)
        }
    };
    let (month, day) = rest.split_once('-').ok_or_else(bad)?;
    let (month, day) = (month.parse::<u32>().map_err(|_| bad())?, day.parse::<u32>().map_err(|_| bad())?);
    let valid = match year {
        Some(year) => chrono::NaiveDate::from_ymd_opt(year as i32, month, day).is_some(),
        None => chrono::NaiveDate::from_ymd_opt(2000, month, day).is_some(),
    };
    if !valid {
        return Err(bad());
    }
    let mut date = json!({ "@type": "PartialDate", "month": month, "day": day });
    if let Some(year) = year {
        date["year"] = json!(year);
    }
    Ok(date)
}

/// A list given as strings as a JSContact map, `None` for an empty list.
fn list_map(args: &Value, key: &str, prefix: &str, make: impl Fn(&str) -> Value) -> Result<Option<Value>, ToolError> {
    let items: Vec<String> =
        strings(args, key)?.into_iter().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
    if items.len() > 50 {
        return Err(ToolError::invalid(key, "at most 50"));
    }
    if items.is_empty() {
        return Ok(None);
    }
    let map: Map<String, Value> =
        items.iter().enumerate().map(|(n, item)| (format!("{prefix}{}", n + 1), make(item))).collect();
    Ok(Some(Value::Object(map)))
}

/// The fields of `create_contact` and `update_contact` as a patch; `current` is the card before
/// for an update.
fn card_patch(args: &Value, current: Option<&Value>) -> Result<Map<String, Value>, ToolError> {
    let mut patch = Map::new();
    let set = |patch: &mut Map<String, Value>, key: &str, value: Option<Value>| match value {
        Some(value) => {
            patch.insert(key.into(), value);
        }
        // Empty removes it from a card; a new card just leaves it out.
        None if current.is_some() => {
            patch.insert(key.into(), Value::Null);
        }
        None => {}
    };
    let given = string(args, "givenName")?;
    let surname = string(args, "surname")?;
    let full = string(args, "name")?;
    if given.is_some() || surname.is_some() || full.is_some() {
        let given = given.or_else(|| current.and_then(|c| component(c, "given"))).filter(|s| !s.trim().is_empty());
        let surname =
            surname.or_else(|| current.and_then(|c| component(c, "surname"))).filter(|s| !s.trim().is_empty());
        let mut components = Vec::new();
        if let Some(given) = &given {
            components.push(json!({ "kind": "given", "value": given.trim() }));
        }
        if let Some(surname) = &surname {
            components.push(json!({ "kind": "surname", "value": surname.trim() }));
        }
        let full = full.filter(|s| !s.trim().is_empty()).map(|s| s.trim().to_owned()).or_else(|| {
            let joined = [given.as_deref(), surname.as_deref()].into_iter().flatten().collect::<Vec<_>>().join(" ");
            (!joined.trim().is_empty()).then_some(joined)
        });
        let mut name = json!({ "@type": "Name" });
        if !components.is_empty() {
            name["components"] = json!(components);
        }
        if let Some(full) = full {
            name["full"] = json!(full);
        }
        set(&mut patch, "name", (name.as_object().is_some_and(|m| m.len() > 1)).then_some(name));
    }
    if args.get("emails").is_some() {
        let emails = list_map(args, "emails", "e", |a| json!({ "@type": "EmailAddress", "address": a }))?;
        if let Some(bad) = emails
            .as_ref()
            .and_then(|m| m.as_object())
            .and_then(|m| m.values().filter_map(|e| e["address"].as_str()).find(|a| !a.contains('@')))
        {
            return Err(ToolError::invalid("emails", format!("{bad} is not an email address")));
        }
        set(&mut patch, "emails", emails);
    }
    if args.get("phones").is_some() {
        set(&mut patch, "phones", list_map(args, "phones", "p", |n| json!({ "@type": "Phone", "number": n }))?);
    }
    if args.get("addresses").is_some() {
        set(&mut patch, "addresses", list_map(args, "addresses", "a", |a| json!({ "@type": "Address", "full": a }))?);
    }
    if let Some(company) = string(args, "company")? {
        let value =
            (!company.trim().is_empty()).then(|| json!({ "o1": { "@type": "Organization", "name": company.trim() } }));
        set(&mut patch, "organizations", value);
    }
    if let Some(title) = string(args, "jobTitle")? {
        let value = (!title.trim().is_empty())
            .then(|| json!({ "t1": { "@type": "Title", "kind": "title", "name": title.trim() } }));
        set(&mut patch, "titles", value);
    }
    if let Some(note) = string(args, "note")? {
        let value = (!note.trim().is_empty()).then(|| json!({ "n1": { "@type": "Note", "note": note } }));
        set(&mut patch, "notes", value);
    }
    if let Some(day) = string(args, "birthday")? {
        // Other anniversaries stay.
        let existing = current.and_then(|c| c["anniversaries"].as_object());
        let key = existing
            .and_then(|m| m.iter().find(|(_, a)| a["kind"].as_str() == Some("birth")).map(|(k, _)| k.clone()))
            .unwrap_or_else(|| "birth".to_owned());
        let value = if day.trim().is_empty() {
            None
        } else {
            Some(json!({ "@type": "Anniversary", "kind": "birth", "date": birth_date(&day)? }))
        };
        match (existing, value) {
            (Some(_), value) => {
                patch.insert(format!("anniversaries/{key}"), value.unwrap_or(Value::Null));
            }
            (None, Some(value)) => {
                patch.insert("anniversaries".into(), json!({ key: value }));
            }
            (None, None) => {}
        }
    }
    Ok(patch)
}

async fn create_contact(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let mut card = card_patch(args, None)?;
    if !card.contains_key("name") && !card.contains_key("emails") {
        return Err(ToolError::invalid("name", "a contact needs a name or an email address"));
    }
    card.insert("@type".into(), json!("Card"));
    if let Some(book) = string(args, "addressBookId")? {
        card.insert("addressBookIds".into(), json!({ book: true }));
    }
    let output = call
        .set(
            &[CONTACTS],
            "ContactCard/set",
            json!({ "accountId": account_id(call.account.id), "create": { "k": card } }),
        )
        .await?;
    let id = output["created"]["k"]["id"].as_str().map(str::to_owned).ok_or_else(ToolError::internal)?;
    let after = snapshot(call, &id).await?.ok_or_else(ToolError::internal)?;
    let books = address_books(call).await?;
    let (structured, text) = show(call, &after, &books, true);
    Ok(Output::new(format!("Created {text}"), json!({ "contact": structured }))
        .ids(vec![id.clone()])
        .undo(json!({ "kind": "contacts.created", "account": call.account.id, "id": id, "after": after })))
}

async fn update_contact(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_id(&id)?;
    let before = snapshot(call, &id).await?.ok_or_else(|| ToolError::not_found("The contact"))?;
    let mut patch = card_patch(args, Some(&before))?;
    if let Some(book) = string(args, "addressBookId")? {
        patch.insert("addressBookIds".into(), json!({ book: true }));
    }
    if patch.is_empty() {
        return Err(ToolError::invalid("id", "nothing to change was given"));
    }
    call.set(
        &[CONTACTS],
        "ContactCard/set",
        json!({ "accountId": account_id(call.account.id), "update": { &id: patch } }),
    )
    .await?;
    let after = snapshot(call, &id).await?.ok_or_else(ToolError::internal)?;
    let books = address_books(call).await?;
    let (structured, text) = show(call, &after, &books, true);
    Ok(Output::new(format!("Changed {text}"), json!({ "contact": structured })).ids(vec![id.clone()]).undo(json!({
        "kind": "contacts.updated", "account": call.account.id, "id": id, "before": before, "after": after,
    })))
}

async fn delete_contact(call: &mut Call<'_>, args: &Value) -> ToolResult {
    let id = required(args, "id")?;
    check_id(&id)?;
    let before = snapshot(call, &id).await?.ok_or_else(|| ToolError::not_found("The contact"))?;
    call.set(&[CONTACTS], "ContactCard/set", json!({ "accountId": account_id(call.account.id), "destroy": [&id] }))
        .await?;
    let name = full_name(&before);
    Ok(Output::new(format!("Deleted {id} ({name}). It can be undone."), json!({ "deleted": id }))
        .ids(vec![id.clone()])
        .undo(json!({ "kind": "contacts.deleted", "account": call.account.id, "id": id, "before": before })))
}

// ------------------------------------------------------------------------------------------------
// Undo

fn comparable(card: &Value) -> Value {
    let mut card = card.clone();
    if let Some(map) = card.as_object_mut() {
        for key in SERVER_FIELDS {
            map.remove(*key);
        }
    }
    card
}

fn undo_id(undo: &Value) -> Result<String, ToolError> {
    undo["id"].as_str().map(str::to_owned).ok_or_else(ToolError::internal)
}

fn changed_since() -> Undone {
    Undone::Left("changed since".into())
}

async fn undo_created(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let id = undo_id(undo)?;
    let Some(now) = snapshot(call, &id).await? else { return Ok(Undone::Left("gone".into())) };
    if comparable(&now) != comparable(&undo["after"]) {
        return Ok(changed_since());
    }
    call.set(&[CONTACTS], "ContactCard/set", json!({ "accountId": account_id(call.account.id), "destroy": [&id] }))
        .await?;
    Ok(Undone::Done)
}

async fn undo_updated(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let id = undo_id(undo)?;
    let Some(now) = snapshot(call, &id).await? else { return Ok(Undone::Left("gone".into())) };
    if comparable(&now) != comparable(&undo["after"]) {
        return Ok(changed_since());
    }
    let mut patch = Map::new();
    let empty = Map::new();
    let (now, before) = (now.as_object().unwrap_or(&empty), undo["before"].as_object().unwrap_or(&empty));
    for (key, value) in before {
        if !FIXED.contains(&key.as_str()) && now.get(key) != Some(value) {
            patch.insert(key.clone(), value.clone());
        }
    }
    for key in now.keys() {
        if !FIXED.contains(&key.as_str()) && !before.contains_key(key) {
            patch.insert(key.clone(), Value::Null);
        }
    }
    if !patch.is_empty() {
        call.set(
            &[CONTACTS],
            "ContactCard/set",
            json!({ "accountId": account_id(call.account.id), "update": { &id: patch } }),
        )
        .await?;
    }
    Ok(Undone::Done)
}

async fn undo_deleted(call: &mut Call<'_>, undo: &Value) -> UndoResult {
    let mut card = comparable(&undo["before"]);
    let Some(map) = card.as_object_mut() else { return Err(ToolError::internal()) };
    map.remove("id");
    let output = call
        .method(
            &[CONTACTS],
            "ContactCard/set",
            json!({ "accountId": account_id(call.account.id), "create": { "k": card } }),
        )
        .await?;
    let refused = &output["notCreated"]["k"];
    if refused.is_object() {
        return match refused["type"].as_str() {
            // Its uid is taken again: it was put back some other way since.
            Some("alreadyExists") => Ok(changed_since()),
            _ => Err(jmap_error(refused)),
        };
    }
    Ok(Undone::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn birthdays() {
        assert_eq!(
            birth_date("1990-05-17").unwrap(),
            json!({ "@type": "PartialDate", "year": 1990, "month": 5, "day": 17 })
        );
        assert_eq!(birth_date("--02-29").unwrap(), json!({ "@type": "PartialDate", "month": 2, "day": 29 }));
        assert!(birth_date("1990-02-30").is_err());
        assert!(birth_date("May 17").is_err());
    }

    #[test]
    fn patches() {
        let patch = card_patch(&json!({ "givenName": "Nyu", "surname": "Katze", "emails": ["nyu@example.org"] }), None)
            .unwrap();
        assert_eq!(patch["name"]["full"], "Nyu Katze");
        assert_eq!(patch["emails"]["e1"]["address"], "nyu@example.org");
        let current = json!({ "anniversaries": { "x": { "kind": "birth" }, "w": { "kind": "wedding" } } });
        let patch = card_patch(&json!({ "birthday": "", "phones": [] }), Some(&current)).unwrap();
        assert_eq!(Value::Object(patch), json!({ "anniversaries/x": null, "phones": null }));
    }
}
