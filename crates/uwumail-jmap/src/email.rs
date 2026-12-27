//! Email objects: JSON from stored metadata and parsed MIME, and messages built from JSON.

use std::borrow::Cow;
use std::collections::HashMap;

use mail_builder::MessageBuilder;
use mail_builder::headers::HeaderType;
use mail_builder::headers::address::Address as BuilderAddress;
use mail_builder::headers::content_type::ContentType as BuilderContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use mail_builder::headers::url::URL;
use mail_builder::mime::{BodyPart, MimePart};
use mail_parser::{Address, HeaderValue, Message, MessageParser, MimeHeaders, PartType};
use serde_json::{Map, Value, json};
use uwumail_store::mime_limits::parse_message;
use uwumail_store::tnef::{self, Decoded, Sub};
use uwumail_store::{BlobHash, EmailAddress, EmailRecord};

use crate::{dates, ids};

pub const DEFAULT_PROPERTIES: &[&str] = &[
    "id",
    "blobId",
    "threadId",
    "mailboxIds",
    "keywords",
    "size",
    "receivedAt",
    "messageId",
    "inReplyTo",
    "references",
    "sender",
    "from",
    "to",
    "cc",
    "bcc",
    "replyTo",
    "subject",
    "sentAt",
    "hasAttachment",
    "preview",
    "bodyValues",
    "textBody",
    "htmlBody",
    "attachments",
];

pub const DEFAULT_BODY_PROPERTIES: &[&str] =
    &["partId", "blobId", "size", "name", "type", "charset", "disposition", "cid", "language", "location"];

/// What the body values of one `Email/get` or `Email/parse` response may hold together. With
/// `fetchAllBodyValues` and no `maxBodyValueBytes`, 500 large messages were answered in full,
/// gigabytes held at once; past this, values come truncated (`isTruncated`). One large message
/// still comes whole.
pub const MAX_BODY_VALUE_BYTES_PER_RESPONSE: usize = 50 * 1024 * 1024;

/// Which body parts get their text in `bodyValues`.
#[derive(Debug, Clone, Copy)]
pub struct BodyValueOptions {
    pub text: bool,
    pub html: bool,
    pub all: bool,
    /// `maxBodyValueBytes`: 0 for no limit.
    pub max_bytes: usize,
    /// What the body values of this email may hold together: what is left of
    /// [`MAX_BODY_VALUE_BYTES_PER_RESPONSE`] for the response.
    pub budget: usize,
}

impl Default for BodyValueOptions {
    fn default() -> Self {
        BodyValueOptions {
            text: false,
            html: false,
            all: false,
            max_bytes: 0,
            budget: MAX_BODY_VALUE_BYTES_PER_RESPONSE,
        }
    }
}

/// The bytes the body values of an email's JSON hold, to take them off the response's budget.
pub fn body_value_bytes(email: &Value) -> usize {
    email
        .get("bodyValues")
        .and_then(Value::as_object)
        .map_or(0, |values| values.values().filter_map(|v| v.get("value").and_then(Value::as_str)).map(str::len).sum())
}

/// Properties that need the raw message.
pub fn needs_raw(properties: &[String]) -> bool {
    properties.iter().any(|p| {
        matches!(
            p.as_str(),
            "headers"
                | "bodyStructure"
                | "bodyValues"
                | "textBody"
                | "htmlBody"
                | "attachments"
                | "uwuSafeHtml"
                | "uwuHasRemoteContent"
        ) || p.starts_with("header:")
    })
}

/// The cleaned HTML body of a message, or nothing when it has none or cleaning it costs too much.
fn safe_html_of(message: &Message<'_>, tnef: &[Decoded], bodies: &Bodies) -> Option<String> {
    let html = match *bodies.html.first()? {
        PartRef::Mime(index) => match &message.parts.get(index)?.body {
            PartType::Html(text) => text.as_ref(),
            _ => return None,
        },
        PartRef::Tnef(k, Sub::Html) => tnef.get(k)?.message.body.html.as_deref()?,
        PartRef::Tnef(..) => return None,
    };
    crate::safe_html::sanitize(html)
}

/// A body part: one of the MIME structure, or one made of a winmail.dat part (the position in
/// the decoded list, and which).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PartRef {
    Mime(usize),
    Tnef(usize, Sub),
}

/// `textBody`, `htmlBody` and `attachments`, with what winmail.dat parts hold (`uwumail_store::tnef`):
/// their attachments and meeting instead of the winmail.dat part itself, and their body where the
/// MIME has none as good (no HTML, or no text at all).
struct Bodies {
    text: Vec<PartRef>,
    html: Vec<PartRef>,
    attachments: Vec<PartRef>,
}

fn bodies(message: &Message<'_>, tnef: &[Decoded]) -> Bodies {
    let mime = |list: &[u32]| list.iter().map(|i| PartRef::Mime(*i as usize)).collect::<Vec<_>>();
    let mut text = mime(&message.text_body);
    let mut html = mime(&message.html_body);
    let mut attachments: Vec<PartRef> = message
        .attachments
        .iter()
        .map(|i| *i as usize)
        .filter(|i| !tnef.iter().any(|d| d.index == *i))
        .map(PartRef::Mime)
        .collect();
    for (k, decoded) in tnef.iter().enumerate() {
        attachments.extend(
            decoded
                .subs()
                .into_iter()
                .filter(|sub| matches!(sub, Sub::Calendar | Sub::Attachment(_)))
                .map(|sub| PartRef::Tnef(k, sub)),
        );
    }
    let with_body =
        tnef.iter().enumerate().find(|(_, d)| d.message.body.text.is_some() || d.message.body.html.is_some());
    if let Some((k, decoded)) = with_body {
        let body = &decoded.message.body;
        let own_html = tnef::mime_has_html(message);
        if !own_html && body.html.is_some() {
            html = vec![PartRef::Tnef(k, Sub::Html)];
        }
        if !tnef::mime_has_text(message) {
            text = vec![PartRef::Tnef(k, if body.text.is_some() { Sub::Text } else { Sub::Html })];
            if own_html || body.html.is_none() {
                html.clone_from(&text);
            }
        }
    }
    Bodies { text, html, attachments }
}

/// Whether the properties need what winmail.dat parts hold.
fn needs_tnef(properties: &[String]) -> bool {
    properties.iter().any(|p| {
        matches!(
            p.as_str(),
            "bodyValues" | "textBody" | "htmlBody" | "attachments" | "uwuSafeHtml" | "uwuHasRemoteContent"
        )
    })
}

/// EmailAddress objects always have a `name`, `null` when there is none (RFC 8621, 4.1.2.3).
fn addresses_or_null(list: &[EmailAddress]) -> Value {
    if list.is_empty() {
        return Value::Null;
    }
    list.iter().map(|address| json!({ "name": address.name, "email": address.email })).collect()
}

fn ids_or_null(list: &[String]) -> Value {
    if list.is_empty() { Value::Null } else { json!(list) }
}

