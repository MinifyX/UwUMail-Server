//! Downloading a whole calendar or address book from another CalDAV or CardDAV server: the
//! entries it lists, then their data in portions with multiget, or one by one where the server
//! has no multiget.

use uwumail_store::DavKind;

use super::{Remote, RemoteCollection, RemoteError};
use crate::xml::{self, CALDAV, CARDDAV, DAV};

/// Entries asked for per multiget.
const BATCH: usize = 50;
/// The most one multiget answer may carry.
const MAX_BATCH_BYTES: usize = 32 * 1024 * 1024;
/// The most one collection may bring altogether.
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// The most all collections of one move may bring together. Each is kept until all are fetched,
/// so a provider listing many collections of 60 MiB each could fill the memory
/// (security-audit-0.16.0 PROTOCOLS-12).
pub const MAX_IMPORT_BYTES: usize = 128 * 1024 * 1024;
/// Entries of one collection; a collection here holds no more.
const MAX_ENTRIES: usize = uwumail_store::IMPORT_MAX_OBJECTS;

/// What a remote collection brought.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    pub texts: Vec<String>,
    /// The names of listed entries the server did not hand out, without those deleted meanwhile.
    pub skipped: Vec<String>,
}

/// The last part of an entry's address, decoded: servers write the same address in several ways.
fn entry_name(path: &str) -> String {
    let last = path.rsplit('/').next().unwrap_or_default();
    crate::percent_decode(last).unwrap_or_else(|| last.to_owned())
}

