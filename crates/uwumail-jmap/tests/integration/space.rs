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
    for (user, protocols) in [("mini", None), ("solo", Some(Protocols { caldav: false, ..Default::default() }))] {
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
