//! PRM 2 (docs/jmap-prm-channels.md, docs/bridge-api.md): a fake bridge over plain HTTP, the
//! JMAP types for channels, handles, messages and signals, imports, check-ins and presets.

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use tower::ServiceExt;
use uwumail_jmap::{ClientInfo, Jmap};
use uwumail_store::{NewAccount, Role, Store};

const PASSWORD: &str = "katzenpfote-123";
const MINI: &str = "mini@example.org";
const PRMCHANNELS: &str = "urn:uwumail:jmap:prmchannels";
const USING: [&str; 5] = [
    "urn:ietf:params:jmap:core",
    "urn:ietf:params:jmap:contacts",
    "urn:uwumail:jmap:settings",
    "urn:uwumail:jmap:prm",
    PRMCHANNELS,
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
    store
        .create_account(NewAccount {
            address: MINI.into(),
            display_name: "Mini".into(),
            password: Some(PASSWORD.into()),
            role: Role::User,
            quota_bytes: 0,
            protocols: None,
        })
        .await
        .unwrap();
    let jmap = Jmap::new(super::common::smtp(&store));
    Server { router: jmap.router().merge(jmap.bridge_router()), store, _dir: dir }
}

impl Server {
    async fn request(&self, method: &str, uri: &str, auth: String, body: String) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, auth)
            .header(header::HOST, "mail.example.org")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        request.extensions_mut().insert(ClientInfo { https: true, ..ClientInfo::default() });
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn bridge(&self, token: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        self.request(method, &format!("/api/bridge/v1/{path}"), format!("Bearer {token}"), body).await
    }

    async fn calls(&self, calls: Value) -> Vec<Value> {
        let basic = format!("Basic {}", BASE64.encode(format!("{MINI}:{PASSWORD}")));
        let body = json!({ "using": USING, "methodCalls": calls }).to_string();
        let (status, response) = self.request("POST", "/jmap/api", basic, body).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        response["methodResponses"].as_array().unwrap().iter().map(|r| r[1].clone()).collect()
    }

    async fn call(&self, method: &str, mut arguments: Value) -> Value {
        arguments["accountId"] = json!(self.account().await);
        self.calls(json!([[method, arguments, "0"]])).await.remove(0)
    }

    async fn account(&self) -> String {
        format!("a{}", self.store.account(MINI).await.unwrap().unwrap().id)
    }

    async fn card(&self, name: &str, phone: &str) -> String {
        let books = self.call("AddressBook/get", json!({})).await;
        let book = books["list"][0]["id"].as_str().unwrap().to_owned();
        let card = json!({ "addressBookIds": { book: true }, "name": { "full": name },
            "phones": { "p1": { "number": phone } } });
        let set = self.call("ContactCard/set", json!({ "create": { "c": card } })).await;
        set["created"]["c"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned()
    }

    async fn last_contact(&self, card: &str) -> Value {
        self.call("ContactCard/get", json!({ "ids": [card] })).await["list"][0]["uwuLastContact"].clone()
    }

    async fn settings(&self, patch: Value) -> Value {
        self.call("UserSettings/set", json!({ "update": { "singleton": patch } })).await
    }
}