fn parsed_addresses(address: Option<&Address<'_>>) -> Value {
    let list: Vec<Value> = address
        .map(|a| {
            a.iter()
                .filter_map(|addr| Some(json!({ "name": addr.name.as_deref(), "email": addr.address.as_deref()? })))
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() { Value::Null } else { Value::Array(list) }
}

/// `asGroupedAddresses`: groups with their names; addresses outside a group are a group with a
/// `null` name (RFC 8621, 4.1.2.4).
fn grouped_addresses(address: Option<&Address<'_>>) -> Value {
    let addresses = |list: &[mail_parser::Addr<'_>]| -> Vec<Value> {
        list.iter()
            .filter_map(|addr| Some(json!({ "name": addr.name.as_deref(), "email": addr.address.as_deref()? })))
            .collect()
    };
    let groups: Vec<Value> = match address {
        None => Vec::new(),
        Some(Address::List(list)) => vec![json!({ "name": null, "addresses": addresses(list) })],
        Some(Address::Group(groups)) => groups
            .iter()
            .map(|group| json!({ "name": group.name.as_deref(), "addresses": addresses(&group.addresses) }))
            .collect(),
    };
    if groups.is_empty() { Value::Null } else { Value::Array(groups) }
}

fn text_list(value: &HeaderValue<'_>) -> Value {
    match value {
        HeaderValue::Text(id) => json!([id.trim_matches(['<', '>'])]),
        HeaderValue::TextList(list) => {
            json!(list.iter().map(|id| id.trim_matches(['<', '>']).to_owned()).collect::<Vec<_>>())
        }
        _ => Value::Null,
    }
}

/// Raw header name and value (after the colon) as they appear in the message.
fn raw_headers<'x>(raw: &'x [u8], part: &mail_parser::MessagePart<'_>) -> Vec<(Cow<'x, str>, Cow<'x, str>)> {
    part.headers
        .iter()
        .filter_map(|header| {
            let field = raw.get(header.offset_field as usize..header.offset_start as usize)?;
            let value = raw.get(header.offset_start as usize..header.offset_end as usize)?;
            let name = String::from_utf8_lossy(field);
            let name = Cow::Owned(name.trim_end_matches(':').trim().to_owned());
            let value = String::from_utf8_lossy(value);
            let value = Cow::Owned(
                value.strip_suffix("\r\n").or_else(|| value.strip_suffix('\n')).unwrap_or(&value).to_owned(),
            );
            Some((name, value))
        })
        .collect()
}

/// `header:Name[:asForm][:all]`
fn header_property(property: &str, headers: &[(Cow<'_, str>, Cow<'_, str>)]) -> Option<Value> {
    let rest = property.strip_prefix("header:")?;
    let mut parts: Vec<&str> = rest.split(':').collect();
    let all = parts.last() == Some(&"all");
    if all {
        parts.pop();
    }
    let form = if parts.len() > 1 && parts.last().is_some_and(|p| p.starts_with("as")) { parts.pop() } else { None };
    let name = parts.join(":");
    let values: Vec<Value> = headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case(&name))
        .map(|(_, value)| header_form(value, form.unwrap_or("asRaw")))
        .collect();
    Some(if all { Value::Array(values) } else { values.into_iter().last().unwrap_or(Value::Null) })
}

/// Parses a raw header value in one of RFC 8621's forms by letting mail-parser read it
/// under a header name that uses that form.
pub fn header_form(raw_value: &str, form: &str) -> Value {
    let parse = |name: &str| {
        let message = format!("{name}:{raw_value}\r\n\r\n");
        MessageParser::new().parse_headers(message.as_bytes()).map(|m| m.into_owned())
    };
    match form {
        "asText" => parse("Subject").and_then(|m| m.subject().map(|s| json!(s.trim()))).unwrap_or(Value::Null),
        "asAddresses" => parse("To").map(|m| parsed_addresses(m.to())).unwrap_or(Value::Null),
        "asGroupedAddresses" => parse("To").map(|m| grouped_addresses(m.to())).unwrap_or(Value::Null),
        "asMessageIds" => parse("References").map(|m| text_list(m.references())).unwrap_or(Value::Null),
        // A Date keeps the offset the header was written in (RFC 8620, section 1.4).
        "asDate" => parse("Date")
            .and_then(|m| m.date().filter(|d| d.is_valid()).map(|d| json!(d.to_rfc3339())))
            .unwrap_or(Value::Null),
        "asURLs" => {
            let urls: Vec<String> = raw_value
                .split('<')
                .skip(1)
                .filter_map(|chunk| chunk.split_once('>').map(|(url, _)| url.trim().to_owned()))
                .collect();
            if urls.is_empty() { Value::Null } else { json!(urls) }
        }
        _ => json!(raw_value),
    }
}

fn part_type(part: &mail_parser::MessagePart<'_>) -> String {
    match part.content_type() {
        Some(ct) => match &ct.c_subtype {
            Some(sub) => format!("{}/{}", ct.c_type, sub).to_lowercase(),
            None => ct.c_type.to_lowercase(),
        },
        None => match part.body {
            PartType::Text(_) => "text/plain".into(),
            PartType::Html(_) => "text/html".into(),
            PartType::Message(_) => "message/rfc822".into(),
            PartType::Multipart(_) => "multipart/mixed".into(),
            _ => "application/octet-stream".into(),
        },
    }
}

fn part_size(part: &mail_parser::MessagePart<'_>) -> usize {
    match &part.body {
        PartType::Text(text) | PartType::Html(text) => text.len(),
        PartType::Binary(bytes) | PartType::InlineBinary(bytes) => bytes.len(),
        PartType::Message(nested) => nested.raw_message.len(),
        PartType::Multipart(_) => (part.offset_end.saturating_sub(part.offset_body)) as usize,
    }
}

/// Decoded content of a part named by a blob id, for downloads: a MIME part, or one made of a
/// winmail.dat part. `None` for a whole blob.
pub fn blob_content(raw: &[u8], reference: &ids::BlobRef) -> Option<(Vec<u8>, String)> {
    match *reference {
        ids::BlobRef::Whole(_) => None,
        ids::BlobRef::Part(_, index) => part_content(raw, index),
        ids::BlobRef::Tnef(_, index, sub) => {
            let message = parse_message(raw)?;
            let decoded = tnef::decode_part(&message, index)?;
            tnef_content(&decoded, sub)
        }
    }
}

/// The file name a part of a stored message has, when it has one (for UwUDocs/send).
pub fn part_name(raw: &[u8], reference: &ids::BlobRef) -> Option<String> {
    let message = parse_message(raw)?;
    match *reference {
        ids::BlobRef::Whole(_) => None,
        ids::BlobRef::Part(_, index) => message.parts.get(index)?.attachment_name().map(str::to_owned),
        ids::BlobRef::Tnef(_, index, sub) => tnef::decode_part(&message, index)?.attachment(sub)?.name.clone(),
    }
}

/// The content and media type of a part made of a winmail.dat part.
fn tnef_content(decoded: &Decoded, sub: Sub) -> Option<(Vec<u8>, String)> {
    let body = &decoded.message.body;
    Some(match sub {
        Sub::Text => (body.text.clone()?.into_bytes(), "text/plain".into()),
        Sub::Html => (body.html.clone()?.into_bytes(), "text/html".into()),
        Sub::Calendar => (decoded.calendar.clone()?.into_bytes(), "text/calendar".into()),
        Sub::Attachment(n) => {
            let attachment = decoded.attachment(sub)?;
            match &attachment.embedded {
                Some(inner) => (attached_message(inner, &format!("{}.{n}", decoded.index), 0), "message/rfc822".into()),
                None => (attachment.data.clone(), attachment.mime_type.clone()),
            }
        }
    })
}

/// How deep messages attached to attached messages are written out.
const MAX_ATTACHED_DEPTH: usize = 3;

/// A message attached inside winmail.dat, written as a MIME message.
fn attached_message(message: &tnef::decoder::Message, id: &str, depth: usize) -> Vec<u8> {
    let mut builder = MessageBuilder::new()
        .message_id(format!("tnef.{id}@uwumail.invalid"))
        .date(Date::new(message.sent_at.unwrap_or(0)))
        .subject(message.subject.clone().unwrap_or_default());
    if let Some(sender) = &message.sender
        && let Some(email) = &sender.email
    {
        builder =
            builder.from(BuilderAddress::new_address(sender.name.clone().map(Cow::Owned), Cow::Owned(email.clone())));
    }
    if let Some(text) = &message.body.text {
        builder = builder.text_body(text.clone());
    }
    if let Some(html) = &message.body.html {
        builder = builder.html_body(html.clone());
    }
    for (n, attachment) in message.attachments.iter().enumerate() {
        let name = attachment.name.clone().unwrap_or_else(|| "attachment".into());
        builder = match (&attachment.embedded, &attachment.content_id) {
            (Some(inner), _) if depth < MAX_ATTACHED_DEPTH => builder.attachment(
                "message/rfc822",
                eml_name(&name),
                attached_message(inner, &format!("{id}.{}", n + 1), depth + 1),
            ),
            (Some(_), _) => continue,
            (None, Some(cid)) if attachment.inline => {
                builder.inline(attachment.mime_type.clone(), cid.clone(), attachment.data.clone())
            }
            (None, _) => builder.attachment(attachment.mime_type.clone(), name, attachment.data.clone()),
        };
    }
    builder.write_to_vec().unwrap_or_default()
}

