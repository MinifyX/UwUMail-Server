//! PRM's AI moments and photo libraries (docs/jmap-prm-channels.md): capture, a conversation
//! that went quiet, and the three photo adapters against fake libraries on 127.0.0.1.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use uwumail_assist::PhotoSource;
use uwumail_smtp::egress::{Egress, Reach};
use uwumail_store::{ContactCardWrite, DavKind, NewDavCollection, SettingsChange, Store};

use super::common::{Reply, chat, rig};

async fn settings(store: &Store, account: i64, values: Value) {
    let writes = values.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
    store.update_user_settings(account, SettingsChange::Patch(writes), None).await.unwrap();
}

pub(super) async fn card(store: &Store, account: i64, name: &str) -> i64 {
    let book = NewDavCollection { slug: "contacts".into(), display_name: "Kontakte".into(), ..Default::default() };
    let book = store.dav_collections(account, DavKind::Addressbook, book).await.unwrap()[0].clone();
    let uid = name.to_lowercase().replace(' ', "-");
    let write = ContactCardWrite {
        id: None,
        address_book_id: book.id,
        content: format!("BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nEND:VCARD\r\n"),
        uid,
        if_etag: None,
    };
    store.put_contact_card(account, write).await.unwrap().0
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_and_a_quiet_chat_become_proposals() {
    let rig = rig().await;
    rig.server_provider("openaiCompatible", json!({})).await;
    let mia = rig.mia.id;
    let nyu = card(&rig.store, mia, "Nyu Example").await;
    let unavailable = rig.assist.prm_capture(&rig.mia, "Kaffee mit Nyu", &[nyu]).await;
    assert!(unavailable.is_err(), "PRM is off");
    settings(&rig.store, mia, json!({ "prm.enabled": true, "prm.ai.notes": "local", "prm.ai.chats": "local" })).await;

    let items = json!({ "items": [
        { "kind": "lifeEvent", "title": "Zieht nach Hamburg", "text": "", "date": "", "reason": "Notiz",
          "contactIds": [format!("k{nyu}"), "k999"] },
        { "kind": "activity", "title": "Kaffee", "text": "", "date": "2026-12-15", "reason": "Notiz",
          "contactIds": [format!("k{nyu}")] },
    ] });
    rig.fake.push(Reply::Json(200, chat(&items.to_string()), vec![]));
    let (proposals, _) =
        rig.assist.prm_capture(&rig.mia, "Kaffee mit Nyu, sie zieht nach Hamburg", &[nyu]).await.unwrap();
    assert_eq!(proposals.len(), 2, "{proposals:?}");
    assert_eq!(proposals[0]["entry"]["contactIds"], json!([format!("k{nyu}")]), "unknown cards are dropped");
    assert_eq!(proposals[1]["entry"]["date"], "2026-12-15");
    assert!(rig.fake.seen()[0].body.to_string().contains("zieht nach Hamburg"));

    // Nobody picked: the card the text names is given to the model, so its proposals keep it.
    rig.fake.push(Reply::Json(200, chat(&items.to_string()), vec![]));
    let (proposals, _) = rig.assist.prm_capture(&rig.mia, "Kaffee mit nyu", &[]).await.unwrap();
    assert_eq!(proposals[0]["entry"]["contactIds"], json!([format!("k{nyu}")]), "{proposals:?}");

    // Ten messages of an old chat: quiet at once, read once, never again without new text.
    let channel =
        rig.store.prm_create_channel(mia, json!({ "name": "Chat" }).as_object().cloned().unwrap()).await.unwrap();
    let channel_id = uwumail_store::prm2::parse_prefixed("pc", channel["id"].as_str().unwrap()).unwrap();
    let export: String = (0..10)
        .map(|n| format!("[01.12.26, 10:{n:02}:00] Nyu Example: Nachricht {n}, ich wünsche mir ein Brettspiel\n"))
        .collect();
    let lines = uwumail_store::prm2::parse_lines_v1(&export).unwrap();
    let messages = uwumail_store::prm2::import_messages(&lines, "Mia", chrono_tz::Tz::UTC).unwrap();
    rig.store.prm_import(mia, channel_id, messages).await.unwrap();
    let handles = rig.store.prm_query_handles(mia, Default::default()).await.unwrap();
    let assign = json!({ "contactId": format!("k{nyu}") }).as_object().cloned().unwrap();
    rig.store.prm_update_handle(mia, handles[0], assign).await.unwrap();

    let found =
        json!({ "items": [{ "kind": "gift", "title": "Brettspiel", "text": "", "date": "", "reason": "Chat" }] });
    rig.fake.push(Reply::Json(200, chat(&found.to_string()), vec![]));
    rig.assist.prm_moments().await.unwrap();
    let asked = rig.fake.seen().len();
    assert_eq!(asked, 3);
    assert!(rig.fake.seen()[2].body.to_string().contains("Nachricht 9"));
    let open = rig.store.prm_query_suggestions(mia, Default::default()).await.unwrap();
    let got = rig.store.prm_suggestions(mia, Some(open)).await.unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0]["kind"].as_str(), got[0]["source"].as_str()), (Some("gift"), Some("ai")));
    assert_eq!(got[0]["payload"]["entry"]["kind"], "gift");
    rig.assist.prm_moments().await.unwrap();
    assert_eq!(rig.fake.seen().len(), asked, "nothing new, nothing asked");
}

