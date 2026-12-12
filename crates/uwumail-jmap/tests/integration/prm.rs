//! The PRM over JMAP and CalDAV on one store (docs/jmap-prm.md): private card properties, contact
//! entries, their calendar events, last contact, the `uwuContact` mail filter and vCard download.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_dav::{Dav, DavSettings};
use uwumail_jmap::{ClientInfo, Jmap};
use uwumail_store::{IngestRequest, MailboxRole, MailboxTarget, NewAccount, Protocols, Role, Store};

const PASSWORD: &str = "katzenpfote-123";
const MINI: &str = "mini@example.org";
const NYU: &str = "nyu@example.org";
const PRM: &str = "urn:uwumail:jmap:prm";
const USING: [&str; 6] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:mail",
    "urn:ietf:params:jmap:contacts",
    "urn:ietf:params:jmap:calendars",
    "urn:uwumail:jmap:settings",
    PRM,
];

struct Server {
    router: Router,
    store: Store,
    _dir: tempfile::TempDir,
}

async fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).await.unwrap();
    store.create_domain("example.org").await.unwrap();
    for (user, protocols) in
        [("mini", None), ("nyu", None), ("solo", Some(Protocols { carddav: false, ..Default::default() }))]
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
    Server { router: Jmap::new(smtp).router().merge(dav.router()), store, _dir: dir }
}

struct Reply {
    status: StatusCode,
    content_type: Option<String>,
    body: String,
}

