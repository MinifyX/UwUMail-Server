//! Space over JMAP and CalDAV on one store (docs/jmap-space.md): capture, notes, the journal,
//! tasks as VTODOs in the "Space" list, and sealed text at rest.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_dav::{Dav, DavSettings};
use uwumail_jmap::{ClientInfo, Jmap};
use uwumail_store::{NewAccount, Protocols, Role, Store};

const PASSWORD: &str = "katzenpfote-123";
const MINI: &str = "mini@example.org";
const SPACE: &str = "urn:uwumail:jmap:space";
const USING: [&str; 3] = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:calendars", SPACE];

struct Server {
    router: Router,
    jmap: Jmap,
    store: Store,
    dir: tempfile::TempDir,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    for (user, protocols) in
        [("mini", None), ("nyu", None), ("solo", Some(Protocols { caldav: false, ..Default::default() }))]
    {
        store
            .create_account(NewAccount {
                address: format!("{user}@example.org"),
                display_name: user.to_uppercase(),
                password: Some(PASSWORD.into()),
                role: Role::User,
                quota_bytes: 0,
                protocols,
            })
            .await
            .unwrap();
    }
    let smtp = super::common::smtp(&store);
    let dav =
        Dav::new(store.clone(), DavSettings { calendar_name: "Kalender".into(), addressbook_name: "Kontakte".into() });
    let jmap = Jmap::new(smtp);
    Server { router: jmap.router().merge(dav.router()), jmap, store, dir }
}