fn message(reference: &str, id: &str, handle: &str, at: &str, text: &str) -> Value {
    json!({ "conversationRef": reference, "externalId": id, "handle": handle, "direction": "in",
        "sentAt": at, "text": text })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bridge_writes_into_its_channel_only() {
    let server = server().await;
    let account = server.account().await;
    let basic = format!("Basic {}", BASE64.encode(format!("{MINI}:{PASSWORD}")));
    let (_, session) = server.request("GET", "/jmap/session", basic, String::new()).await;
    let caps = &session["accounts"][&account]["accountCapabilities"];
    assert_eq!(caps[PRMCHANNELS]["enabled"], false, "{session}");
    assert_eq!(caps["urn:uwumail:jmap:prm"]["enabled"], false);

    // Built-in channels are there and stay; a custom one comes with its token once.
    let channels = server.call("PrmChannel/get", json!({})).await;
    let kinds: Vec<&str> = channels["list"].as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["mail", "calendar", "call", "manual"]);
    let manual = channels["list"][3]["id"].as_str().unwrap().to_owned();
    let destroy = server.call("PrmChannel/set", json!({ "destroy": [&manual] })).await;
    assert_eq!(destroy["notDestroyed"][&manual]["type"], "forbidden", "{destroy}");
    let create = json!({ "create": { "k": { "name": "Chat", "icon": "send", "color": "#AA3366",
        "linkTemplate": "https://chat.example.com/u/{handle}" } } });
    let created = server.call("PrmChannel/set", create).await;
    let channel = created["created"]["k"]["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
    let token = created["created"]["k"]["bridgeToken"].as_str().unwrap().to_owned();
    assert_eq!(created["created"]["k"]["color"], "#aa3366");
    let wrong = json!({ "create": { "x": { "name": "X", "linkTemplate": "javascript:alert(1)" },
        "y": { "name": "Y", "icon": "brand" } } });
    let refused = server.call("PrmChannel/set", wrong).await;
    assert_eq!(refused["notCreated"]["x"]["properties"], json!(["linkTemplate"]), "{refused}");
    assert_eq!(refused["notCreated"]["y"]["properties"], json!(["icon"]));

    // PRM off: the bridge is turned away; a wrong token is a 401.
    assert_eq!(server.bridge(&token, "GET", "config", Value::Null).await.0, StatusCode::FORBIDDEN);
    assert_eq!(server.bridge("uwub_nope", "GET", "config", Value::Null).await.0, StatusCode::UNAUTHORIZED);
    assert!(server.settings(json!({ "values/prm.enabled": true })).await["updated"].is_object());
    let (status, config) = server.bridge(&token, "GET", "config", Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{config}");
    assert_eq!(config, json!({ "channelId": channel, "name": "Chat", "storeText": true, "since": null }));

    let status_body = json!({ "bridge": "fake/1.0", "state": "needsLogin", "detail": "scan the code" });
    assert_eq!(server.bridge(&token, "POST", "status", status_body).await.0, StatusCode::NO_CONTENT);
    let shown = server.call("PrmChannel/get", json!({ "ids": [&channel] })).await;
    assert_eq!(shown["list"][0]["bridge"]["state"], "needsLogin", "{shown}");
    assert_eq!(shown["list"][0]["bridge"]["name"], "fake/1.0");

    // A card with a phone; the handle that brings the same number is suggested for it.
    let nyu = server.card("Nyu Example", "+49 170 1234567").await;
    let handles = json!({ "handles": [{ "value": "nyu42", "displayName": "Nyu", "phone": "0170 1234567" }] });
    let (status, answer) = server.bridge(&token, "POST", "handles", handles).await;
    assert_eq!((status, &answer["updated"]), (StatusCode::OK, &json!(1)), "{answer}");

    let mut call = message("c1", "e3", "nyu42", "2026-12-14T21:00:00Z", "");
    call["kind"] = json!("call");
    call["durationSeconds"] = json!(300);
    call.as_object_mut().unwrap().remove("text");
    let batch = json!({ "messages": [
        message("c1", "e1", "nyu42", "2026-12-14T20:00:00Z", "Schick mir die Fotos vom Ausflug"),
        message("c1", "e1", "nyu42", "2026-12-14T20:00:00Z", "Schick mir die Fotos vom Ausflug"),
        message("c1", "e2", "someone-else", "2026-12-14T20:01:00Z", "ich bin auch da"),
        message("c1", "e4", "nyu42", "2099-01-01T00:00:00Z", "aus der Zukunft"),
        { "conversationRef": "c1", "externalId": "e5", "handle": "nyu42", "direction": "sideways",
          "sentAt": "2026-12-14T20:02:00Z" },
        call,
    ] });
    let (status, stored) = server.bridge(&token, "POST", "messages", batch).await;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!((&stored["accepted"], &stored["duplicates"]), (&json!(2), &json!(1)), "{stored}");
    let reasons: Vec<(&str, &str)> = stored["rejected"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["externalId"].as_str().unwrap(), r["reason"].as_str().unwrap()))
        .collect();
    assert_eq!(reasons[0], ("e2", "groupNotAllowed"));
    assert_eq!(reasons[1], ("e4", "sentAtInFuture"));
    assert_eq!(reasons[2].0, "e5");

    // Unassigned: no signal yet, but a suggestion by phone number.
    let unassigned = server.call("PrmHandle/query", json!({ "filter": { "unassigned": true } })).await;
    let ids = unassigned["ids"].as_array().unwrap().clone();
    assert_eq!(ids.len(), 1, "a refused group message leaves no handle: {unassigned}");
    let got = server.call("PrmHandle/get", json!({ "ids": ids })).await;
    let handle = got["list"].as_array().unwrap().iter().find(|h| h["value"] == "nyu42").unwrap().clone();
    assert_eq!(handle["suggestedContactIds"], json!([&nyu]), "{handle}");
    assert_eq!(handle["phone"], "01701234567");
    assert_eq!(server.last_contact(&nyu).await, Value::Null);

    // Assigning backfills the signals; the chat is now the last contact.
    let handle_id = handle["id"].as_str().unwrap().to_owned();
    let assign = server.call("PrmHandle/set", json!({ "update": { &handle_id: { "contactId": &nyu } } })).await;
    assert!(assign["updated"].get(&handle_id).is_some(), "{assign}");
    let last = server.last_contact(&nyu).await;
    assert_eq!(last, json!({ "date": "2026-12-14", "source": "channel", "channelId": &channel }));
    let signals = server.call("PrmSignal/query", json!({ "filter": { "contactId": &nyu } })).await;
    assert_eq!(
        signals["list"],
        json!([{ "contactId": &nyu, "day": "2026-12-14", "channelId": &channel, "direction": "in", "count": 2 }])
    );

    // An edit replaces the text, a deletion blanks it and keeps the row.
    let mut edit = message("c1", "e1", "nyu42", "2026-12-14T20:00:00Z", "Schick mir die Bilder vom Ausflug");
    edit["editedAt"] = json!("2026-12-14T20:05:00Z");
    let (_, edited) = server.bridge(&token, "POST", "messages", json!({ "messages": [edit] })).await;
    assert_eq!(edited["accepted"], 1, "{edited}");
    let found = server.call("PrmMessage/query", json!({ "filter": { "contactId": &nyu, "text": "bilder" } })).await;
    assert_eq!(found["ids"].as_array().unwrap().len(), 1, "{found}");
    let gone = server.call("PrmMessage/query", json!({ "filter": { "text": "fotos" } })).await;
    assert_eq!(gone["ids"], json!([]));
    let all = server.call("PrmMessage/query", json!({ "filter": { "contactId": &nyu } })).await;
    let messages = server.call("PrmMessage/get", json!({ "ids": all["ids"] })).await;
    let list = messages["list"].as_array().unwrap();
    assert_eq!(list[0]["kind"], "call", "newest first: {messages}");
    assert_eq!(list[0]["durationSeconds"], 300);
    assert_eq!(list[1]["text"], "Schick mir die Bilder vom Ausflug");
    assert_eq!(list[1]["contactId"], json!(&nyu));
    let (_, config) = server.bridge(&token, "GET", "config", Value::Null).await;
    assert_eq!(config["since"], "2026-12-14T21:00:00Z");

    // A new token: the old one is refused at once.
    let rotated = server.call("PrmChannel/set", json!({ "update": { &channel: { "rotateToken": true } } })).await;
    let new_token =
        rotated["updated"][&channel]["bridgeToken"].as_str().unwrap_or_else(|| panic!("{rotated}")).to_owned();
    assert_eq!(server.bridge(&token, "GET", "config", Value::Null).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(server.bridge(&new_token, "GET", "config", Value::Null).await.0, StatusCode::OK);

    // The token is checked before the body is read; 20 refused tokens from one network get 429,
    // but the valid token still gets in (security audit 0.60.0, B-2/B-3).
    let (status, _) = server.bridge("uwub_nope", "POST", "messages", json!("no object")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let mut refused = 3;
    while server.bridge("uwub_nope", "GET", "config", Value::Null).await.0 == StatusCode::UNAUTHORIZED {
        refused += 1;
        assert!(refused <= 20, "still 401 after {refused}");
    }
    assert_eq!(refused, 20);
    assert_eq!(server.bridge(&new_token, "GET", "config", Value::Null).await.0, StatusCode::OK);

    // Deleting the channel takes everything along, and the last contact with it.
    let destroyed = server.call("PrmChannel/set", json!({ "destroy": [&channel] })).await;
    assert_eq!(destroyed["destroyed"], json!([&channel]), "{destroyed}");
    assert_eq!(server.bridge(&new_token, "GET", "config", Value::Null).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(server.call("PrmHandle/query", json!({})).await["ids"], json!([]));
    assert_eq!(server.last_contact(&nyu).await, Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn imports_check_ins_and_calls_count_as_contact() {
    let server = server().await;
    let nyu = server.card("Nyu Example", "+49 170 1234567").await;
    let created = server.call("PrmChannel/set", json!({ "create": { "k": { "name": "Chat" } } })).await;
    let channel = created["created"]["k"]["id"].as_str().unwrap().to_owned();

    let export = "[14.12.26, 22:10:05] Nyu Example: Kommst du morgen?\nzum Kaffee\n\
                  [14.12.26, 22:11:00] Mini: Klar!\n";
    let id = server.store.account(MINI).await.unwrap().unwrap().id;
    let hash = server.store.upload(id, export.as_bytes(), "text/plain").await.unwrap();
    let import = json!({ "blobId": format!("b{hash}"), "channelId": &channel, "format": "lines-v1" });
    let asked = server.call("Prm/importChat", import.clone()).await;
    assert_eq!((&asked["imported"], &asked["names"]), (&json!(false), &json!(["Mini", "Nyu Example"])), "{asked}");
    let mut import = import;
    import["ownName"] = json!("Mini");
    let done = server.call("Prm/importChat", import.clone()).await;
    assert_eq!((&done["imported"], &done["accepted"]), (&json!(true), &json!(2)), "{done}");
    assert_eq!(server.call("Prm/importChat", import).await["duplicates"], 2, "a second import adds nothing");
    let handles = server.call("PrmHandle/query", json!({ "filter": { "channelId": &channel } })).await;
    let got = server.call("PrmHandle/get", json!({ "ids": handles["ids"] })).await;
    assert_eq!(got["list"][0]["suggestedContactIds"], json!([&nyu]), "by name: {got}");

    // A check-in counts for today; a call from the card's number too.
    let checked = server.call("Prm/checkIn", json!({ "contactIds": [&nyu], "date": "2026-12-01" })).await;
    assert_eq!(checked["date"], "2026-12-01", "{checked}");
    assert_eq!(server.last_contact(&nyu).await["source"], "channel");
    let calls = json!({ "calls": [
        { "number": "01701234567", "direction": "out", "startedAt": "2026-12-10T10:00:00Z", "durationSeconds": 60 },
        { "number": "+1 202 5550123", "direction": "in", "startedAt": "2026-12-10T11:00:00Z", "durationSeconds": 5 },
    ] });
    let logged = server.call("Prm/callLog", calls).await;
    assert_eq!((&logged["matched"], &logged["unmatched"]), (&json!(1), &json!(1)), "{logged}");
    assert_eq!(server.last_contact(&nyu).await["date"], "2026-12-10");
    let future = server.call("Prm/checkIn", json!({ "contactIds": [&nyu], "date": "2099-01-01" })).await;
    assert_eq!(future["type"], "invalidArguments", "{future}");
}

#[tokio::test(flavor = "multi_thread")]
async fn presets_are_worked_out_and_applied() {
    let server = server().await;
    let get = server.call("UserSettings/get", json!({ "properties": ["presets"] })).await;
    let balanced = json!({ "all": "balanced", "areas": { "contacts": "balanced", "space": "balanced" } });
    assert_eq!(get["list"][0]["presets"], balanced, "{get}");
    assert!(get["list"][0].get("presetTable").is_none());
    let applied = server.call("UserSettings/applyPreset", json!({ "area": null, "preset": "quiet" })).await;
    assert_eq!(applied["presets"]["all"], "quiet", "{applied}");
    let values = server.call("UserSettings/get", json!({ "properties": ["values", "presetTable"] })).await;
    assert_eq!(values["list"][0]["values"]["prm.ai.chats"], "off", "{values}");
    assert_eq!(values["list"][0]["values"]["space.ai"], false, "quiet sorts no notes either");
    assert_eq!(values["list"][0]["presetTable"]["all"]["quiet"]["contacts"], "off");
    server.settings(json!({ "values/prm.callLog": true })).await;
    let get = server.call("UserSettings/get", json!({ "properties": ["presets"] })).await;
    assert_eq!(get["list"][0]["presets"]["areas"]["contacts"], "custom");
    let wrong = server.call("UserSettings/applyPreset", json!({ "area": "contacts", "preset": "quiet" })).await;
    assert_eq!(wrong["type"], "invalidArguments", "{wrong}");
    let bad = server.settings(json!({ "values/prm.ai.notes": "somewhere" })).await;
    assert!(bad["notUpdated"].is_object(), "{bad}");
}

#[tokio::test(flavor = "multi_thread")]
async fn payments_become_suggestions_to_accept() {
    let server = server().await;
    let mini = server.store.account(MINI).await.unwrap().unwrap().id;
    let nyu = server.card("Nyu Example", "+49 170 1234567").await;
    let debt = json!({ "kind": "debt", "contactIds": [&nyu], "title": "Pizza", "direction": "iOwe",
        "amount": { "amount": "40.00", "currency": "EUR" } });
    let set = server.call("ContactEntry/set", json!({ "create": { "d": debt } })).await;
    let debt_id = set["created"]["d"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    let paid = |amount: &str| uwumail_store::prm2::PaymentIn {
        out: true,
        amount: amount.into(),
        currency: "EUR".into(),
        counterparty_name: Some("Nyu Example".into()),
        counterparty_email: None,
        note: Some("Pizza".into()),
    };
    // PRM off: nothing is proposed.
    assert_eq!(server.store.prm_payment_mail(mini, "e1".into(), paid("10.00")).await.unwrap(), None);
    server.settings(json!({ "values/prm.enabled": true })).await;
    assert!(server.store.prm_payment_mail(mini, "e2".into(), paid("10.00")).await.unwrap().is_some());
    assert_eq!(server.store.prm_payment_mail(mini, "e2".into(), paid("10.00")).await.unwrap(), None, "made once");

    let open = server.call("PrmSuggestion/query", json!({ "filter": { "contactId": &nyu } })).await;
    let id = open["ids"][0].as_str().unwrap_or_else(|| panic!("{open}")).to_owned();
    let got = server.call("PrmSuggestion/get", json!({ "ids": [&id] })).await;
    let payment = &got["list"][0];
    assert_eq!(payment["kind"], "payment", "{got}");
    assert_eq!(payment["payload"]["debtIds"], json!([&debt_id]));
    assert_eq!(payment["payload"]["emailId"], "e2");

    // A partial payment: the debt drops to 30, the 10 paid stay as a settled entry.
    let accept = json!({ "state": "accepted", "accept": { "action": "subtract", "debtId": &debt_id } });
    let done = server.call("PrmSuggestion/set", json!({ "update": { &id: accept } })).await;
    let created = done["updated"][&id]["createdEntryIds"].as_array().unwrap_or_else(|| panic!("{done}")).clone();
    let entries = server.call("ContactEntry/get", json!({ "ids": [&debt_id, &created[0]] })).await;
    assert_eq!(entries["list"][0]["amount"]["amount"], "30.00", "{entries}");
    assert_eq!(
        (&entries["list"][1]["settled"], &entries["list"][1]["amount"]["amount"]),
        (&json!(true), &json!("10.00"))
    );
    let again = server.call("PrmSuggestion/set", json!({ "update": { &id: { "state": "dismissed" } } })).await;
    assert_eq!(again["notUpdated"][&id]["type"], "forbidden", "decided once: {again}");

    // Money received without a debt: dismissed for good.
    let mut received = paid("5.00");
    received.out = false;
    let second = server.store.prm_payment_mail(mini, "e3".into(), received).await.unwrap().unwrap();
    let second = format!("ps{second}");
    let never = server.call("PrmSuggestion/set", json!({ "update": { &second: { "state": "never" } } })).await;
    assert!(never["updated"].get(&second).is_some(), "{never}");
    let open = server.call("PrmSuggestion/query", json!({})).await;
    assert_eq!(open["ids"], json!([]));
    let made = server.call("PrmSuggestion/set", json!({ "create": { "x": { "kind": "rhythm" } } })).await;
    assert_eq!(made["notCreated"]["x"]["type"], "forbidden");
}

#[tokio::test(flavor = "multi_thread")]
async fn photo_sources_keep_their_secret() {
    let server = server().await;
    let create = json!({ "create": {
        "a": { "kind": "immich", "baseUrl": "https://photos.example.com/", "secret": "key-1234" },
        "b": { "kind": "synology", "baseUrl": "https://nas.example.com", "secret": "pw" },
        "c": { "kind": "elsewhere", "baseUrl": "https://photos.example.com", "secret": "k" },
        "d": { "kind": "photoprism", "baseUrl": "https://user:pw@photos.example.com", "secret": "k" },
    } });
    let set = server.call("PrmPhotoSource/set", create).await;
    let id = set["created"]["a"]["id"].as_str().unwrap_or_else(|| panic!("{set}")).to_owned();
    assert_eq!(set["notCreated"]["b"]["properties"], json!(["username"]), "{set}");
    assert_eq!(set["notCreated"]["c"]["properties"], json!(["kind"]));
    assert_eq!(set["notCreated"]["d"]["properties"], json!(["baseUrl"]));
    let got = server.call("PrmPhotoSource/get", json!({ "ids": [&id] })).await;
    let source = &got["list"][0];
    assert_eq!(source["baseUrl"], "https://photos.example.com", "{got}");
    assert!(source.get("secret").is_none(), "write-only");
    let channel = source["channelId"].as_str().unwrap().to_owned();
    let channels = server.call("PrmChannel/get", json!({ "ids": [&channel] })).await;
    assert_eq!(channels["list"][0]["kind"], format!("photos:{}", &id[2..]), "{channels}");
    let destroyed = server.call("PrmPhotoSource/set", json!({ "destroy": [&id] })).await;
    assert_eq!(destroyed["destroyed"], json!([&id]), "{destroyed}");
    assert_eq!(server.call("PrmChannel/get", json!({ "ids": [&channel] })).await["notFound"], json!([&channel]));
}