impl Server {
    async fn send(&self, login: &str, method: &str, uri: &str, body: String) -> Reply {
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
        let content_type = response.headers().get(header::CONTENT_TYPE).map(|v| v.to_str().unwrap().to_owned());
        let bytes = to_bytes(response.into_body(), 64 * 1024 * 1024).await.unwrap();
        Reply { status, content_type, body: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn call_using(&self, login: &str, using: &[&str], method: &str, mut arguments: Value) -> Value {
        arguments["accountId"] = json!(self.account_id(login).await);
        let body = json!({ "using": using, "methodCalls": [[method, arguments, "0"]] }).to_string();
        let reply = self.send(login, "POST", "/jmap/api", body).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
        let response: Value = serde_json::from_str(&reply.body).unwrap();
        response["methodResponses"][0][1].clone()
    }

    async fn call(&self, login: &str, method: &str, arguments: Value) -> Value {
        self.call_using(login, &USING, method, arguments).await
    }

    async fn account_id(&self, login: &str) -> String {
        format!("a{}", self.id(login).await)
    }

    async fn id(&self, login: &str) -> i64 {
        self.store.account(login).await.unwrap().unwrap().id
    }

    async fn book(&self, login: &str) -> String {
        let books = self.call(login, "AddressBook/get", json!({})).await;
        books["list"][0]["id"].as_str().unwrap().to_owned()
    }

    async fn card(&self, login: &str, name: &str, email: &str, extra: Value) -> String {
        let book = self.book(login).await;
        let mut card = json!({ "addressBookIds": { book: true }, "name": { "full": name },
            "emails": { "e1": { "address": email } } });
        card.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let set = self.call(login, "ContactCard/set", json!({ "create": { "c": card } })).await;
        set["created"]["c"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned()
    }

    async fn get_card(&self, login: &str, id: &str) -> Value {
        self.call(login, "ContactCard/get", json!({ "ids": [id] })).await["list"][0].clone()
    }

    async fn entry(&self, entry: Value) -> Value {
        let set = self.call(MINI, "ContactEntry/set", json!({ "create": { "x": entry } })).await;
        set["created"]["x"].clone()
    }

    async fn events(&self) -> Vec<uwumail_store::CalendarEventRecord> {
        self.store.calendar_events(self.id(MINI).await, None).await.unwrap()
    }

    async fn etag(&self, card: &str) -> String {
        let id = card[1..].parse().unwrap();
        self.store.contact_cards(self.id(MINI).await, Some(vec![id])).await.unwrap()[0].etag.clone()
    }

    async fn settings(&self, patch: Value) -> Value {
        self.call(MINI, "UserSettings/set", json!({ "update": { "singleton": patch } })).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_capability_comes_with_carddav() {
    let server = server().await;
    let session = |login: &'static str| {
        let server = &server;
        async move {
            let reply = server.send(login, "GET", "/jmap/session", String::new()).await;
            serde_json::from_str::<Value>(&reply.body).unwrap()
        }
    };
    let mini = session(MINI).await;
    assert!(mini["capabilities"].get(PRM).is_some(), "{mini}");
    let account = server.account_id(MINI).await;
    assert_eq!(mini["accounts"][&account]["accountCapabilities"][PRM]["maxEntries"], 50_000);
    assert_eq!(mini["primaryAccounts"][PRM], account);
    let solo = session("solo@example.org").await;
    assert!(solo["capabilities"].get(PRM).is_none(), "{solo}");
    let off = server.call("solo@example.org", "ContactEntry/get", json!({})).await;
    assert_eq!(off["type"], "accountNotSupportedByMethod", "{off}");

    // Without the capability in `using`: no private properties, and their keys are refused.
    let card = server.card(MINI, "Lena Example", "lena@example.com", json!({ "uwuFavorite": true })).await;
    let plain = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:contacts"];
    let got = server.call_using(MINI, &plain, "ContactCard/get", json!({ "ids": [&card] })).await;
    assert!(got["list"][0].get("uwuFavorite").is_none(), "{got}");
    let set = server
        .call_using(MINI, &plain, "ContactCard/set", json!({ "update": { &card: { "uwuFavorite": false } } }))
        .await;
    assert_eq!(set["notUpdated"][&card]["type"], "invalidProperties", "{set}");
    let entries = server.call_using(MINI, &plain, "ContactEntry/get", json!({})).await;
    assert_eq!(entries["type"], "unknownMethod", "{entries}");
}

#[tokio::test(flavor = "multi_thread")]
async fn private_properties_belong_to_each_account() {
    let server = server().await;
    let card = server
        .card(
            MINI,
            "Lena Example",
            "lena@example.com",
            json!({ "uwuFavorite": true, "uwuTags": ["Uni", "Uni", " Familie "] }),
        )
        .await;
    let mine = server.get_card(MINI, &card).await;
    assert_eq!(mine["uwuFavorite"], true);
    assert_eq!(mine["uwuTags"], json!(["Uni", "Familie"]));
    assert_eq!(mine["uwuArchived"], false);
    assert_eq!(mine["uwuVcardBlobId"], format!("V{card}"));
    assert!(server.store.contact_cards(server.id(MINI).await, None).await.unwrap()[0].content.find("Uni").is_none());

    let book = server.book(MINI).await;
    let share = json!({ "update": { &book: { "shareWith": { NYU: { "mayRead": true } } } } });
    assert!(server.call(MINI, "AddressBook/set", share).await["updated"].get(&book).is_some());

    // A read-only sharee keeps their own star and food note; the owner's stay theirs.
    let before = server.etag(&card).await;
    let patch = json!({ "update": { &card: { "uwuFavorite": true, "uwuFood": "vegetarisch" } } });
    let set = server.call(NYU, "ContactCard/set", patch).await;
    assert!(set["updated"].get(&card).is_some(), "{set}");
    assert_eq!(server.etag(&card).await, before, "a private-only update keeps the vCard");
    let theirs = server.get_card(NYU, &card).await;
    assert_eq!(theirs["uwuFood"], "vegetarisch");
    assert_eq!(theirs["uwuTags"], json!([]));
    assert_eq!(server.get_card(MINI, &card).await["uwuFood"], Value::Null);

    // Mixed with a vCard property, the address book rights apply.
    let mixed = json!({ "update": { &card: { "uwuFavorite": false, "name": { "full": "Lena X" } } } });
    let refused = server.call(NYU, "ContactCard/set", mixed).await;
    assert_eq!(refused["notUpdated"][&card]["type"], "forbidden", "{refused}");

    // Server-set properties, sub-paths and bad values.
    for patch in [
        json!({ "uwuLastContact": { "date": "2026-01-01", "source": "mail" } }),
        json!({ "uwuTags/0": "x" }),
        json!({ "uwuStayInTouchDays": 0 }),
        json!({ "uwuFood": "x".repeat(2001) }),
        json!({ "uwuHowMet": { "introducedBy": &card } }),
    ] {
        let set = server.call(MINI, "ContactCard/set", json!({ "update": { &card: patch } })).await;
        assert_eq!(set["notUpdated"][&card]["type"], "invalidProperties", "{patch}: {set}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn entries_are_kept_queried_and_paired() {
    let server = server().await;
    let lena = server.card(MINI, "Lena Example", "lena@example.com", json!({})).await;
    let tom = server.card(MINI, "Tom Example", "tom@example.com", json!({})).await;

    let note = server.entry(json!({ "kind": "note", "contactIds": [&lena], "text": "Neue Stelle." })).await;
    let note_id = note["id"].as_str().unwrap().to_owned();
    let task =
        server.entry(json!({ "kind": "task", "contactIds": [&lena], "title": "Anrufen", "date": "2026-12-24" })).await;
    let task_id = task["id"].as_str().unwrap().to_owned();
    let debt = json!({ "kind": "debt", "contactIds": [&tom], "direction": "owesMe",
        "amount": { "amount": "12.50", "currency": "EUR" } });
    server.entry(debt).await;

    let got = server.call(MINI, "ContactEntry/get", json!({ "ids": [&note_id, "y999999"] })).await;
    assert_eq!(got["list"][0]["text"], "Neue Stelle.");
    assert_eq!(got["list"][0]["pinned"], false);
    assert_eq!(got["notFound"], json!(["y999999"]));
    let state = got["state"].as_str().unwrap().to_owned();

    let done = server.call(MINI, "ContactEntry/set", json!({ "update": { &task_id: { "done": true } } })).await;
    assert!(done["updated"][&task_id]["doneAt"].is_string(), "{done}");
    let changes = server.call(MINI, "ContactEntry/changes", json!({ "sinceState": state })).await;
    assert_eq!(changes["updated"], json!([&task_id]), "{changes}");

    let query = server.call(MINI, "ContactEntry/query", json!({ "filter": { "contactId": &lena } })).await;
    assert_eq!(query["ids"].as_array().unwrap().len(), 2, "{query}");
    let query = server.call(MINI, "ContactEntry/query", json!({ "filter": { "kind": "debt" } })).await;
    assert_eq!(query["ids"].as_array().unwrap().len(), 1, "{query}");

    // Refusals: kind-foreign properties, unknown cards, bad money.
    for bad in [
        json!({ "kind": "note", "contactIds": [&lena], "text": "x", "done": true }),
        json!({ "kind": "note", "contactIds": ["k999999"], "text": "x" }),
        json!({ "kind": "debt", "contactIds": [&tom], "direction": "iOwe", "amount": { "amount": "-1", "currency": "EUR" } }),
    ] {
        let set = server.call(MINI, "ContactEntry/set", json!({ "create": { "x": bad } })).await;
        assert_eq!(set["notCreated"]["x"]["type"], "invalidProperties", "{set}");
    }

    // A relationship gets its mirror on the other card; destroying one destroys both.
    let sibling = server
        .entry(json!({ "kind": "relationship", "contactIds": [&lena], "relation": "parent", "relatedContactId": &tom }))
        .await;
    let id = sibling["id"].as_str().unwrap().to_owned();
    let pair = sibling["pairId"].as_str().unwrap_or_else(|| panic!("{sibling}")).to_owned();
    let mirror = server.call(MINI, "ContactEntry/get", json!({ "ids": [&pair] })).await["list"][0].clone();
    assert_eq!(mirror["relation"], "child");
    assert_eq!(mirror["contactIds"], json!([&tom]));
    assert_eq!(mirror["relatedContactId"], lena);
    let gone = server.call(MINI, "ContactEntry/set", json!({ "destroy": [&id] })).await;
    assert_eq!(gone["destroyed"].as_array().unwrap().len(), 2, "{gone}");

    // Deleting a card takes its entries along; Nyu never sees Mini's entries.
    server.call(MINI, "ContactCard/set", json!({ "destroy": [&lena] })).await;
    let left = server.call(MINI, "ContactEntry/get", json!({ "ids": [&note_id] })).await;
    assert_eq!(left["notFound"], json!([&note_id]));
    let theirs = server.call(NYU, "ContactEntry/get", json!({})).await;
    assert_eq!(theirs["list"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn activities_and_reminders_write_protected_events() {
    let server = server().await;
    let lena = server.card(MINI, "Lena Example", "lena@example.com", json!({})).await;
    let activity = json!({ "kind": "activity", "contactIds": [&lena], "title": "Kaffee", "date": "2026-11-30",
        "time": "15:00", "durationMinutes": 90 });
    let activity = server.entry(activity).await;
    let event_id = activity["calendarEventId"].as_str().unwrap_or_else(|| panic!("{activity}")).to_owned();
    let reminder = json!({ "kind": "reminder", "contactIds": [&lena], "title": "Geburtstag", "date": "2027-01-02" });
    server.entry(reminder).await;

    let events = server.events().await;
    assert_eq!(events.len(), 2);
    let event = events.iter().find(|e| e.name.starts_with("prm-activity-")).unwrap();
    assert!(event.content.contains("SUMMARY:Kaffee"), "{}", event.content);
    let calendars = server.call(MINI, "Calendar/get", json!({})).await;
    let names: Vec<&str> = calendars["list"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
    assert!(names.contains(&"Aktivitäten") || names.contains(&"Activities"), "{names:?}");

    let got = server.call(MINI, "CalendarEvent/get", json!({ "ids": [&event_id] })).await;
    let marker = &got["list"][0]["uwuPrm"];
    assert_eq!(marker["kind"], "activity", "{got}");
    assert_eq!(marker["entryId"], activity["id"]);
    assert_eq!(marker["contactIds"], json!([&lena]));

    // The events are the PRM's: JMAP and CalDAV may not change, delete or imitate them.
    let update = json!({ "update": { &event_id: { "title": "Tee" } }, "destroy": [&event_id] });
    let refused = server.call(MINI, "CalendarEvent/set", update).await;
    assert_eq!(refused["notUpdated"][&event_id]["type"], "forbidden", "{refused}");
    assert_eq!(refused["notDestroyed"][&event_id]["type"], "forbidden", "{refused}");
    let path = format!("/dav/calendars/{MINI}/activities/{}", event.name);
    assert_eq!(server.send(MINI, "DELETE", &path, String::new()).await.status, StatusCode::FORBIDDEN);
    let fake = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:prm-activity-y1@uwumail\r\n\
DTSTAMP:20261130T100000Z\r\nDTSTART:20261130T100000Z\r\nSUMMARY:x\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let put =
        server.send(MINI, "PUT", &format!("/dav/calendars/{MINI}/activities/prm-activity-y1.ics"), fake.into()).await;
    assert_eq!(put.status, StatusCode::FORBIDDEN, "{}", put.body);
    let elsewhere = server.send(MINI, "PUT", &format!("/dav/calendars/{MINI}/activities/other.ics"), fake.into()).await;
    assert_eq!(elsewhere.status, StatusCode::FORBIDDEN, "a prm- UID under another name: {}", elsewhere.body);

    // Moving the activities to the default calendar, then turning them off.
    let made = server.call(MINI, "Calendar/set", json!({ "create": { "c": { "name": "Privat" } } })).await;
    let default = made["created"]["c"]["id"].as_str().unwrap_or_else(|| panic!("{made}")).to_owned();
    let moved = server.settings(json!({ "values/prm.activitiesCalendar": &default })).await;
    assert!(moved["updated"].get("singleton").is_some(), "{moved}");
    let default_id: i64 = default[1..].parse().unwrap();
    let events = server.events().await;
    assert!(events.iter().any(|e| e.name.starts_with("prm-activity-") && e.calendar_id == default_id));
    server.settings(json!({ "values/prm.activitiesCalendar": "off" })).await;
    let events = server.events().await;
    assert!(!events.iter().any(|e| e.name.starts_with("prm-activity-")));
    assert_eq!(events.len(), 1, "the reminder stays");

    // A calendar that is not one's own may not be chosen.
    let bad = server.settings(json!({ "values/prm.remindersCalendar": "c999999" })).await;
    assert!(bad["notUpdated"].get("singleton").is_some(), "{bad}");
}

#[tokio::test(flavor = "multi_thread")]
async fn mail_sets_last_contact_and_the_filter_matches_exactly() {
    let server = server().await;
    let lena = server.card(MINI, "Lena Example", "nyu@example.com", json!({ "uwuStayInTouchDays": 30 })).await;
    let card = server.get_card(MINI, &lena).await;
    assert_eq!(card["uwuLastContact"], Value::Null);
    assert!(card["uwuStayInTouchDue"].is_string(), "{card}");
    assert!(server.events().await.iter().any(|e| e.name.starts_with("prm-touch-")), "a stay-in-touch event");

    let mail = |from: &str| {
        format!(
            "From: {from}\nTo: {MINI}\nSubject: Hallo\nDate: Mon, 30 Nov 2026 10:00:00 +0000\nMessage-ID: <{from}>\n\nHi\n"
        )
    };
    for raw in [mail("nyu@example.com"), mail("anyu@example.com")] {
        server
            .store
            .ingest(IngestRequest {
                account_id: server.id(MINI).await,
                raw: raw.replace('\n', "\r\n").into_bytes(),
                mailboxes: vec![MailboxTarget::Role(MailboxRole::Inbox)],
                keywords: vec![],
                received_at: None,
            })
            .await
            .unwrap();
    }
    let card = server.get_card(MINI, &lena).await;
    assert_eq!(card["uwuLastContact"]["source"], "mail", "{card}");

    let query = server.call(MINI, "Email/query", json!({ "filter": { "uwuContact": &lena } })).await;
    assert_eq!(query["ids"].as_array().unwrap().len(), 1, "{query}");
    let nothing = server.call(MINI, "Email/query", json!({ "filter": { "uwuContact": "k999999" } })).await;
    assert_eq!(nothing["ids"], json!([]), "{nothing}");
    let plain = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
    let refused = server.call_using(MINI, &plain, "Email/query", json!({ "filter": { "uwuContact": &lena } })).await;
    assert_eq!(refused["type"], "unsupportedFilter", "{refused}");

    // Archiving removes the stay-in-touch event.
    server.call(MINI, "ContactCard/set", json!({ "update": { &lena: { "uwuArchived": true } } })).await;
    assert!(!server.events().await.iter().any(|e| e.name.starts_with("prm-touch-")));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_vcard_downloads_for_who_sees_the_card() {
    let server = server().await;
    let lena = server.card(MINI, "Lena Example", "lena@example.com", json!({ "uwuFood": "vegetarisch" })).await;
    let account = server.account_id(MINI).await;
    let url = format!("/jmap/download/{account}/V{lena}/Lena.vcf?accept=text/vcard");
    let reply = server.send(MINI, "GET", &url, String::new()).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.body);
    assert!(reply.content_type.unwrap().starts_with("text/vcard"));
    assert!(reply.body.contains("Lena Example") && !reply.body.contains("vegetarisch"), "{}", reply.body);
    assert_eq!(server.send(NYU, "GET", &url, String::new()).await.status, StatusCode::NOT_FOUND);
    let missing = format!("/jmap/download/{account}/Vk999999/x.vcf");
    assert_eq!(server.send(MINI, "GET", &missing, String::new()).await.status, StatusCode::NOT_FOUND);
}