/// A file name for an attached message.
fn eml_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".eml") { name.to_owned() } else { format!("{name}.eml") }
}

/// A part made of a winmail.dat part as a JMAP EmailBodyPart.
fn tnef_body_part(hash: &BlobHash, decoded: &Decoded, sub: Sub, properties: &[String]) -> Value {
    let attachment = decoded.attachment(sub);
    let (size, kind) = tnef_content(decoded, sub).map_or((0, String::new()), |(bytes, kind)| (bytes.len(), kind));
    let name = match sub {
        Sub::Calendar => Some("invite.ics".to_owned()),
        Sub::Attachment(_) => attachment.and_then(|a| match &a.embedded {
            Some(inner) => Some(eml_name(a.name.as_deref().or(inner.subject.as_deref()).unwrap_or("message"))),
            None => a.name.clone(),
        }),
        _ => None,
    };
    let mut object = Map::new();
    for property in properties {
        let value = match property.as_str() {
            "partId" => json!(tnef::part_id(decoded.index, sub)),
            "blobId" => json!(ids::tnef_blob(hash, decoded.index, sub)),
            "size" => json!(size),
            "headers" => json!([]),
            "name" => json!(name),
            "type" => json!(kind),
            "charset" => match sub {
                Sub::Text | Sub::Html | Sub::Calendar => json!("utf-8"),
                Sub::Attachment(_) => Value::Null,
            },
            "disposition" => match sub {
                Sub::Text | Sub::Html => Value::Null,
                Sub::Calendar => json!("attachment"),
                Sub::Attachment(_) => json!(if attachment.is_some_and(|a| a.inline) { "inline" } else { "attachment" }),
            },
            "cid" => json!(attachment.and_then(|a| a.content_id.clone())),
            "language" | "subParts" => Value::Null,
            "location" => json!(attachment.and_then(|a| a.content_location.clone())),
            other if other.starts_with("header:") => {
                if other.ends_with(":all") {
                    json!([])
                } else {
                    Value::Null
                }
            }
            _ => continue,
        };
        object.insert(property.clone(), value);
    }
    Value::Object(object)
}

fn part_json(message: &Message<'_>, tnef: &[Decoded], hash: &BlobHash, part: PartRef, properties: &[String]) -> Value {
    match part {
        PartRef::Mime(index) => body_part(message, hash, index, properties, None),
        PartRef::Tnef(k, sub) => tnef.get(k).map_or(Value::Null, |d| tnef_body_part(hash, d, sub, properties)),
    }
}

/// Decoded content of a part, for downloads.
pub fn part_content(raw: &[u8], index: usize) -> Option<(Vec<u8>, String)> {
    let message = parse_message(raw)?;
    let part = message.parts.get(index)?;
    let content_type = part_type(part);
    let bytes = match &part.body {
        PartType::Text(text) | PartType::Html(text) => text.as_bytes().to_vec(),
        PartType::Binary(bytes) | PartType::InlineBinary(bytes) => bytes.to_vec(),
        PartType::Message(nested) => nested.raw_message.to_vec(),
        PartType::Multipart(_) => raw.get(part.offset_body as usize..part.offset_end as usize)?.to_vec(),
    };
    Some((bytes, content_type))
}

/// How deep `bodyStructure` goes; below this a multipart part is shown without its `subParts`,
/// as the IMAP BODYSTRUCTURE does (`uwumail-imap` `mime::MAX_DEPTH`). The parts themselves stay
/// reachable by their `partId` (security-audit-0.16.0 PROTOCOLS-1).
const MAX_STRUCTURE_DEPTH: usize = 32;

/// One part as a JMAP EmailBodyPart. `depth` is how far below the top it is; `None` leaves out
/// the `subParts` of multipart parts.
fn body_part(
    message: &Message<'_>,
    hash: &BlobHash,
    index: usize,
    properties: &[String],
    depth: Option<usize>,
) -> Value {
    let recurse = depth.is_some_and(|depth| depth < MAX_STRUCTURE_DEPTH);
    let Some(part) = message.parts.get(index) else {
        return Value::Null;
    };
    let mut object = Map::new();
    for property in properties {
        let value = match property.as_str() {
            "partId" => match part.body {
                PartType::Multipart(_) => Value::Null,
                _ => json!(index.to_string()),
            },
            "blobId" => match part.body {
                PartType::Multipart(_) => Value::Null,
                _ => json!(ids::part_blob(hash, index)),
            },
            "size" => json!(part_size(part)),
            "headers" => {
                json!(
                    raw_headers(&message.raw_message, part)
                        .iter()
                        .map(|(n, v)| json!({ "name": n, "value": v }))
                        .collect::<Vec<_>>()
                )
            }
            "name" => json!(part.attachment_name()),
            "type" => json!(part_type(part)),
            // Without a charset parameter a text part is US-ASCII, as MIME says (RFC 8621, 4.1.4).
            "charset" => json!(
                part.content_type().and_then(|ct| ct.attribute("charset")).map(str::to_owned).or_else(|| part_type(
                    part
                )
                .starts_with("text/")
                .then(|| "us-ascii".to_owned()))
            ),
            "subParts" => match part.body {
                // Filled in below.
                PartType::Multipart(_) if recurse => continue,
                _ => Value::Null,
            },
            "disposition" => json!(part.content_disposition().map(|d| d.c_type.to_lowercase())),
            "cid" => json!(part.content_id().map(|c| c.trim_matches(['<', '>']).to_owned())),
            "language" => text_list(part.content_language()),
            "location" => json!(part.content_location()),
            other if other.starts_with("header:") => {
                header_property(other, &raw_headers(&message.raw_message, part)).unwrap_or(Value::Null)
            }
            _ => continue,
        };
        object.insert(property.clone(), value);
    }
    if let PartType::Multipart(children) = &part.body
        && recurse
    {
        let sub: Vec<Value> = children
            .iter()
            .map(|child| body_part(message, hash, *child as usize, properties, depth.map(|d| d + 1)))
            .collect();
        object.insert("subParts".into(), Value::Array(sub));
    }
    Value::Object(object)
}

/// `text` cut to at most `max` bytes, at a character boundary, and whether it was cut.
fn truncate(text: &str, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text.to_owned(), false);
    }
    let mut cut = max;
    while !text.is_char_boundary(cut) {
        cut -= 1;
    }
    (text[..cut].to_owned(), true)
}

fn body_values(message: &Message<'_>, tnef: &[Decoded], bodies: &Bodies, options: BodyValueOptions) -> Value {
    let mut values = Map::new();
    let mut left = options.budget;
    let mut add = |part: PartRef| {
        let (id, text, problem) = match part {
            PartRef::Mime(index) => {
                let Some(part) = message.parts.get(index) else { return };
                match &part.body {
                    PartType::Text(text) | PartType::Html(text) => {
                        (index.to_string(), text.as_ref(), part.is_encoding_problem)
                    }
                    _ => return,
                }
            }
            PartRef::Tnef(k, sub) => {
                let Some(decoded) = tnef.get(k) else { return };
                let text = match sub {
                    Sub::Text => decoded.message.body.text.as_deref(),
                    Sub::Html => decoded.message.body.html.as_deref(),
                    _ => None,
                };
                let Some(text) = text else { return };
                (tnef::part_id(decoded.index, sub), text, false)
            }
        };
        // The value has LF line endings, not the CRLF of the message (RFC 8621, 4.1.4).
        let text = text.replace("\r\n", "\n");
        let max = if options.max_bytes == 0 { left } else { options.max_bytes.min(left) };
        let (value, truncated) = truncate(&text, max);
        left -= value.len();
        values.insert(id, json!({ "value": value, "isEncodingProblem": problem, "isTruncated": truncated }));
    };
    if options.all {
        for index in 0..message.parts.len() {
            add(PartRef::Mime(index));
        }
        for (k, decoded) in tnef.iter().enumerate() {
            for sub in decoded.subs().into_iter().filter(|s| matches!(s, Sub::Text | Sub::Html)) {
                add(PartRef::Tnef(k, sub));
            }
        }
    } else {
        if options.text {
            bodies.text.iter().for_each(|part| add(*part));
        }
        if options.html {
            bodies.html.iter().for_each(|part| add(*part));
        }
    }
    Value::Object(values)
}