/// The data of every entry of a remote collection, as the server has it: iCalendar objects or
/// vCards, to be cut and checked like a file. `budget` is what the whole move may still bring
/// (start with [`MAX_IMPORT_BYTES`]); what this collection brings is taken off it, and a
/// collection that would take more fails with [`RemoteError::TooLarge`].
pub async fn fetch_collection(
    remote: &mut Remote<'_>,
    collection: &RemoteCollection,
    budget: &mut usize,
) -> Result<Fetched, RemoteError> {
    let limit = MAX_TOTAL_BYTES.min(*budget);
    let url = collection.url.as_str();
    let listed = remote.propfind(url, 1, "<d:getetag/><d:resourcetype/>").await?.ok_or(RemoteError::NotFound)?;
    let mut hrefs: Vec<String> = listed
        .entries
        .iter()
        .filter(|entry| entry.href.path() != collection.url.path() && entry.prop(DAV, "getetag").is_some())
        .filter(|entry| entry.prop(DAV, "resourcetype").is_none_or(|types| types.children.is_empty()))
        .map(|entry| entry.href.path().to_owned())
        .collect();
    let mut skipped: Vec<String> =
        hrefs.split_off(hrefs.len().min(MAX_ENTRIES)).iter().map(|href| entry_name(href)).collect();
    let (ns, data, report, prefix) = match collection.kind {
        DavKind::Calendar => (CALDAV, "calendar-data", "calendar-multiget", "c"),
        DavKind::Addressbook => (CARDDAV, "address-data", "addressbook-multiget", "card"),
    };
    let mut texts = Vec::with_capacity(hrefs.len());
    let mut total = 0usize;
    let mut multiget = true;
    for batch in hrefs.chunks(BATCH) {
        let mut got = None;
        if multiget {
            let body = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<{prefix}:{report} xmlns:d=\"DAV:\" \
xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:card=\"urn:ietf:params:xml:ns:carddav\">\
<d:prop><d:getetag/><{prefix}:{data}/></d:prop>{}</{prefix}:{report}>",
                batch.iter().map(|href| format!("<d:href>{}</d:href>", xml::escape(href))).collect::<String>()
            );
            match remote.report(url, body, MAX_BATCH_BYTES).await? {
                Some(answer) => {
                    let mut open: Vec<String> = batch.iter().map(|href| entry_name(href)).collect();
                    let mut texts = Vec::with_capacity(batch.len());
                    for entry in &answer.entries {
                        let text = entry.prop(ns, data).map(|data| data.all_text());
                        if text.is_some() || entry.gone {
                            let name = entry_name(entry.href.path());
                            open.retain(|open| *open != name);
                        }
                        texts.extend(text);
                    }
                    skipped.append(&mut open);
                    got = Some(texts);
                }
                None => multiget = false,
            }
        }
        let batch_texts = match got {
            Some(texts) => texts,
            None => {
                let mut one_by_one = Vec::with_capacity(batch.len());
                for href in batch {
                    let Ok(entry) = collection.url.join(href) else {
                        skipped.push(entry_name(href));
                        continue;
                    };
                    let accept = if collection.kind == DavKind::Calendar { "text/calendar" } else { "text/vcard" };
                    let reply = remote.get(entry.as_str(), accept, uwumail_store::DAV_RESOURCE_MAX_BYTES * 2).await?;
                    match reply.answer.status {
                        200 => one_by_one.push(String::from_utf8_lossy(&reply.answer.body).into_owned()),
                        404 | 410 => {}
                        _ => skipped.push(entry_name(href)),
                    }
                }
                one_by_one
            }
        };
        for text in batch_texts {
            total += text.len();
            if total > limit {
                return Err(RemoteError::TooLarge);
            }
            texts.push(text);
        }
    }
    *budget -= total;
    Ok(Fetched { texts, skipped })
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::{Method, StatusCode, Uri};
    use axum::response::IntoResponse;

    use super::super::testing::RouterTransport;
    use super::*;

    const CARD: &str = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:a\r\nFN:Nyu\r\nEND:VCARD\r\n";

    /// A server with four cards: one it hands out, one deleted meanwhile, one it fails on, and one
    /// its multiget says nothing about.
    fn server(multiget: bool) -> RouterTransport {
        let answer = move |method: Method, uri: Uri| async move {
            let ok = "<d:status>HTTP/1.1 200 OK</d:status>";
            let status = StatusCode::MULTI_STATUS;
            let open = r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">"#;
            match (method.as_str(), uri.path()) {
                ("PROPFIND", _) => {
                    let entries: String = ["a%40b.vcf", "gone.vcf", "broken.vcf", "silent.vcf"]
                        .map(|name| {
                            format!(
                                "<d:response><d:href>/book/{name}</d:href><d:propstat><d:prop><d:getetag>1</d:getetag>\
</d:prop>{ok}</d:propstat></d:response>"
                            )
                        })
                        .concat();
                    (status, format!("{open}{entries}</d:multistatus>")).into_response()
                }
                ("REPORT", _) if multiget => (
                    status,
                    format!(
                        "{open}<d:response><d:href>/book/a@b.vcf</d:href><d:propstat><d:prop><card:address-data>{CARD}\
</card:address-data></d:prop>{ok}</d:propstat></d:response>\
<d:response><d:href>/book/gone.vcf</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>\
<d:response><d:href>/book/broken.vcf</d:href><d:status>HTTP/1.1 500 Internal Server Error</d:status></d:response>\
</d:multistatus>"
                    ),
                )
                    .into_response(),
                ("GET", "/book/a%40b.vcf") => CARD.into_response(),
                ("GET", "/book/gone.vcf") => StatusCode::NOT_FOUND.into_response(),
                ("GET", _) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                _ => StatusCode::NOT_IMPLEMENTED.into_response(),
            }
        };
        RouterTransport::new(Router::new().fallback(answer))
    }

    #[tokio::test]
    async fn entries_the_server_does_not_hand_out_are_named() {
        let book = RemoteCollection {
            url: "https://dav.example.org/book/".parse().unwrap(),
            kind: DavKind::Addressbook,
            name: "Kontakte".into(),
            description: String::new(),
            color: None,
            components: Vec::new(),
            builtin: None,
        };
        for multiget in [true, false] {
            let transport = server(multiget);
            let mut remote = Remote::with_login(&transport, "leni@example.org", "katzenpfote-123");
            let mut budget = MAX_IMPORT_BYTES;
            let fetched = fetch_collection(&mut remote, &book, &mut budget).await.unwrap();
            assert_eq!(fetched.texts.len(), 1, "multiget {multiget}");
            assert_eq!(fetched.skipped, ["broken.vcf", "silent.vcf"], "multiget {multiget}");
        }
    }
}