/// What the fake libraries saw: path and the key or password that came along.
type Seen = Arc<Mutex<Vec<String>>>;

fn form(body: &str) -> std::collections::HashMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes()).into_owned().collect()
}

async fn immich_people(State(seen): State<Seen>, headers: HeaderMap) -> Response {
    seen.lock().unwrap().push("people".into());
    if headers.get("x-api-key").and_then(|v| v.to_str().ok()) != Some("immich-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(
        json!({ "people": [{ "id": "p1", "name": "Nyu Example" }, { "id": "p2", "name": "" }], "hasNextPage": false }),
    )
    .into_response()
}

async fn immich_search(State(seen): State<Seen>, body: axum::Json<Value>) -> Response {
    seen.lock().unwrap().push(format!("search {}", body.0["takenAfter"]));
    let items =
        json!([{ "localDateTime": "2026-12-01T10:00:00.000Z" }, { "localDateTime": "2026-12-03T18:00:00.000Z" }]);
    axum::Json(json!({ "assets": { "items": items, "nextPage": null } })).into_response()
}

async fn subjects(headers: HeaderMap) -> Response {
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer prism-key") {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(json!([{ "UID": "s1", "Name": "Leni Example" }])).into_response()
}

async fn photos(Query(query): Query<std::collections::HashMap<String, String>>) -> Response {
    assert_eq!(query.get("q").map(String::as_str), Some("subject:s1"));
    axum::Json(json!([{ "TakenAtLocal": "2026-11-20T10:00:00Z" }, { "TakenAtLocal": "2026-11-20T11:00:00Z" }]))
        .into_response()
}

async fn synology(body: String) -> Response {
    let form = form(&body);
    let answer = match form.get("api").map(String::as_str) {
        Some("SYNO.API.Auth") if form.get("passwd").map(String::as_str) == Some("syno-pass") => {
            json!({ "success": true, "data": { "sid": "S1" } })
        }
        Some("SYNO.API.Auth") => json!({ "success": false, "error": { "code": 400 } }),
        Some(_) if form.get("_sid").map(String::as_str) != Some("S1") => json!({ "success": false }),
        Some("SYNO.Foto.Browse.Person") => json!({ "success": true, "data": { "list": [{ "id": 7, "name": "Nyu" }] } }),
        Some("SYNO.Foto.Browse.Item") => {
            // 2026-12-10 and 2026-10-01, newest first.
            json!({ "success": true, "data": { "list": [{ "time": 1_796_896_800 }, { "time": 1_790_848_800 }] } })
        }
        _ => json!({ "success": false }),
    };
    axum::Json(answer).into_response()
}