/// Builds the JSON of an email. `raw` is only needed for body and header properties.
pub fn to_json(
    record: Option<&EmailRecord>,
    raw: Option<&[u8]>,
    hash: &BlobHash,
    properties: &[String],
    body_properties: &[String],
    options: BodyValueOptions,
) -> Value {
    let parsed = raw.and_then(parse_message);
    // What winmail.dat parts hold, only for the properties that show it.
    let tnef = match &parsed {
        Some(m) if needs_tnef(properties) => tnef::decode(m),
        _ => Vec::new(),
    };
    let bodies = parsed.as_ref().map(|m| bodies(m, &tnef));
    let headers =
        parsed.as_ref().and_then(|m| m.parts.first().map(|root| raw_headers(&m.raw_message, root))).unwrap_or_default();
    // Cleaned once, for `uwuSafeHtml` and `uwuHasRemoteContent` alike.
    let safe_html = std::cell::OnceCell::new();
    let safe_html = || {
        safe_html
            .get_or_init(|| parsed.as_ref().zip(bodies.as_ref()).and_then(|(m, b)| safe_html_of(m, &tnef, b)))
            .as_deref()
    };
    let mut object = Map::new();
    for property in properties {
        let value = match (property.as_str(), record, parsed.as_ref()) {
            ("id", Some(r), _) => json!(ids::email(r.id)),
            ("id", None, _) => continue,
            ("blobId", _, _) => json!(ids::blob(hash)),
            ("threadId", Some(r), _) => json!(ids::thread(r.thread_id)),
            ("mailboxIds", Some(r), _) => {
                Value::Object(r.mailbox_ids.iter().map(|m| (ids::mailbox(*m), Value::Bool(true))).collect())
            }
            ("keywords", Some(r), _) => {
                Value::Object(r.keywords.iter().map(|k| (k.clone(), Value::Bool(true))).collect())
            }
            ("size", Some(r), _) => json!(r.size),
            ("size", None, _) => json!(raw.map_or(0, <[u8]>::len)),
            ("receivedAt", Some(r), _) => json!(dates::format(r.received_at)),
            ("threadId" | "mailboxIds" | "keywords" | "receivedAt", None, _) => Value::Null,
            ("messageId", Some(r), _) => r.message_id.as_ref().map_or(Value::Null, |id| json!([id])),
            ("inReplyTo", Some(r), _) => ids_or_null(&r.in_reply_to),
            ("references", Some(r), _) => ids_or_null(&r.references),
            ("sender", Some(r), _) => addresses_or_null(&r.sender),
            ("from", Some(r), _) => addresses_or_null(&r.from),
            ("to", Some(r), _) => addresses_or_null(&r.to),
            ("cc", Some(r), _) => addresses_or_null(&r.cc),
            ("bcc", Some(r), _) => addresses_or_null(&r.bcc),
            ("replyTo", Some(r), _) => addresses_or_null(&r.reply_to),
            ("subject", Some(r), _) => {
                if r.subject.is_empty() {
                    Value::Null
                } else {
                    json!(r.subject)
                }
            }
            ("sentAt", Some(r), _) => r.sent_at.map_or(Value::Null, |t| json!(dates::format(t))),
            ("hasAttachment", Some(r), _) => json!(r.has_attachment),
            ("preview", Some(r), _) => json!(r.preview),
            // Only the server's own notices, never what a message says about itself.
            ("uwuSystemNotice", r, _) => json!(r.is_some_and(|r| r.system_notice)),
            ("messageId", None, Some(m)) => m.message_id().map_or(Value::Null, |id| json!([id])),
            ("inReplyTo", None, Some(m)) => text_list(m.in_reply_to()),
            ("references", None, Some(m)) => text_list(m.references()),
            ("sender", None, Some(m)) => parsed_addresses(m.sender()),
            ("from", None, Some(m)) => parsed_addresses(m.from()),
            ("to", None, Some(m)) => parsed_addresses(m.to()),
            ("cc", None, Some(m)) => parsed_addresses(m.cc()),
            ("bcc", None, Some(m)) => parsed_addresses(m.bcc()),
            ("replyTo", None, Some(m)) => parsed_addresses(m.reply_to()),
            ("subject", None, Some(m)) => json!(m.subject()),
            ("sentAt", None, Some(m)) => m.date().map_or(Value::Null, |d| json!(dates::format(d.to_timestamp()))),
            ("hasAttachment", None, Some(m)) => json!(m.attachment_count() > 0),
            ("preview", None, Some(m)) => {
                json!(m.body_preview(256).map(|p| p.split_whitespace().collect::<Vec<_>>().join(" ")))
            }
            ("headers", _, Some(_)) => {
                json!(headers.iter().map(|(n, v)| json!({ "name": n, "value": v })).collect::<Vec<_>>())
            }
            ("bodyStructure", _, Some(m)) => body_part(m, hash, 0, body_properties, Some(0)),
            ("textBody" | "htmlBody" | "attachments", _, Some(m)) => {
                let Some(bodies) = &bodies else { continue };
                let list = match property.as_str() {
                    "textBody" => &bodies.text,
                    "htmlBody" => &bodies.html,
                    _ => &bodies.attachments,
                };
                json!(list.iter().map(|part| part_json(m, &tnef, hash, *part, body_properties)).collect::<Vec<_>>())
            }
            ("bodyValues", _, Some(m)) => {
                let Some(bodies) = &bodies else { continue };
                body_values(m, &tnef, bodies, options)
            }
            ("uwuSafeHtml", _, Some(_)) => safe_html().map_or(Value::Null, |clean| json!(clean)),
            ("uwuHasRemoteContent", _, Some(_)) => {
                json!(safe_html().is_some_and(crate::safe_html::has_remote_content))
            }
            (other, _, Some(_)) if other.starts_with("header:") => {
                header_property(other, &headers).unwrap_or(Value::Null)
            }
            _ => Value::Null,
        };
        object.insert(property.clone(), value);
    }
    Value::Object(object)
}

/// A problem with an Email object sent by a client.
#[derive(Debug)]
pub struct BuildError {
    pub properties: Vec<String>,
    pub description: String,
    /// The email would be larger than this server builds (`tooLarge`), rather than malformed.
    pub too_large: bool,
}

fn build_error(property: &str, description: impl Into<String>) -> BuildError {
    BuildError { properties: vec![property.to_owned()], description: description.into(), too_large: false }
}

fn build_errors(properties: Vec<String>, description: impl Into<String>) -> BuildError {
    BuildError { properties, description: description.into(), too_large: false }
}

fn too_large(description: impl Into<String>) -> BuildError {
    BuildError { too_large: true, ..build_error("bodyStructure", description) }
}

/// Body parts one created email may have, multipart parts included.
pub const MAX_BODY_PARTS: usize = 1_000;