impl Server {
    async fn send(&self, login: &str, method: &str, uri: &str, body: String) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Basic {}", BASE64.encode(format!("{login}:{PASSWORD}"))))
            .header(header::HOST, "mail.example.org")
            .header(header::CONTENT_TYPE, if uri.ends_with(".ics") { "text/calendar" } else { "application/json" })
            .body(Body::from(body))
            .unwrap();
        request.extensions_mut().insert(ClientInfo { https: true, ..ClientInfo::default() });
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn call_as(&self, login: &str, method: &str, mut arguments: Value) -> Value {
        let id = self.store.account(login).await.unwrap().unwrap().id;
        arguments["accountId"] = json!(format!("a{id}"));
        let body = json!({ "using": USING, "methodCalls": [[method, arguments, "0"]] }).to_string();
        let (status, body) = self.send(login, "POST", "/jmap/api", body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["methodResponses"][0][1].clone()
    }

    async fn call(&self, method: &str, arguments: Value) -> Value {
        self.call_as(MINI, method, arguments).await
    }

    async fn create(&self, kind: &str, object: Value) -> Value {
        let set = self.call(&format!("{kind}/set"), json!({ "create": { "x": object } })).await;
        set["created"]["x"].clone()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn capture_keeps_raw_text_sealed_in_the_inbox() {
    let server = server().await;
    let session: Value =
        serde_json::from_str(&server.send(MINI, "GET", "/jmap/session", String::new()).await.1).unwrap();
    assert!(session["capabilities"].get(SPACE).is_some(), "{session}");
    let off = server.call_as("solo@example.org", "SpaceNote/get", json!({})).await;
    assert_eq!(off["type"], "accountNotSupportedByMethod", "{off}");

    // Reads before anything was sealed must not try to make the key on a read-only connection.
    let all = server.call("SpaceNote/get", json!({})).await;
    assert_eq!(all["list"], json!([]), "{all}");
    let found = server.call("Journal/query", json!({ "filter": { "text": "x" } })).await;
    assert_eq!(found["ids"], json!([]), "{found}");
    let before = server.call("SpaceNote/get", json!({ "ids": [] })).await["state"].clone();
    let captured = server.call("Space/capture", json!({ "text": "Geheimnis Zahnarzt anrufen" })).await;
    let id = captured["id"].as_str().unwrap_or_else(|| panic!("{captured}")).to_owned();
    let empty = server.call("Space/capture", json!({ "text": "  " })).await;
    assert_eq!(empty["type"], "invalidArguments", "{empty}");

    let got = server.call("SpaceNote/get", json!({ "ids": [&id] })).await;
    assert_eq!(got["list"][0]["state"], "inbox");
    assert_eq!(got["list"][0]["text"], "Geheimnis Zahnarzt anrufen");
    let changes = server.call("SpaceNote/changes", json!({ "sinceState": before })).await;
    assert_eq!(changes["created"], json!([id]), "{changes}");

    // Nothing of the text is readable in the database files, WAL included.
    drop(server.store.clone());
    for entry in std::fs::read_dir(server.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            let bytes = std::fs::read(&path).unwrap();
            assert!(!bytes.windows(9).any(|w| w == b"Geheimnis"), "plain text in {}", path.display());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn notes_are_written_queried_and_destroyed() {
    let server = server().await;
    let a = server.create("SpaceNote", json!({ "text": "Einkaufen", "tags": ["Haus", "Haus", " Liste "] })).await;
    assert_eq!(a["state"], "note");
    assert_eq!(a["tags"], json!(["Haus", "Liste"]));
    let b = server.create("SpaceNote", json!({ "text": "Idee Blog", "pinned": true })).await;
    let (a, b) = (a["id"].as_str().unwrap().to_owned(), b["id"].as_str().unwrap().to_owned());

    let bad =
        server.call("SpaceNote/set", json!({ "create": { "x": { "state": "trash" }, "y": { "id": "sn9" } } })).await;
    assert_eq!(bad["notCreated"]["x"]["type"], "invalidProperties", "{bad}");
    assert_eq!(bad["notCreated"]["y"]["type"], "invalidProperties", "{bad}");
    let long = "x".repeat(100_001);
    let bad = server.call("SpaceNote/set", json!({ "create": { "x": { "text": long } } })).await;
    assert_eq!(bad["notCreated"]["x"]["properties"], json!(["text"]), "{bad}");

    let query = |filter: Value| {
        let server = &server;
        async move { server.call("SpaceNote/query", json!({ "filter": filter })).await["ids"].clone() }
    };
    assert_eq!(query(json!({ "tag": "Haus" })).await, json!([&a]));
    assert_eq!(query(json!({ "pinned": true })).await, json!([&b]));
    assert_eq!(query(json!({ "text": "BLOG" })).await, json!([&b]));
    assert_eq!(query(Value::Null).await, json!([&b, &a]), "newest first");
    let wrong = server.call("SpaceNote/query", json!({ "filter": { "mood": 3 } })).await;
    assert_eq!(wrong["type"], "unsupportedFilter", "{wrong}");

    let set =
        server.call("SpaceNote/set", json!({ "update": { &a: { "state": "inbox", "text": "Einkaufen!" } } })).await;
    assert_eq!(set["updated"][&a]["text"], "Einkaufen!", "{set}");
    let set = server.call("SpaceNote/set", json!({ "destroy": [&a, "sn999"] })).await;
    assert_eq!(set["destroyed"], json!([&a]));
    assert_eq!(set["notDestroyed"]["sn999"]["type"], "notFound");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_journal_has_one_entry_a_day() {
    let server = server().await;
    let first = server.create("Journal", json!({ "date": "2026-12-20", "text": "Schöner Tag", "private": true })).await;
    let id = first["id"].as_str().unwrap_or_else(|| panic!("{first}")).to_owned();
    assert_eq!(first["private"], true);
    let again = server.call("Journal/set", json!({ "create": { "x": { "date": "2026-12-20" } } })).await;
    assert_eq!(again["notCreated"]["x"]["type"], "alreadyExists", "{again}");
    assert_eq!(again["notCreated"]["x"]["existingId"], json!(&id));
    let nodate = server.call("Journal/set", json!({ "create": { "x": { "text": "?" } } })).await;
    assert_eq!(nodate["notCreated"]["x"]["properties"], json!(["date"]), "{nodate}");
    let other = server.create("Journal", json!({ "date": "2026-12-18", "text": "Regen" })).await;
    let other = other["id"].as_str().unwrap().to_owned();
    let moved = server.call("Journal/set", json!({ "update": { &other: { "date": "2026-12-20" } } })).await;
    assert_eq!(moved["notUpdated"][&other]["type"], "alreadyExists", "{moved}");

    let ids = server.call("Journal/query", json!({ "filter": { "after": "2026-12-19" } })).await["ids"].clone();
    assert_eq!(ids, json!([&id]));
    let all = server.call("Journal/query", json!({})).await["ids"].clone();
    assert_eq!(all, json!([&id, &other]), "newest day first");
}

#[tokio::test(flavor = "multi_thread")]
async fn tasks_are_vtodos_in_the_space_list() {
    let server = server().await;
    let before = server.call("SpaceTask/get", json!({ "ids": [] })).await["state"].clone();
    let set = server
        .call(
            "SpaceTask/set",
            json!({ "create": {
                "a": { "title": "Umzug", "bucket": "soon", "order": 1 },
                "b": { "title": "Kartons; kaufen", "parentId": "#a", "due": "2099-01-02", "notes": "zwei\nGrößen" },
                "x": { "title": "Falsch", "bucket": "planned" }
            } }),
        )
        .await;
    let parent = set["created"]["a"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    let child = &set["created"]["b"];
    assert_eq!(child["bucket"], "planned", "{set}");
    assert_eq!(child["parentId"], json!(&parent));
    assert_eq!(set["notCreated"]["x"]["properties"], json!(["bucket"]), "{set}");
    let child = child["id"].as_str().unwrap().to_owned();

    // Over CalDAV it is a plain VTODO in the list "Space".
    let path = format!("/dav/calendars/{MINI}/space/");
    let (status, listing) = server.send(MINI, "PROPFIND", &path, String::new()).await;
    assert!(status.is_success(), "{status} {listing}");
    let mini = server.store.account(MINI).await.unwrap().unwrap().id;
    let todo = server.store.calendar_events(mini, None).await.unwrap();
    assert!(todo.is_empty(), "tasks are no CalendarEvents");
    let mut found = String::new();
    for href in listing.split(['<', '>']).filter(|part| part.starts_with(&path) && part.ends_with(".ics")) {
        let (_, body) = server.send(MINI, "GET", href, String::new()).await;
        if body.contains("Kartons") {
            found = body;
        }
    }
    assert!(found.contains(r"SUMMARY:Kartons\; kaufen"), "{found}");
    assert!(found.contains("DUE;VALUE=DATE:20990102"), "{found}");
    assert!(found.contains("RELATED-TO;RELTYPE=PARENT:"), "{found}");

    // Done over JMAP is COMPLETED over CalDAV.
    let done = server.call("SpaceTask/set", json!({ "update": { &child: { "done": true } } })).await;
    assert_eq!(done["updated"][&child]["done"], true, "{done}");

    // A VTODO from Apple Reminders shows up as a task, in the inbox.
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//Reminders//EN\r\nBEGIN:VTODO\r\nUID:apple-1\r\n\
               DTSTAMP:20261220T100000Z\r\nSUMMARY:Blumen gießen\r\nX-APPLE-SORT-ORDER:5\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let (status, body) = server.send(MINI, "PUT", &format!("{path}apple-1.ics"), ics.into()).await;
    assert!(status.is_success(), "{status} {body}");
    let changes = server.call("SpaceTask/changes", json!({ "sinceState": before })).await;
    assert_eq!(changes["created"].as_array().unwrap().len(), 3, "{changes}");
    let inbox = server.call("SpaceTask/query", json!({ "filter": { "bucket": "inbox" } })).await["ids"].clone();
    assert_eq!(inbox.as_array().unwrap().len(), 1, "{inbox}");
    let apple = server.call("SpaceTask/get", json!({ "ids": inbox })).await["list"][0].clone();
    assert_eq!(apple["title"], "Blumen gießen");
    assert_eq!(apple["order"], 5);

    // A new due date drops Apple's DTSTART; a repeating task is not ticked off as a whole.
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//Reminders//EN\r\nBEGIN:VTODO\r\nUID:apple-2\r\n\
               DTSTAMP:20261220T100000Z\r\nSUMMARY:Gießen\r\nDTSTART;TZID=Europe/Berlin:20990105T090000\r\n\
               DUE;TZID=Europe/Berlin:20990105T100000\r\nRRULE:FREQ=WEEKLY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let (status, body) = server.send(MINI, "PUT", &format!("{path}apple-2.ics"), ics.into()).await;
    assert!(status.is_success(), "{status} {body}");
    let planned = server.call("SpaceTask/query", json!({ "filter": { "text": "Gießen" } })).await["ids"].clone();
    let weekly =
        planned.as_array().unwrap().iter().find(|id| id != &&apple["id"]).unwrap().as_str().unwrap().to_owned();
    let moved = server.call("SpaceTask/set", json!({ "update": { &weekly: { "due": "2099-01-02" } } })).await;
    assert_eq!(moved["updated"][&weekly]["due"], "2099-01-02", "{moved}");
    let (_, body) = server.send(MINI, "GET", &format!("{path}apple-2.ics"), String::new()).await;
    assert!(!body.contains("DTSTART") && body.contains("DUE;VALUE=DATE:20990102"), "{body}");
    let done = server.call("SpaceTask/set", json!({ "update": { &weekly: { "done": true } } })).await;
    assert_eq!(done["notUpdated"][&weekly]["properties"], json!(["done"]), "{done}");

    // Deleting over CalDAV is a destroyed SpaceTask.
    let state = server.call("SpaceTask/get", json!({ "ids": [] })).await["state"].clone();
    let (status, _) = server.send(MINI, "DELETE", &format!("{path}apple-1.ics"), String::new()).await;
    assert!(status.is_success());
    let changes = server.call("SpaceTask/changes", json!({ "sinceState": state })).await;
    assert_eq!(changes["destroyed"], json!([apple["id"]]), "{changes}");
}

#[tokio::test(flavor = "multi_thread")]
async fn task_reminders_ring_at_their_local_time() {
    let server = server().await;
    // In December the year review offer would ride along on the ticks.
    server.settings(json!({ "space.review.december": false })).await;
    let calendars = server.call("Calendar/get", json!({})).await;
    let default = calendars["list"][0]["id"].as_str().unwrap_or_else(|| panic!("{calendars}")).to_owned();
    let zone = server.call("Calendar/set", json!({ "update": { &default: { "timeZone": "Europe/Berlin" } } })).await;
    assert!(zone["updated"].get(&default).is_some(), "{zone}");

    // Spring forward: 02:30 does not exist that night and rings at 03:30 CEST; a due time without
    // an alarm rings at the due time; a done task never rings.
    let set = server
        .call(
            "SpaceTask/set",
            json!({ "create": {
                "a": { "title": "Müll", "due": "2027-03-28T09:00:00", "alert": "2027-03-28T02:30:00" },
                "b": { "title": "Bäcker", "due": "2027-03-28T09:00:00" },
                "c": { "title": "Erledigt", "alert": "2027-03-28T08:00:00", "done": true },
            } }),
        )
        .await;
    let a = set["created"]["a"].clone();
    assert_eq!(a["alert"], "2027-03-28T03:30:00", "{set}");
    let (a, b) = (a["id"].as_str().unwrap().to_owned(), set["created"]["b"]["id"].as_str().unwrap().to_owned());
    // Fall back, written by Apple Reminders: 15 minutes before the due time (CET again).
    let ics = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//Reminders//EN\r\nBEGIN:VTODO\r\nUID:apple-3\r\n\
               DTSTAMP:20261220T100000Z\r\nSUMMARY:Uhr stellen\r\nDUE;TZID=Europe/Berlin:20271031T090000\r\n\
               BEGIN:VALARM\r\nX-WR-ALARMUID:alarm-1\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\n\
               TRIGGER;RELATED=END:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let (status, body) =
        server.send(MINI, "PUT", &format!("/dav/calendars/{MINI}/space/apple-3.ics"), ics.into()).await;
    assert!(status.is_success(), "{status} {body}");

    let time = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap().timestamp();
    let mut alerts = server.store.subscribe_calendar_alerts();
    server.jmap.calendar_alerts_tick(time("2027-03-01T00:00:00Z")).await;
    assert!(alerts.try_recv().is_err(), "nothing yet");
    server.jmap.calendar_alerts_tick(time("2027-03-28T01:29:50Z")).await;
    assert!(alerts.try_recv().is_err(), "not before 03:30 CEST");
    server.jmap.calendar_alerts_tick(time("2027-03-28T01:30:05Z")).await;
    let fired = uwumail_jmap::calendar_alerts::alert_json(&alerts.try_recv().unwrap());
    assert_eq!((fired["@type"].as_str(), fired["spaceTaskId"].as_str()), (Some("SpaceReminder"), Some(a.as_str())));
    assert_eq!(fired["title"], "Müll");
    assert!(alerts.try_recv().is_err());
    server.jmap.calendar_alerts_tick(time("2027-03-28T07:00:05Z")).await;
    let fired = uwumail_jmap::calendar_alerts::alert_json(&alerts.try_recv().unwrap());
    assert_eq!((fired["spaceTaskId"].as_str(), fired["alertId"].as_str()), (Some(b.as_str()), Some("due")));
    server.jmap.calendar_alerts_tick(time("2027-10-31T07:44:50Z")).await;
    assert!(alerts.try_recv().is_err(), "09:00 CET minus 15 minutes is 07:45 UTC");
    server.jmap.calendar_alerts_tick(time("2027-10-31T07:45:05Z")).await;
    let fired = uwumail_jmap::calendar_alerts::alert_json(&alerts.try_recv().unwrap());
    assert_eq!((fired["title"].as_str(), fired["alertId"].as_str()), (Some("Uhr stellen"), Some("alarm-1")));
    server.jmap.calendar_alerts_tick(time("2027-12-01T00:00:00Z")).await;
    assert!(alerts.try_recv().is_err(), "each rings once, the done task never");

    // Snoozing is a new alert; done stops it.
    let snooze = server.call("SpaceTask/set", json!({ "update": { &a: { "alert": "2027-12-02T09:00:00" } } })).await;
    assert_eq!(snooze["updated"][&a]["alert"], "2027-12-02T09:00:00", "{snooze}");
    server.call("SpaceTask/set", json!({ "update": { &a: { "done": true } } })).await;
    server.jmap.calendar_alerts_tick(time("2027-12-02T08:00:05Z")).await;
    assert!(alerts.try_recv().is_err(), "a done task does not ring");
}

#[tokio::test(flavor = "multi_thread")]
async fn sorting_needs_an_assistant_and_undo_a_processed_note() {
    let server = server().await;
    let note = server.call("Space/capture", json!({ "text": "Milch kaufen" })).await["id"].clone();
    let process = server.call("SpaceNote/process", json!({ "ids": [&note] })).await;
    assert_eq!(process["type"], "assistUnavailable", "{process}");
    let undo = server.call("SpaceNote/undo", json!({ "id": &note })).await;
    assert_eq!(undo["type"], "invalidArguments", "{undo}");
    let forged =
        server.call("SpaceNote/set", json!({ "update": { note.as_str().unwrap(): { "state": "processed" } } })).await;
    assert_eq!(forged["notUpdated"][note.as_str().unwrap()]["type"], "invalidProperties", "{forged}");
}

impl Server {
    async fn settings(&self, writes: Value) {
        let id = self.store.account(MINI).await.unwrap().unwrap().id;
        let writes = writes.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Some(v.clone()))).collect();
        self.store.update_user_settings(id, uwumail_store::SettingsChange::Patch(writes), None).await.unwrap();
    }

    async fn upload(&self, bytes: &[u8]) -> String {
        let id = self.store.account(MINI).await.unwrap().unwrap().id;
        let (status, body) =
            self.send(MINI, "POST", &format!("/jmap/upload/a{id}/"), String::from_utf8_lossy(bytes).into_owned()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["blobId"].as_str().unwrap().to_owned()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn journal_keeps_mood_prompt_and_sealed_photos() {
    let server = server().await;
    let account = format!("a{}", server.store.account(MINI).await.unwrap().unwrap().id);
    let photo = server.upload("kein Bild".as_bytes()).await;
    let bad =
        server.call("Journal/set", json!({ "create": { "x": { "date": "2026-12-21", "photos": [&photo] } } })).await;
    assert_eq!(bad["notCreated"]["x"]["properties"], json!(["photos"]), "{bad}");
    let gif = server.upload(b"GIF89a-Katzenfoto").await;
    let entry = server
        .create(
            "Journal",
            json!({ "date": "2026-12-21", "text": "Schöner Tag", "mood": 4, "moodLabel": " 😊 ",
                "prompt": "Was hat dich heute zum Lächeln gebracht?", "photos": [&gif] }),
        )
        .await;
    assert_eq!((entry["mood"].as_i64(), entry["moodLabel"].as_str()), (Some(4), Some("😊")), "{entry}");
    let kept = entry["photos"][0].as_str().unwrap().to_owned();
    assert!(kept.starts_with('J'), "{entry}");
    let (status, body) =
        server.send(MINI, "GET", &format!("/jmap/download/{account}/{kept}/foto"), String::new()).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "GIF89a-Katzenfoto"));
    let (status, _) =
        server.send("solo@example.org", "GET", &format!("/jmap/download/{account}/{kept}/foto"), String::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "someone else's photo");

    let id = entry["id"].as_str().unwrap().to_owned();
    let bad = server.call("Journal/set", json!({ "update": { &id: { "mood": 6 } } })).await;
    assert_eq!(bad["notUpdated"][&id]["properties"], json!(["mood"]), "{bad}");
    let bad = server.call("Journal/set", json!({ "update": { &id: { "photos": ["J999"] } } })).await;
    assert_eq!(bad["notUpdated"][&id]["properties"], json!(["photos"]), "{bad}");
    // Taken out of the entry, the photo is gone.
    let set = server.call("Journal/set", json!({ "update": { &id: { "photos": [] } } })).await;
    assert_eq!(set["updated"][&id]["photos"], json!([]), "{set}");
    let (status, _) = server.send(MINI, "GET", &format!("/jmap/download/{account}/{kept}/foto"), String::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A photo goes with its destroyed entry, and nobody else can put it into theirs.
    let gif = server.upload(b"GIF89a-Hundefoto").await;
    let set = server.call("Journal/set", json!({ "update": { &id: { "photos": [&gif] } } })).await;
    let kept = set["updated"][&id]["photos"][0].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    let foreign = server
        .call_as(
            "nyu@example.org",
            "Journal/set",
            json!({ "create": { "x": { "date": "2026-12-21", "photos": [&kept] } } }),
        )
        .await;
    assert_eq!(foreign["notCreated"]["x"]["properties"], json!(["photos"]), "{foreign}");
    server.call("Journal/set", json!({ "destroy": [&id] })).await;
    let (status, _) = server.send(MINI, "GET", &format!("/jmap/download/{account}/{kept}/foto"), String::new()).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "gone with its entry");

    // The prompt of the day comes from the list, or not at all when switched off.
    let prompt = server.call("Space/prompt", json!({ "date": "2026-12-21", "language": "de" })).await;
    assert_eq!(prompt["source"], "list", "{prompt}");
    let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
    assert_eq!(prompt["prompt"], uwumail_store::space::daily_prompt(date, "de"));
    server.settings(json!({ "space.journal.prompts": "ai" })).await;
    let prompt = server.call("Space/prompt", json!({ "date": "2026-12-21" })).await;
    let mini = server.store.account(MINI).await.unwrap().unwrap().id;
    let language = server.store.language_of(mini).await.unwrap();
    assert_eq!(
        (prompt["source"].as_str(), prompt["prompt"].as_str()),
        (Some("list"), Some(uwumail_store::space::daily_prompt(date, language))),
        "no AI here: the list's, in the person's language"
    );
    server.settings(json!({ "space.journal.prompts": "off" })).await;
    let prompt = server.call("Space/prompt", json!({})).await;
    assert_eq!(prompt["prompt"], Value::Null, "{prompt}");
}

#[tokio::test(flavor = "multi_thread")]
async fn links_are_found_from_their_target_and_go_with_their_item() {
    let server = server().await;
    let note = server
        .create("SpaceNote", json!({ "text": "Geschenk für Nyu", "links": [{ "type": "contact", "id": "k5" }] }))
        .await;
    let task = server
        .create(
            "SpaceTask",
            json!({ "title": "Nyu antworten", "links": [{ "type": "email", "id": "e3" }, { "type": "contact", "id": "k5" }] }),
        )
        .await;
    assert_eq!(task["links"][0], json!({ "type": "email", "id": "e3" }), "{task}");
    // A link may name something made earlier in the same request.
    let set = server
        .call(
            "SpaceNote/set",
            json!({ "create": { "a": { "text": "Quelle" }, "b": { "text": "Verweis", "links": [{ "type": "document", "id": "#a" }] } } }),
        )
        .await;
    assert_eq!(set["created"]["b"]["links"][0]["id"], set["created"]["a"]["id"], "{set}");
    let (note, task) = (note["id"].as_str().unwrap().to_owned(), task["id"].as_str().unwrap().to_owned());
    let bad = server.create("SpaceNote", json!({ "links": [{ "type": "website", "id": "x" }] })).await;
    assert_eq!(bad, Value::Null);
    let found = server.call("Space/linksFor", json!({ "contactId": "k5" })).await;
    assert_eq!(
        found["items"],
        json!([{ "type": "SpaceNote", "id": &note }, { "type": "SpaceTask", "id": &task }]),
        "{found}"
    );
    let both = server.call("Space/linksFor", json!({ "contactId": "k5", "emailId": "e3" })).await;
    assert_eq!(both["type"], "invalidArguments", "{both}");

    server.call("SpaceNote/set", json!({ "destroy": [&note] })).await;
    let found = server.call("Space/linksFor", json!({ "contactId": "k5" })).await;
    assert_eq!(found["items"], json!([{ "type": "SpaceTask", "id": &task }]), "{found}");
    // A task's links go with its calendar entry.
    server.call("SpaceTask/set", json!({ "destroy": [&task] })).await;
    let found = server.call("Space/linksFor", json!({ "emailId": "e3" })).await;
    assert_eq!(found["items"], json!([]), "{found}");
}

#[tokio::test(flavor = "multi_thread")]
async fn evening_review_lists_the_day_and_leftovers_move_to_tomorrow() {
    let server = server().await;
    // In December the year review offer would ride along on the ticks.
    server.settings(json!({ "space.review.december": false })).await;
    let tz = chrono_tz::Europe::Berlin;
    let today = chrono::Utc::now().with_timezone(&tz).date_naive();
    let set = server
        .call(
            "SpaceTask/set",
            json!({ "create": {
                "a": { "title": "Steuer", "bucket": "today" },
                "b": { "title": "Abwasch" },
                "c": { "title": "Zahnarzt", "due": format!("{today}T10:00:00"), "alert": format!("{today}T09:30:00") },
            } }),
        )
        .await;
    let id = |key: &str| set["created"][key]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    server.call("SpaceTask/set", json!({ "update": { id("b"): { "done": true } } })).await;
    let at = |time: &str| {
        use chrono::TimeZone;
        tz.from_local_datetime(&today.and_time(chrono::NaiveTime::parse_from_str(time, "%H:%M").unwrap()))
            .earliest()
            .unwrap()
            .timestamp()
    };

    let mut alerts = server.store.subscribe_calendar_alerts();
    server.jmap.calendar_alerts_tick(at("20:30")).await;
    assert!(alerts.try_recv().is_err(), "off by default");
    server.settings(json!({ "space.journal.review": true, "space.journal.reviewTime": "21:00" })).await;
    server.jmap.calendar_alerts_tick(at("20:59")).await;
    assert!(alerts.try_recv().is_err(), "not before its time");
    server.jmap.calendar_alerts_tick(at("21:00")).await;
    let fired = uwumail_jmap::calendar_alerts::alert_json(&alerts.try_recv().unwrap());
    assert_eq!(fired["@type"], "SpaceReview", "{fired}");
    assert_eq!(
        (fired["date"].clone(), fired["done"].clone(), fired["left"].clone()),
        (json!(today.to_string()), json!(["Abwasch"]), json!(2))
    );
    server.jmap.calendar_alerts_tick(at("21:10")).await;
    assert!(alerts.try_recv().is_err(), "once a day");

    // A later due date stays, and an alarm relative to the due date (Apple Reminders) is kept.
    let later = server.create("SpaceTask", json!({ "title": "Später", "bucket": "today", "due": "2099-01-02" })).await;
    let later = later["id"].as_str().unwrap().to_owned();
    let path = format!("/dav/calendars/{MINI}/space/relative.ics");
    let due = today.format("%Y%m%d");
    let ics = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Apple Inc.//Reminders//EN\r\nBEGIN:VTODO\r\nUID:relative-1\r\n\
         DTSTAMP:20261220T100000Z\r\nSUMMARY:Anrufen\r\nDUE;TZID=Europe/Berlin:{due}T180000\r\nBEGIN:VALARM\r\n\
         ACTION:DISPLAY\r\nTRIGGER;RELATED=END:-PT15M\r\nEND:VALARM\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    );
    let (status, body) = server.send(MINI, "PUT", &path, ics).await;
    assert!(status.is_success(), "{status} {body}");

    let moved = server.call("SpaceTask/moveToTomorrow", json!({})).await;
    let tomorrow = today + chrono::Duration::days(1);
    assert_eq!(moved["moved"][&later]["due"], "2099-01-02", "{moved}");
    let relative = moved["moved"].as_object().unwrap().values().find(|t| t["title"] == "Anrufen").unwrap();
    assert_eq!(relative["due"], format!("{tomorrow}T18:00:00"), "{moved}");
    assert_eq!(relative["alert"], format!("{tomorrow}T17:45:00"), "{moved}");
    let (_, body) = server.send(MINI, "GET", &path, String::new()).await;
    assert!(body.contains("TRIGGER;RELATED=END:-PT15M"), "{body}");
    assert_eq!(moved["moved"][id("a")]["due"], tomorrow.to_string(), "{moved}");
    assert_eq!(moved["moved"][id("a")]["bucket"], "planned");
    assert_eq!(moved["moved"][id("c")]["due"], format!("{tomorrow}T10:00:00"));
    assert_eq!(moved["moved"][id("c")]["alert"], format!("{tomorrow}T09:30:00"));
    let done = server.call("SpaceTask/moveToTomorrow", json!({ "ids": [id("b"), "st999"] })).await;
    assert_eq!(done["notMoved"][id("b")]["type"], "invalidProperties", "{done}");
    assert_eq!(done["notMoved"]["st999"]["type"], "notFound", "{done}");
}

#[tokio::test(flavor = "multi_thread")]
async fn year_reviews_are_asked_for_and_offered_once_in_december() {
    let server = server().await;
    for years in [json!([]), json!([2020, 2021, 2022, 2023, 2024, 2025]), json!([3000]), json!(["2025"])] {
        let wrong = server.call("Space/review", json!({ "years": years })).await;
        assert_eq!(wrong["type"], "invalidArguments", "{wrong}");
    }
    let review = server.call("Space/review", json!({ "years": [2025] })).await;
    assert_eq!(review["type"], "assistUnavailable", "{review}");
    // Only the server writes a review.
    let forged = server
        .call("Journal/set", json!({ "create": { "r": { "date": "2025-12-31", "review": { "pending": false } } } }))
        .await;
    assert_eq!(forged["notCreated"]["r"]["type"], "invalidProperties", "{forged}");

    let at = |date: &str, time: &str| {
        use chrono::TimeZone;
        let local = chrono::NaiveDateTime::parse_from_str(&format!("{date} {time}"), "%Y-%m-%d %H:%M").unwrap();
        chrono_tz::Europe::Berlin.from_local_datetime(&local).earliest().unwrap().timestamp()
    };
    let mut alerts = server.store.subscribe_calendar_alerts();
    server.call("Space/capture", json!({ "text": "Milch kaufen" })).await;
    server.jmap.calendar_alerts_tick(at("2026-12-01", "18:00")).await;
    assert!(alerts.try_recv().is_err(), "not without the assistant, which the person would need");

    // With the assistant (its provider is never asked here).
    let mut server = server;
    let assist = uwumail_assist::Assist::for_tests(server.store.clone(), "mail.example.org", Default::default());
    let input = json!({ "name": "Hausmodell", "kind": "openaiCompatible", "baseUrl": "http://127.0.0.1:9/v1",
        "apiKey": "sk-test-0000", "model": "big-model" });
    assist.create_server_provider(serde_json::from_value(input).unwrap()).await.unwrap();
    server.jmap = Jmap::new(super::common::smtp(&server.store)).with_assist(assist);
    server.router = server.jmap.router();
    let empty = server.call("Space/review", json!({ "years": [2020] })).await;
    assert_eq!(empty["type"], "nothingFound", "no entry for nothing: {empty}");
    let journal = server.call("Journal/query", json!({})).await;
    assert_eq!(journal["ids"], json!([]), "{journal}");
    server.jmap.calendar_alerts_tick(at("2026-11-30", "20:00")).await;
    server.jmap.calendar_alerts_tick(at("2026-12-01", "17:59")).await;
    assert!(alerts.try_recv().is_err(), "not before 1 December, 18:00");
    server.jmap.calendar_alerts_tick(at("2026-12-01", "18:00")).await;
    let fired = uwumail_jmap::calendar_alerts::alert_json(&alerts.try_recv().unwrap());
    assert_eq!((fired["@type"].as_str(), fired["year"].as_i64()), (Some("SpaceYearReview"), Some(2026)), "{fired}");
    server.jmap.calendar_alerts_tick(at("2026-12-20", "10:00")).await;
    assert!(alerts.try_recv().is_err(), "once a year");
    server.settings(json!({ "space.review.december": false })).await;
    server.jmap.calendar_alerts_tick(at("2027-12-02", "10:00")).await;
    assert!(alerts.try_recv().is_err(), "off in the settings");
    // Looked at once that year: turned on later, it waits for next December.
    server.settings(json!({ "space.review.december": true })).await;
    server.jmap.calendar_alerts_tick(at("2027-12-03", "10:00")).await;
    assert!(alerts.try_recv().is_err(), "an account with the offer off is marked for the year");
}