async fn libraries() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let app = Router::new()
        .route("/api/people", get(immich_people))
        .route("/api/search/metadata", post(immich_search))
        .route("/api/v1/subjects", get(subjects))
        .route("/api/v1/photos", get(photos))
        .route("/webapi/entry.cgi", post(synology))
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://127.0.0.1:{}", addr.port()), seen)
}

fn day(text: &str) -> chrono::NaiveDate {
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn photo_libraries_give_days_with_people() {
    let (base, seen) = libraries().await;
    let http = || Egress::direct().assist_client(Reach::Any);

    let prism = PhotoSource::new("photoprism", &base, None, "prism-key", http());
    let people = prism.people().await.unwrap();
    assert_eq!((people[0].id.as_str(), people[0].name.as_str()), ("s1", "Leni Example"));
    assert_eq!(prism.days_with("s1", None).await.unwrap(), [day("2026-11-20")]);
    assert!(PhotoSource::new("photoprism", &base, None, "wrong", http()).test().await.is_err());

    let syno = PhotoSource::new("synology", &base, Some("mia"), "syno-pass", http());
    assert_eq!(syno.people().await.unwrap()[0].id, "7");
    assert_eq!(syno.days_with("7", None).await.unwrap(), [day("2026-10-01"), day("2026-12-10")]);
    assert_eq!(syno.days_with("7", Some(day("2026-12-01"))).await.unwrap(), [day("2026-12-10")], "older pages stop");
    assert!(PhotoSource::new("synology", &base, Some("mia"), "nope", http()).people().await.is_err());

    // The whole way through the store: test, map, sync, last contact.
    let rig = rig().await;
    let mia = rig.mia.id;
    let nyu = card(&rig.store, mia, "Nyu Example").await;
    settings(&rig.store, mia, json!({ "prm.enabled": true, "prm.photos": true })).await;
    let source = json!({ "kind": "immich", "baseUrl": format!("{base}/"), "secret": "immich-key" });
    let source = rig.store.prm_create_photo_source(mia, source.as_object().cloned().unwrap()).await.unwrap();
    assert!(source["secret"].is_null() && source["baseUrl"] == base.as_str(), "{source}");
    let source_id = uwumail_store::prm2::parse_prefixed("pp", source["id"].as_str().unwrap()).unwrap();
    assert_eq!(rig.assist.prm_photo_test(mia, source_id).await.unwrap().people, 2);
    let people = rig.store.prm_photo_people(mia, None).await.unwrap();
    let named = people.iter().find(|p| p["name"] == "Nyu Example").unwrap();
    assert_eq!(named["suggestedContactIds"], json!([format!("k{nyu}")]), "{people:?}");
    let person = uwumail_store::prm2::parse_prefixed("pf", named["id"].as_str().unwrap()).unwrap();
    let assign = json!({ "contactId": format!("k{nyu}") }).as_object().cloned().unwrap();
    rig.store.prm_update_photo_person(mia, person, assign).await.unwrap();

    rig.assist.prm_photo_sync().await.unwrap();
    let last = &rig.store.prm_cards(mia, vec![nyu]).await.unwrap()[&nyu]["uwuLastContact"];
    assert_eq!(last["date"], "2026-12-03", "{last}");
    assert_eq!(last["source"], "channel");
    assert!(seen.lock().unwrap().iter().any(|s| s == "search null"), "a new mapping reads all days");
    let synced = rig.store.prm_photo_sources(mia, None).await.unwrap();
    assert_eq!(synced[0]["status"], "ok", "{synced:?}");

    // Gone with its source: the signals, and the last contact they gave.
    rig.store.prm_destroy_photo_source(mia, source_id).await.unwrap();
    assert!(rig.store.prm_photo_people(mia, None).await.unwrap().is_empty());
    assert!(rig.store.prm_cards(mia, vec![nyu]).await.unwrap()[&nyu]["uwuLastContact"].is_null());
}