/// What the body parts of a create object will hold, before any of it is built: every blob and
/// body value as often as a part names it, since each part is written out in full. A few
/// kilobytes of JSON naming one big blob a hundred times would otherwise build a message of
/// gigabytes (security-audit-0.16.0 PROTOCOLS-2). Blobs that are missing count nothing here; the
/// builder names them.
fn check_content_size(
    object: &Map<String, Value>,
    body_values: &Map<String, Value>,
    blobs: &dyn BlobSource,
) -> Result<(), BuildError> {
    let mut work: Vec<&Value> = Vec::new();
    match object.get("bodyStructure").filter(|v| !v.is_null()) {
        Some(structure) => work.push(structure),
        None => {
            for key in ["textBody", "htmlBody"] {
                work.extend(object.get(key).and_then(Value::as_array).and_then(|list| list.first()));
            }
            work.extend(object.get("attachments").and_then(Value::as_array).into_iter().flatten());
        }
    }
    let mut parts = 0usize;
    let mut bytes = 0usize;
    while let Some(part) = work.pop() {
        parts += 1;
        if parts > MAX_BODY_PARTS {
            return Err(too_large(format!("an email may have at most {MAX_BODY_PARTS} body parts")));
        }
        if let Some(children) = part.get("subParts").and_then(Value::as_array) {
            work.extend(children);
            continue;
        }
        let size = if let Some(part_id) = part.get("partId").and_then(Value::as_str) {
            body_values.get(part_id).and_then(|v| v.get("value")).and_then(Value::as_str).map_or(0, str::len)
        } else if let Some(blob_id) = part.get("blobId").and_then(Value::as_str) {
            blobs.blob(blob_id).map_or(0, <[u8]>::len)
        } else {
            0
        };
        bytes = bytes.saturating_add(size);
        if bytes > crate::MAX_UPLOAD_BYTES {
            return Err(too_large(format!("the body parts would hold more than {} bytes", crate::MAX_UPLOAD_BYTES)));
        }
    }
    Ok(())
}

fn address_list(value: &Value, property: &str) -> Result<Vec<BuilderAddress<'static>>, BuildError> {
    let list: Vec<EmailAddress> =
        serde_json::from_value(value.clone()).map_err(|_| build_error(property, "must be a list of {name, email}"))?;
    Ok(list.into_iter().map(|a| BuilderAddress::new_address(a.name.map(Cow::Owned), Cow::Owned(a.email))).collect())
}

fn builder_addresses(value: &Value, property: &str) -> Result<Option<BuilderAddress<'static>>, BuildError> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(BuilderAddress::new_list(address_list(value, property)?)))
}

fn builder_ids(value: &Value, property: &str) -> Result<Option<MessageId<'static>>, BuildError> {
    if value.is_null() {
        return Ok(None);
    }
    let list: Vec<String> =
        serde_json::from_value(value.clone()).map_err(|_| build_error(property, "must be a list of ids"))?;
    Ok(Some(MessageId::new_list(list.into_iter().map(Cow::Owned))))
}

/// The spelling mail-builder and everyone else expect for the common header fields.
fn canonical_header_name(name: &str) -> String {
    const KNOWN: &[&str] = &[
        "From",
        "Sender",
        "Reply-To",
        "To",
        "Cc",
        "Bcc",
        "Subject",
        "Date",
        "Message-ID",
        "In-Reply-To",
        "References",
        "Comments",
        "Keywords",
        "Resent-Date",
        "Resent-From",
        "Resent-Sender",
        "Resent-To",
        "Resent-Cc",
        "Resent-Bcc",
        "Resent-Message-ID",
        "List-Id",
        "List-Help",
        "List-Unsubscribe",
        "List-Subscribe",
        "List-Post",
        "List-Owner",
        "List-Archive",
    ];
    KNOWN.iter().find(|known| known.eq_ignore_ascii_case(name)).map_or_else(|| name.to_owned(), |k| (*k).to_owned())
}

/// The parsed forms a header field may be given in (RFC 8621, section 4.1.2); fields not listed
/// there take any form.
fn form_allowed(name: &str, form: &str) -> bool {
    let is = |list: &[&str]| list.iter().any(|n| n.eq_ignore_ascii_case(name));
    const ADDRESSES: &[&str] = &[
        "From",
        "Sender",
        "Reply-To",
        "To",
        "Cc",
        "Bcc",
        "Resent-From",
        "Resent-Sender",
        "Resent-Reply-To",
        "Resent-To",
        "Resent-Cc",
        "Resent-Bcc",
    ];
    const TEXT: &[&str] = &["Subject", "Comments", "Keywords", "List-Id"];
    const IDS: &[&str] = &["Message-ID", "In-Reply-To", "References", "Resent-Message-ID"];
    const DATES: &[&str] = &["Date", "Resent-Date"];
    const URLS: &[&str] =
        &["List-Help", "List-Unsubscribe", "List-Subscribe", "List-Post", "List-Owner", "List-Archive"];
    let known = [ADDRESSES, TEXT, IDS, DATES, URLS].iter().any(|list| is(list));
    match form {
        "asRaw" => true,
        _ if !known => true,
        "asText" => is(TEXT),
        "asAddresses" | "asGroupedAddresses" => is(ADDRESSES),
        "asMessageIds" => is(IDS),
        "asDate" => is(DATES),
        "asURLs" => is(URLS),
        _ => false,
    }
}

/// A `header:Name[:asForm][:all]` property split into its name, form and whether it is `:all`.
fn header_key(key: &str) -> Option<(String, &str, bool)> {
    let rest = key.strip_prefix("header:")?;
    let mut parts: Vec<&str> = rest.split(':').collect();
    let all = parts.len() > 1 && parts.last() == Some(&"all");
    if all {
        parts.pop();
    }
    let form = if parts.len() > 1 && parts.last().is_some_and(|p| p.starts_with("as")) {
        parts.pop().unwrap_or("asRaw")
    } else {
        "asRaw"
    };
    if parts.len() != 1 || parts[0].is_empty() {
        return None;
    }
    Some((parts[0].to_owned(), form, all))
}

/// One header value in one of the parsed forms, for mail-builder.
fn header_value(key: &str, form: &str, value: &Value) -> Result<HeaderType<'static>, BuildError> {
    let wrong = || build_error(key, format!("not a valid value for {form}"));
    Ok(match form {
        // The raw value starts after the colon, usually with a space mail-builder writes itself.
        "asRaw" => {
            let raw = value.as_str().ok_or_else(wrong)?;
            Raw::new(raw.strip_prefix([' ', '\t']).unwrap_or(raw).to_owned()).into()
        }
        "asText" => Text::new(value.as_str().ok_or_else(wrong)?.to_owned()).into(),
        "asAddresses" => BuilderAddress::new_list(address_list(value, key)?).into(),
        "asGroupedAddresses" => {
            let groups = value.as_array().ok_or_else(wrong)?;
            let mut list = Vec::new();
            for group in groups {
                let addresses = address_list(group.get("addresses").unwrap_or(&Value::Null), key)?;
                match group.get("name").and_then(Value::as_str) {
                    Some(name) => list.push(BuilderAddress::new_group(Some(name.to_owned()), addresses)),
                    None => list.extend(addresses),
                }
            }
            BuilderAddress::new_list(list).into()
        }
        "asMessageIds" => {
            let ids: Vec<String> = serde_json::from_value(value.clone()).map_err(|_| wrong())?;
            MessageId::new_list(ids.into_iter().map(Cow::Owned)).into()
        }
        "asDate" => Date::new(value.as_str().and_then(dates::parse).ok_or_else(wrong)?).into(),
        "asURLs" => {
            let urls: Vec<String> = serde_json::from_value(value.clone()).map_err(|_| wrong())?;
            URL::new_list(urls.into_iter().map(Cow::Owned)).into()
        }
        _ => return Err(build_error(key, format!("unknown header form {form}"))),
    })
}

/// The header fields given as `header:` properties of an Email or a body part, each with its
/// values (several with `:all`).
fn header_properties(object: &Map<String, Value>) -> Result<Vec<(String, Vec<HeaderType<'static>>)>, BuildError> {
    let mut headers = Vec::new();
    for (key, value) in object {
        if !key.starts_with("header:") {
            continue;
        }
        let (name, form, all) = header_key(key).ok_or_else(|| build_error(key, "not a header property"))?;
        if !form_allowed(&name, form) {
            return Err(build_error(key, format!("{name} cannot be given {form}")));
        }
        let values = if all {
            let list = value.as_array().ok_or_else(|| build_error(key, ":all takes a list"))?;
            list.iter().map(|v| header_value(key, form, v)).collect::<Result<Vec<_>, _>>()?
        } else if value.is_null() {
            Vec::new()
        } else {
            vec![header_value(key, form, value)?]
        };
        headers.push((canonical_header_name(&name), values));
    }
    Ok(headers)
}

/// Checks a create object against the rules of RFC 8621, section 4.6, before anything is built.
pub fn validate_create(object: &Map<String, Value>) -> Result<(), BuildError> {
    if object.contains_key("headers") {
        return Err(build_error("headers", "give each header field as a header: property instead"));
    }
    // Every header field in one representation only.
    let mut seen: HashMap<String, String> = HashMap::new();
    let convenience = [
        ("from", "From"),
        ("sender", "Sender"),
        ("replyTo", "Reply-To"),
        ("to", "To"),
        ("cc", "Cc"),
        ("bcc", "Bcc"),
        ("subject", "Subject"),
        ("sentAt", "Date"),
        ("messageId", "Message-ID"),
        ("inReplyTo", "In-Reply-To"),
        ("references", "References"),
    ];
    for (property, field) in convenience {
        if object.contains_key(property) {
            seen.insert(field.to_ascii_lowercase(), property.to_owned());
        }
    }
    for key in object.keys() {
        let Some((name, _, _)) = header_key(key) else { continue };
        if name.to_ascii_lowercase().starts_with("content-") {
            return Err(build_error(key, "Content-* header fields belong to body parts"));
        }
        if seen.insert(name.to_ascii_lowercase(), key.clone()).is_some() {
            return Err(build_error(key, format!("{name} is given twice")));
        }
    }
    let structural: Vec<String> = ["textBody", "htmlBody", "attachments"]
        .iter()
        .filter(|key| object.get(**key).is_some_and(|v| !v.is_null()))
        .map(|key| (*key).to_owned())
        .collect();
    if object.get("bodyStructure").is_some_and(|v| !v.is_null()) && !structural.is_empty() {
        return Err(build_errors(structural, "give either bodyStructure or textBody, htmlBody and attachments"));
    }
    for (key, wanted) in [("textBody", "text/plain"), ("htmlBody", "text/html")] {
        let Some(list) = object.get(key).filter(|v| !v.is_null()) else { continue };
        let list = list.as_array().ok_or_else(|| build_error(key, "must be a list of body parts"))?;
        if list.len() > 1 {
            return Err(build_error(key, "may have one part only"));
        }
        if let Some(kind) = list.first().and_then(|part| part.get("type")).and_then(Value::as_str)
            && !kind.eq_ignore_ascii_case(wanted)
        {
            return Err(build_error(key, format!("the part must be {wanted}")));
        }
    }
    if let Some(values) = object.get("bodyValues").and_then(Value::as_object) {
        let mut flagged = Vec::new();
        for (id, value) in values {
            for flag in ["isEncodingProblem", "isTruncated"] {
                if value.get(flag).and_then(Value::as_bool) == Some(true) {
                    flagged.push(format!("bodyValues/{id}/{flag}"));
                }
            }
        }
        if !flagged.is_empty() {
            return Err(build_errors(flagged, "isEncodingProblem and isTruncated must be false"));
        }
    }
    let mut parts = Vec::new();
    if let Some(structure) = object.get("bodyStructure").filter(|v| !v.is_null()) {
        collect_parts(structure, "bodyStructure", &mut parts);
    }
    for key in ["textBody", "htmlBody", "attachments"] {
        if let Some(list) = object.get(key).and_then(Value::as_array) {
            for (index, part) in list.iter().enumerate() {
                collect_parts(part, &format!("{key}/{index}"), &mut parts);
            }
        }
    }
    for (path, part) in parts {
        validate_part(&path, part)?;
    }
    Ok(())
}

fn collect_parts<'a>(part: &'a Value, path: &str, out: &mut Vec<(String, &'a Value)>) {
    out.push((path.to_owned(), part));
    if let Some(children) = part.get("subParts").and_then(Value::as_array) {
        for (index, child) in children.iter().enumerate() {
            collect_parts(child, &format!("{path}/subParts/{index}"), out);
        }
    }
}

fn validate_part(path: &str, part: &Value) -> Result<(), BuildError> {
    let object = part.as_object().ok_or_else(|| build_error(path, "a body part is an object"))?;
    let at = |property: &str| format!("{path}/{property}");
    if object.contains_key("headers") {
        return Err(build_error(&at("headers"), "give each header field as a header: property instead"));
    }
    let mut seen: HashMap<String, String> = HashMap::new();
    for (property, field) in [
        ("type", "content-type"),
        ("charset", "content-type"),
        ("disposition", "content-disposition"),
        ("name", "content-disposition"),
        ("cid", "content-id"),
        ("language", "content-language"),
        ("location", "content-location"),
    ] {
        if object.get(property).is_some_and(|v| !v.is_null()) {
            seen.insert(field.to_owned(), property.to_owned());
        }
    }
    for key in object.keys() {
        let Some((name, _, _)) = header_key(key) else { continue };
        let lower = name.to_ascii_lowercase();
        if lower == "content-transfer-encoding" {
            return Err(build_error(&at(key), "the server chooses the Content-Transfer-Encoding"));
        }
        if lower.starts_with("content-") {
            return Err(build_error(
                &at(key),
                "give Content-* fields as type, charset, disposition, name, cid, language and location",
            ));
        }
        if seen.insert(lower, key.clone()).is_some() {
            return Err(build_error(&at(key), format!("{name} is given twice")));
        }
    }
    let is_multipart = object.get("subParts").is_some_and(|v| !v.is_null());
    let has = |key: &str| object.get(key).is_some_and(|v| !v.is_null());
    if !is_multipart {
        if has("partId") && has("blobId") {
            return Err(build_errors(vec![at("partId"), at("blobId")], "give a partId or a blobId, not both"));
        }
        if has("partId") {
            for property in ["charset", "size"] {
                if has(property) {
                    return Err(build_error(&at(property), format!("{property} is set by the server for a partId")));
                }
            }
        }
    }
    Ok(())
}

/// Resolves the bytes behind a body part given by `blobId`. The message is built from them in
/// place, without a copy for every part that names a blob.
pub trait BlobSource {
    fn blob(&self, blob_id: &str) -> Option<&[u8]>;
}

fn leaf_part<'x>(
    part: &Value,
    body_values: &Map<String, Value>,
    blobs: &'x dyn BlobSource,
) -> Result<MimePart<'x>, BuildError> {
    let content_type = part.get("type").and_then(Value::as_str);
    let body: BodyPart<'x> = if let Some(part_id) = part.get("partId").and_then(Value::as_str) {
        let value = body_values
            .get(part_id)
            .and_then(|v| v.get("value"))
            .and_then(Value::as_str)
            .ok_or_else(|| build_error("bodyValues", format!("no body value for part {part_id}")))?;
        BodyPart::Text(Cow::Owned(value.to_owned()))
    } else if let Some(blob_id) = part.get("blobId").and_then(Value::as_str) {
        let bytes = blobs.blob(blob_id).ok_or_else(|| build_error("blobId", format!("blob {blob_id} not found")))?;
        if let Some(size) = part.get("size").and_then(Value::as_u64)
            && size != bytes.len() as u64
        {
            return Err(build_error("size", format!("the blob has {} bytes", bytes.len())));
        }
        BodyPart::Binary(Cow::Borrowed(bytes))
    } else {
        return Err(build_error("bodyStructure", "every part needs a partId or a blobId"));
    };
    let content_type = content_type.map(str::to_owned).unwrap_or_else(|| match body {
        BodyPart::Text(_) => "text/plain".into(),
        _ => "application/octet-stream".into(),
    });
    let content_type = content_type.to_lowercase();
    let mut builder_type = BuilderContentType::new(content_type.clone());
    if let Some(charset) = part.get("charset").and_then(Value::as_str) {
        builder_type = builder_type.attribute("charset", charset.to_owned());
    } else if matches!(body, BodyPart::Text(_)) && content_type.starts_with("text/") {
        // Text from bodyValues is written as UTF-8.
        builder_type = builder_type.attribute("charset", "utf-8");
    }
    let mut mime = MimePart::new(builder_type, body);
    match (part.get("disposition").and_then(Value::as_str), part.get("name").and_then(Value::as_str)) {
        (Some("inline"), _) => mime = mime.inline(),
        (Some("attachment"), name) | (None, name @ Some(_)) => {
            mime = mime.attachment(name.unwrap_or("attachment").to_owned())
        }
        _ => {}
    }
    if let Some(cid) = part.get("cid").and_then(Value::as_str) {
        mime = mime.cid(cid.to_owned());
    }
    if let Some(language) = part.get("language").and_then(Value::as_array) {
        let tags: Vec<&str> = language.iter().filter_map(Value::as_str).collect();
        if !tags.is_empty() {
            mime = mime.header("Content-Language", Raw::new(tags.join(", ")));
        }
    }
    if let Some(location) = part.get("location").and_then(Value::as_str) {
        mime = mime.header("Content-Location", Raw::new(location.to_owned()));
    }
    for (name, values) in header_properties(part.as_object().expect("validated as an object"))? {
        for value in values {
            mime = mime.header(name.clone(), value);
        }
    }
    Ok(mime)
}

fn structure_part<'x>(
    part: &Value,
    body_values: &Map<String, Value>,
    blobs: &'x dyn BlobSource,
) -> Result<MimePart<'x>, BuildError> {
    match part.get("subParts").and_then(Value::as_array) {
        Some(children) => {
            let content_type = part.get("type").and_then(Value::as_str).unwrap_or("multipart/mixed").to_lowercase();
            let children = children
                .iter()
                .map(|child| structure_part(child, body_values, blobs))
                .collect::<Result<Vec<_>, _>>()?;
            let mut mime = MimePart::new(BuilderContentType::new(content_type), children);
            for (name, values) in header_properties(part.as_object().expect("validated as an object"))? {
                for value in values {
                    mime = mime.header(name.clone(), value);
                }
            }
            Ok(mime)
        }
        None => leaf_part(part, body_values, blobs),
    }
}

/// Builds an RFC 5322 message from a JMAP Email create object.
pub fn build_message(object: &Map<String, Value>, blobs: &dyn BlobSource) -> Result<Vec<u8>, BuildError> {
    validate_create(object)?;
    let empty = Map::new();
    let body_values = object.get("bodyValues").and_then(Value::as_object).unwrap_or(&empty);
    check_content_size(object, body_values, blobs)?;
    let mut builder = MessageBuilder::new();
    let null = Value::Null;
    let get = |key: &str| object.get(key).unwrap_or(&null);

    if let Some(from) = builder_addresses(get("from"), "from")? {
        builder = builder.from(from);
    }
    if let Some(to) = builder_addresses(get("to"), "to")? {
        builder = builder.to(to);
    }
    if let Some(cc) = builder_addresses(get("cc"), "cc")? {
        builder = builder.cc(cc);
    }
    if let Some(bcc) = builder_addresses(get("bcc"), "bcc")? {
        builder = builder.bcc(bcc);
    }
    if let Some(reply_to) = builder_addresses(get("replyTo"), "replyTo")? {
        builder = builder.reply_to(reply_to);
    }
    if let Some(sender) = builder_addresses(get("sender"), "sender")? {
        builder = builder.sender(sender);
    }
    if let Some(subject) = get("subject").as_str() {
        builder = builder.subject(subject.to_owned());
    }
    let headers = header_properties(object)?;
    // A Date given as header:Date is the one; otherwise sentAt, or now.
    if !headers.iter().any(|(name, _)| name == "Date") {
        let sent_at = match get("sentAt") {
            Value::String(date) => dates::parse(date).ok_or_else(|| build_error("sentAt", "must be a date"))?,
            _ => std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64),
        };
        builder = builder.date(Date::new(sent_at));
    }
    if let Some(ids) = builder_ids(get("messageId"), "messageId")? {
        builder = builder.message_id(ids);
    }
    if let Some(ids) = builder_ids(get("inReplyTo"), "inReplyTo")? {
        builder = builder.in_reply_to(ids);
    }
    if let Some(ids) = builder_ids(get("references"), "references")? {
        builder = builder.references(ids);
    }
    for (name, values) in headers {
        builder = builder.headers(name, values);
    }

    if let Some(structure) = object.get("bodyStructure").filter(|v| !v.is_null()) {
        builder = builder.body(structure_part(structure, body_values, blobs)?);
    } else {
        let list = |key: &str| object.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let text = list("textBody");
        let html = list("htmlBody");
        let attachments = list("attachments");
        let mut alternatives = Vec::new();
        if let Some(part) = text.first() {
            let mut part = part.clone();
            part.as_object_mut().map(|p| p.entry("type").or_insert(json!("text/plain")));
            alternatives.push(leaf_part(&part, body_values, blobs)?);
        }
        if let Some(part) = html.first() {
            let mut part = part.clone();
            part.as_object_mut().map(|p| p.entry("type").or_insert(json!("text/html")));
            alternatives.push(leaf_part(&part, body_values, blobs)?);
        }
        let main = match alternatives.len() {
            0 => MimePart::new(
                BuilderContentType::new("text/plain").attribute("charset", "utf-8"),
                BodyPart::Text(Cow::Borrowed("")),
            ),
            1 => alternatives.pop().expect("one part"),
            _ => MimePart::new(BuilderContentType::new("multipart/alternative"), alternatives),
        };
        if attachments.is_empty() {
            builder = builder.body(main);
        } else {
            let mut parts = vec![main];
            for attachment in &attachments {
                parts.push(leaf_part(attachment, body_values, blobs)?);
            }
            builder = builder.body(MimePart::new(BuilderContentType::new("multipart/mixed"), parts));
        }
    }
    builder.write_to_vec().map_err(|err| build_error("bodyStructure", err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A multipart nested `levels` deep, with one text part at the bottom.
    fn nested_multipart(levels: usize) -> Vec<u8> {
        let mut raw = b"From: nyu@example.org\r\nSubject: deep\r\n".to_vec();
        for level in 0..levels {
            raw.extend_from_slice(
                format!("Content-Type: multipart/mixed; boundary=b{level}\r\n\r\n--b{level}\r\n").as_bytes(),
            );
        }
        raw.extend_from_slice(b"Content-Type: text/plain\r\n\r\nbottom\r\n");
        raw
    }

    fn structure_of(raw: Vec<u8>) -> Value {
        std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let hash = BlobHash::of(&raw);
                let body_properties: Vec<String> = DEFAULT_BODY_PROPERTIES.iter().map(|s| s.to_string()).collect();
                let json = to_json(
                    None,
                    Some(&raw),
                    &hash,
                    &["bodyStructure".to_owned()],
                    &body_properties,
                    Default::default(),
                );
                // Serialising walks the whole value as well.
                serde_json::to_string(&json).unwrap();
                json["bodyStructure"].clone()
            })
            .unwrap()
            .join()
            .unwrap()
    }

    /// `bodyStructure` followed every level down, so a deeply nested message overflowed the stack
    /// and took the server down with it (security-audit-0.16.0 PROTOCOLS-1).
    #[test]
    fn body_structure_of_deep_nesting_stops() {
        let depth = |mut part: &Value| {
            let mut levels = 0;
            while let Some(first) = part["subParts"].get(0) {
                part = first;
                levels += 1;
            }
            (levels, part.clone())
        };
        let (levels, bottom) = depth(&structure_of(nested_multipart(40)));
        assert_eq!(levels, MAX_STRUCTURE_DEPTH);
        assert_eq!(bottom["type"], "multipart/mixed");
        assert_eq!(bottom["subParts"], Value::Null);

        let (levels, bottom) = depth(&structure_of(nested_multipart(3)));
        assert_eq!(levels, 3);
        assert_eq!(bottom["type"], "text/plain");

        // Far deeper than any mail: not read at all.
        assert_eq!(structure_of(nested_multipart(50_000)), Value::Null);
    }

    struct NoBlobs;
    impl BlobSource for NoBlobs {
        fn blob(&self, _: &str) -> Option<&[u8]> {
            Some(b"%PDF")
        }
    }

    struct BigBlob(Vec<u8>);
    impl BlobSource for BigBlob {
        fn blob(&self, _: &str) -> Option<&[u8]> {
            Some(&self.0)
        }
    }

    /// Naming one blob over and over built a copy of it for every mention, so a few kilobytes of
    /// JSON built gigabytes (security-audit-0.16.0 PROTOCOLS-2).
    #[test]
    fn a_blob_named_many_times_is_too_large() {
        let blob = BigBlob(vec![b'x'; 1024 * 1024]);
        let attachment = json!({ "blobId": "b1", "type": "application/octet-stream", "name": "a.bin" });
        let object = json!({ "subject": "Kopien", "attachments": vec![attachment.clone(); 200] });
        let err = build_message(object.as_object().unwrap(), &blob).unwrap_err();
        assert!(err.too_large, "{err:?}");

        // The same through bodyStructure, and with a body value instead of a blob.
        let leaf = json!({ "partId": "t", "type": "text/plain" });
        let object = json!({
            "bodyStructure": { "type": "multipart/mixed", "subParts": vec![leaf; 200] },
            "bodyValues": { "t": { "value": "x".repeat(1024 * 1024) } },
        });
        let err = build_message(object.as_object().unwrap(), &NoBlobs).unwrap_err();
        assert!(err.too_large, "{err:?}");

        // Many small parts are too many all the same.
        let object = json!({ "attachments": vec![json!({ "blobId": "b1" }); MAX_BODY_PARTS + 1] });
        let err = build_message(object.as_object().unwrap(), &NoBlobs).unwrap_err();
        assert!(err.too_large, "{err:?}");

        // Within the limits it is built, the blob written out as often as it is named.
        let object = json!({ "attachments": vec![attachment; 3] });
        let raw = build_message(object.as_object().unwrap(), &blob).unwrap();
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.attachment_count(), 3);
    }

    const MESSAGE: &[u8] =
        b"From: Nyu <nyu@example.org>\r\nTo: mini@example.org\r\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\n\
X-Mood: happy\r\nList-Unsubscribe: <https://example.org/u>, <mailto:u@example.org>\r\n\
Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHallo Mini\r\n\
--b\r\nContent-Type: application/pdf; name=rechnung.pdf\r\nContent-Disposition: attachment; filename=rechnung.pdf\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--b--\r\n";

    #[test]
    fn body_and_header_properties() {
        let hash = BlobHash::of(MESSAGE);
        let properties: Vec<String> = [
            "blobId",
            "subject",
            "from",
            "header:X-Mood:asText",
            "header:List-Unsubscribe:asURLs",
            "header:subject",
            "textBody",
            "attachments",
            "bodyValues",
            "bodyStructure",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let body_properties: Vec<String> = DEFAULT_BODY_PROPERTIES.iter().map(|s| s.to_string()).collect();
        let options = BodyValueOptions { text: true, ..Default::default() };
        let json = to_json(None, Some(MESSAGE), &hash, &properties, &body_properties, options);
        assert_eq!(json["subject"], "Grüße");
        assert_eq!(json["from"][0]["email"], "nyu@example.org");
        assert_eq!(json["header:X-Mood:asText"], "happy");
        assert_eq!(json["header:List-Unsubscribe:asURLs"], json!(["https://example.org/u", "mailto:u@example.org"]));
        assert_eq!(json["header:subject"], " =?utf-8?q?Gr=C3=BC=C3=9Fe?=");
        let attachment = &json["attachments"][0];
        assert_eq!(attachment["name"], "rechnung.pdf");
        assert_eq!(attachment["type"], "application/pdf");
        let part_id: usize = attachment["partId"].as_str().unwrap().parse().unwrap();
        assert_eq!(part_content(MESSAGE, part_id).unwrap().0, b"%PDF");
        let text_id = json["textBody"][0]["partId"].as_str().unwrap();
        assert!(json["bodyValues"][text_id]["value"].as_str().unwrap().starts_with("Hallo Mini"));
        assert_eq!(json["bodyStructure"]["type"], "multipart/mixed");
        assert_eq!(json["bodyStructure"]["subParts"].as_array().unwrap().len(), 2);
    }

    /// All body values of a response share one budget: past it they come truncated, even without
    /// `maxBodyValueBytes`, and `body_value_bytes` counts what they took.
    #[test]
    fn body_values_stop_at_the_budget() {
        let raw =
            b"From: nyu@example.org\r\nSubject: long\r\nContent-Type: text/html\r\n\r\n<p>0123456789abcdef</p>\r\n";
        let hash = BlobHash::of(raw);
        let properties = vec!["bodyValues".to_owned(), "uwuSafeHtml".to_owned(), "uwuHasRemoteContent".to_owned()];
        let value = |options: BodyValueOptions| {
            let json = to_json(None, Some(raw), &hash, &properties, &[], options);
            let (_, value) = json["bodyValues"].as_object().unwrap().iter().next().unwrap();
            (value.clone(), body_value_bytes(&json), json)
        };
        let all = BodyValueOptions { all: true, ..Default::default() };
        let (whole, bytes, json) = value(all);
        assert_eq!(whole["isTruncated"], false);
        assert_eq!(bytes, whole["value"].as_str().unwrap().len());
        assert!(json["uwuSafeHtml"].as_str().unwrap().contains("0123456789abcdef"), "{json}");
        assert_eq!(json["uwuHasRemoteContent"], false);
        let (cut, bytes, _) = value(BodyValueOptions { budget: 5, ..all });
        assert_eq!((cut["value"].as_str().unwrap(), cut["isTruncated"].as_bool()), ("<p>01", Some(true)));
        assert_eq!(bytes, 5);
        let (cut, _, _) = value(BodyValueOptions { budget: 5, max_bytes: 3, ..all });
        assert_eq!(cut["value"], "<p>");
        let (empty, bytes, _) = value(BodyValueOptions { budget: 0, ..all });
        assert_eq!((empty["value"].as_str().unwrap(), empty["isTruncated"].as_bool()), ("", Some(true)));
        assert_eq!(bytes, 0);
    }

    #[test]
    fn builds_messages_from_json() {
        let object = json!({
            "from": [{ "name": "Mini", "email": "mini@example.org" }],
            "to": [{ "email": "nyu@example.org" }],
            "subject": "Entwurf ✉",
            "header:X-Mood": " sleepy",
            "bodyValues": { "t": { "value": "Hallo Nyu" }, "h": { "value": "<p>Hallo Nyu</p>" } },
            "textBody": [{ "partId": "t" }],
            "htmlBody": [{ "partId": "h" }],
            "attachments": [{ "blobId": "b1", "type": "application/pdf", "name": "a.pdf" }]
        });
        let raw = build_message(object.as_object().unwrap(), &NoBlobs).unwrap();
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.subject(), Some("Entwurf ✉"));
        assert_eq!(parsed.body_text(0).as_deref(), Some("Hallo Nyu"));
        assert_eq!(parsed.attachment_count(), 1);
        assert_eq!(parsed.header_raw("X-Mood").map(str::trim), Some("sleepy"));
    }
}
