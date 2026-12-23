//! Shipments found at delivery (docs/jmap-shipments.md): a shipping mail becomes a shipment,
//! unless the person switched them off. Names and numbers are made up.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use uwumail_labels::ShipmentStatus;
use uwumail_smtp::SpamConfig;
use uwumail_smtp::parcels::{LookupConfig, ParcelRequest, ParcelTransport};
use uwumail_smtp::provider_oauth::BoxFuture;
use uwumail_store::MailboxRole;

use crate::flow::{RawSession, TestServer, relay_message_from_outside, spam_test_server, start};

fn dhl_mail(number: &str) -> String {
    format!(
        "From: DHL Paket <noreply@dhl.example>\r\nTo: mini@a.test\r\nSubject: Ihr DHL Paket kommt bald\r\n\
         Message-ID: <{number}@dhl.example>\r\n\r\n\
         Ihre Sendung {number} von Beispielshop wurde an DHL \u{fc}bergeben.\r\n"
    )
}

async fn hand_in(server: &TestServer, message: &str) {
    hand_in_from(server, "noreply@dhl.example", message).await;
}

async fn hand_in_from(server: &TestServer, mail_from: &str, message: &str) {
    let mut session = RawSession::connect(server.mx).await;
    assert!(session.command("EHLO relay.local").await.starts_with("250"));
    assert!(session.command(&format!("MAIL FROM:<{mail_from}>")).await.starts_with("250"));
    assert!(session.command("RCPT TO:<mini@a.test>").await.starts_with("250"));
    assert!(session.command("DATA").await.starts_with("354"));
    assert!(session.command(&format!("{message}.")).await.starts_with("250"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shipping_mail_is_followed_unless_switched_off() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    // security-audit-0.36.0 S-5: shipments trust authenticated mail, so the sender's SPF passes.
    a.smtp.dns_cache().pin_txt("dhl.example", "v=spf1 ip4:127.0.0.1 -all").unwrap();
    for name in ["_dmarc.dhl.example", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }

    hand_in(&a, &dhl_mail("00340434161234567890")).await;
    let inbox = a.wait_for_mail("mini@a.test", 1).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1);
    assert_eq!(shipments[0].number.as_deref(), Some("00340434161234567890"));
    assert_eq!(shipments[0].email_ids(), [inbox[0].id]);
    assert!(a.inbox("mini@a.test").await.is_empty(), "tracking mail leaves the Inbox");
    assert_eq!(a.mailbox("mini@a.test", MailboxRole::Shipments).await.len(), 1);

    let off = serde_json::json!({ "shipments": "off" }).as_object().unwrap().clone();
    store.update_preferences(mini, off).await.unwrap();
    assert!(store.shipments(mini, None).await.unwrap().is_empty());
    hand_in(&a, &dhl_mail("00340434161234567891")).await;
    a.wait_for_mail("mini@a.test", 2).await;
    assert!(store.shipments(mini, None).await.unwrap().is_empty(), "nothing is kept while off");
    assert_eq!(a.inbox("mini@a.test").await.len(), 1, "and its mail stays in the Inbox");
}

/// A shop mail from `tests/fixtures/shipments`, with CRLF line ends and dot-stuffed for DATA.
fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/shipments/{name}.eml", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(path).unwrap();
    text.lines()
        .map(|line| if line.starts_with('.') { format!(".{line}\r\n") } else { format!("{line}\r\n") })
        .collect()
}

/// Shopify's order confirmation and Sendcloud's „versandbereit“ of the same order are one card:
/// ordered first, then with DHL's number. The shop's cart reminder makes none.
#[tokio::test(flavor = "multi_thread")]
async fn a_shops_order_and_its_parcel_are_one_shipment() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    for domain in ["t.shopifyemail.com", "g.shopifyemail.com", "sendcloud.com"] {
        a.smtp.dns_cache().pin_txt(domain, "v=spf1 ip4:127.0.0.1 -all").unwrap();
    }
    for name in [
        "_dmarc.t.shopifyemail.com",
        "_dmarc.g.shopifyemail.com",
        "_dmarc.shopifyemail.com",
        "_dmarc.sendcloud.com",
        "relay.local",
    ] {
        a.smtp.dns_cache().pin_no_txt(name);
    }

    hand_in_from(&a, "store+1@g.shopifyemail.com", &fixture("shopify-abandoned-cart")).await;
    a.wait_for_mail("mini@a.test", 1).await;
    assert!(store.shipments(mini, None).await.unwrap().is_empty(), "a cart reminder is no order");

    hand_in_from(&a, "store+1@t.shopifyemail.com", &fixture("shopify-order-confirmed")).await;
    a.wait_for_mail("mini@a.test", 2).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1, "{shipments:?}");
    assert_eq!(shipments[0].status, ShipmentStatus::Ordered);
    assert_eq!(shipments[0].order_ref.as_deref(), Some("136154FZ"));
    assert_eq!(shipments[0].number, None);

    hand_in_from(&a, "no-reply@sendcloud.com", &fixture("sendcloud-ready-for-shipment")).await;
    a.wait_for_mail("mini@a.test", 3).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1, "{shipments:?}");
    let parcel = &shipments[0];
    assert_eq!(parcel.number.as_deref(), Some("00340433999900000017"));
    assert_eq!(parcel.carrier, "dhl");
    assert_eq!(parcel.status, ShipmentStatus::Shipped);
    assert_eq!(parcel.merchant.as_deref(), Some("fainz® Shop"));
    assert_eq!(parcel.email_ids().len(), 2);
}

/// Amazon delivers two orders in one parcel: its „In Zustellung“ mail names the one order and links
/// the other's tracker. The two order cards become one; taken apart they stay apart, and a delivered
/// parcel is never pulled into a later one.
#[tokio::test(flavor = "multi_thread")]
async fn amazon_orders_in_one_parcel_are_one_shipment() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    a.smtp.dns_cache().pin_txt("amazon.example", "v=spf1 ip4:127.0.0.1 -all").unwrap();
    for name in ["_dmarc.amazon.example", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }
    let mails = [
        ("bestellbestaetigung", "amazon-combined-1-ordered"),
        ("bestellbestaetigung", "amazon-combined-2-ordered"),
        ("versandbestaetigung", "amazon-combined-3-shipped"),
        ("versandbestaetigung", "amazon-combined-4-shipped"),
    ];
    for (count, (sender, name)) in mails.into_iter().enumerate() {
        hand_in_from(&a, &format!("{sender}@amazon.example"), &fixture(name)).await;
        a.wait_for_mail("mini@a.test", count + 1).await;
    }
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 2, "two orders, two cards so far: {shipments:?}");

    hand_in_from(&a, "shipment-tracking@amazon.example", &fixture("amazon-combined-5-out-for-delivery")).await;
    a.wait_for_mail("mini@a.test", 5).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1, "{shipments:?}");
    let parcel = &shipments[0];
    assert_eq!(parcel.order_ref.as_deref(), Some("303-5550102-0000002"));
    assert_eq!(parcel.merged.len(), 1);
    assert_eq!(parcel.merged[0].order_ref.as_deref(), Some("303-5550101-0000001"));
    assert_eq!(parcel.status, ShipmentStatus::OutForDelivery);
    assert_eq!(parcel.email_ids().len(), 5);

    // Taken apart by the person, a later mail naming both orders leaves them apart.
    let (card, other) = (parcel.id, parcel.merged[0].id);
    let apart = uwumail_store::ShipmentUpdate { unmerge: vec![other], ..Default::default() };
    store.update_shipment(mini, card, apart, None).await.unwrap();
    let again = fixture("amazon-combined-5-out-for-delivery").replace("0102019a00000005", "0102019a00000007");
    hand_in_from(&a, "shipment-tracking@amazon.example", &again).await;
    a.wait_for_mail("mini@a.test", 6).await;
    assert_eq!(store.shipments(mini, None).await.unwrap().len(), 2, "apart stays apart");

    hand_in_from(&a, "order-update@amazon.example", &fixture("amazon-combined-6-delivered")).await;
    a.wait_for_mail("mini@a.test", 7).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    let delivered = shipments.iter().find(|s| s.id == card).unwrap();
    assert_eq!(delivered.status, ShipmentStatus::Delivered);

    // A delivered parcel of an order is not pulled into a later parcel that links its tracker.
    let (x, y, z) = ("303-5550101-0000001", "303-5550102-0000002", "303-5550103-0000003");
    // Another item, so the quoted item in the subject does not tie it to the first order.
    let item = |mail: String, subject: &str| {
        let (head, rest) = mail.split_once("Subject:").unwrap();
        let rest = &rest[rest.find("Message-ID:").unwrap()..];
        format!("{head}Subject: {subject}\r\n{rest}").replace("Mundsp", "Zahnsp")
    };
    let ordered = fixture("amazon-combined-1-ordered").replace(x, z).replace("0102019a00000001", "0102019a00000008");
    let ordered = item(ordered, "=?utf-8?q?Bestellt:_=E2=80=9EZahnseide...=E2=80=9C?=");
    hand_in_from(&a, "bestellbestaetigung@amazon.example", &ordered).await;
    a.wait_for_mail("mini@a.test", 8).await;
    let later = fixture("amazon-combined-5-out-for-delivery")
        .replace(x, "ORDER-X")
        .replace(y, z)
        .replace("ORDER-X", y)
        .replace("0102019a00000005", "0102019a00000009");
    let later = item(later, "=?utf-8?q?In_Zustellung:_=E2=80=9EZahnseide...=E2=80=9C?=");
    hand_in_from(&a, "shipment-tracking@amazon.example", &later).await;
    a.wait_for_mail("mini@a.test", 9).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 3, "{shipments:?}");
    assert!(shipments.iter().all(|s| s.merged.is_empty()), "{shipments:?}");
    let parcel = shipments.iter().find(|s| s.order_ref.as_deref() == Some(z)).unwrap();
    assert_eq!(parcel.status, ShipmentStatus::OutForDelivery);
}

/// A fake shipping mail (unauthenticated, a fee, links to a third site) goes to Junk and is no
/// shipment.
#[tokio::test(flavor = "multi_thread")]
async fn a_fake_shipping_mail_is_junk_and_no_shipment() {
    let a = crate::flow::spam_test_server(uwumail_smtp::SpamConfig::default(), None).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    let reply = crate::flow::relay_message_from_outside(
        &a,
        "From: DHL Paket <news@sender.test>\r\nTo: mini@a.test\r\nSubject: Ihr DHL Paket wartet\r\n\r\n\
         Ihre Sendung 00340433958441804804 konnte nicht zugestellt werden. Bitte zahlen Sie die \
         Zustellgebuehr: https://pay.elsewhere.example/dhl\r\nZustellgebühr 1,99 EUR.\r\n",
    )
    .await;
    assert!(reply.starts_with("250"), "{reply}");
    let started = std::time::Instant::now();
    while a.mailbox("mini@a.test", uwumail_store::MailboxRole::Junk).await.is_empty() {
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "the fake never reached Junk");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(store.shipments(mini, None).await.unwrap().is_empty());

    // Not bad enough for Junk (the limit is high here), but doubted: greylisted, then in the Inbox
    // on the retry, and still no shipment though it links to the carrier's tracking page.
    let a =
        crate::flow::spam_test_server(uwumail_smtp::SpamConfig { junk_score: 50.0, ..Default::default() }, None).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    let doubted = "From: Versand <news@sender.test>\r\nTo: mini@a.test\r\nSubject: Ihr DHL Paket ist unterwegs\r\n\r\n\
         Ihre Sendung ist unterwegs: \
         https://www.dhl.example/de/privatkunden/pakete-empfangen/verfolgen.html?piececode=00340434161234567896\r\n";
    let reply = crate::flow::relay_message_from_outside(&a, doubted).await;
    assert!(reply.starts_with("451"), "{reply}");
    let reply = crate::flow::relay_message_from_outside(&a, doubted).await;
    assert!(reply.starts_with("250"), "{reply}");
    a.wait_for_mail("mini@a.test", 1).await;
    assert!(store.shipments(mini, None).await.unwrap().is_empty());
}

/// Carriers that answer from a list instead of the network: the first answer whose key is part of
/// the address asked, else "not found".
#[derive(Default)]
struct FakeCarriers {
    answers: Mutex<Vec<(&'static str, u16, String)>>,
    asked: Mutex<Vec<String>>,
}

impl FakeCarriers {
    fn answer(&self, key: &'static str, status: u16, body: serde_json::Value) {
        self.answers.lock().unwrap().insert(0, (key, status, body.to_string()));
    }
    fn asked(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

impl ParcelTransport for FakeCarriers {
    fn send(&self, request: ParcelRequest) -> BoxFuture<'_, Result<(u16, Vec<u8>), String>> {
        let answer = self.answers.lock().unwrap().iter().find(|(key, _, _)| request.url.contains(key)).cloned();
        self.asked.lock().unwrap().push(request.url);
        Box::pin(
            async move { Ok(answer.map_or((404, b"{}".to_vec()), |(_, status, body)| (status, body.into_bytes()))) },
        )
    }
}

fn with_carriers(server: &TestServer) -> Arc<FakeCarriers> {
    let fake = Arc::new(FakeCarriers::default());
    server.smtp.parcels().set_transport(fake.clone());
    server.smtp.parcels().configure(LookupConfig { enabled: true, dhl_key: "test-key".into(), ..Default::default() });
    fake
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

#[tokio::test(flavor = "multi_thread")]
async fn parcels_are_asked_of_their_carrier_on_a_schedule_until_they_arrive() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    a.smtp.dns_cache().pin_txt("dhl.example", "v=spf1 ip4:127.0.0.1 -all").unwrap();
    for name in ["_dmarc.dhl.example", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }
    hand_in(&a, &dhl_mail("00340434169999000001")).await;
    a.wait_for_mail("mini@a.test", 1).await;
    let id = store.shipments(mini, None).await.unwrap()[0].id;
    let fake = with_carriers(&a);
    let parcels = a.smtp.parcels();
    assert_eq!(parcels.carriers(), ["dhl", "deutschePost"]);

    let out_for_delivery = json!({ "shipments": [{ "events": [
        { "timestamp": "2027-01-12T07:10:00+01:00", "statusCode": "transit", "description": "Die Sendung wird zugestellt.",
          "status": "in Zustellung", "location": { "address": { "addressLocality": "Musterstadt" } } },
        { "timestamp": "2027-01-11T20:00:00+01:00", "statusCode": "transit", "description": "Im Paketzentrum bearbeitet" },
    ], "estimatedTimeOfDelivery": "2027-01-12" }] });
    fake.answer("trackingNumber=00340434169999000001", 200, out_for_delivery);
    let start = now();
    assert!(!parcels.run_due(store, start).await);
    let shipment = &store.shipments(mini, None).await.unwrap()[0];
    assert_eq!(shipment.status, ShipmentStatus::OutForDelivery);
    assert_eq!(shipment.looked_up_at, Some(start));
    assert_eq!(shipment.lookup_error, None);
    let carrier: Vec<_> = shipment.events.iter().filter(|event| event.source == "carrier").collect();
    assert_eq!(carrier.len(), 2, "{:?}", shipment.events);
    assert!(carrier.iter().any(|event| event.location.as_deref() == Some("Musterstadt")));
    assert_eq!(shipment.expected_day.as_deref(), Some("2027-01-12"));

    // Not due again for half an hour; then the same events are not added twice.
    parcels.run_due(store, start + 60).await;
    assert_eq!(fake.asked(), 1);
    parcels.run_due(store, start + 1801).await;
    assert_eq!(fake.asked(), 2);
    let events = store.shipments(mini, None).await.unwrap()[0].events.len();
    assert_eq!(events, shipment.events.len(), "nothing twice");

    // Delivered: never asked again.
    fake.answer(
        "trackingNumber=00340434169999000001",
        200,
        json!({ "shipments": [{ "events": [{ "timestamp": "2027-01-12T11:00:00+01:00", "statusCode": "delivered", "description": "Zugestellt" }] }] }),
    );
    parcels.run_due(store, start + 3700).await;
    assert_eq!(store.shipments(mini, None).await.unwrap()[0].status, ShipmentStatus::Delivered);
    parcels.run_due(store, start + 100_000).await;
    assert_eq!(fake.asked(), 3);
    assert_eq!(parcels.refresh(store, mini, id, start + 100_000).await.unwrap(), Err("notSupported"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_waits_five_minutes_and_says_what_the_carrier_said() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    a.smtp.dns_cache().pin_txt("dhl.example", "v=spf1 ip4:127.0.0.1 -all").unwrap();
    for name in ["_dmarc.dhl.example", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }
    hand_in(&a, &dhl_mail("00340434169999000002")).await;
    a.wait_for_mail("mini@a.test", 1).await;
    let id = store.shipments(mini, None).await.unwrap()[0].id;
    let parcels = a.smtp.parcels();
    // Without a key, nobody is asked about DHL parcels.
    assert_eq!(parcels.refresh(store, mini, id, now()).await.unwrap(), Err("notSupported"));
    let fake = with_carriers(&a);
    let start = now();
    assert_eq!(parcels.refresh(store, mini, id, start).await.unwrap(), Err("notFound"));
    assert_eq!(store.shipments(mini, None).await.unwrap()[0].lookup_error.as_deref(), Some("notFound"));
    assert_eq!(parcels.refresh(store, mini, id, start + 299).await.unwrap(), Err("tooSoon"));
    fake.answer("trackingNumber=00340434169999000002", 503, json!({}));
    assert_eq!(parcels.refresh(store, mini, id, start + 301).await.unwrap(), Err("unavailable"));
    assert_eq!(fake.asked(), 2);
    assert!(matches!(
        parcels.refresh(store, mini, id + 1000, start).await,
        Err(uwumail_store::StoreError::NotFound(_))
    ));
}

/// A mail dressed up as DHL from somewhere else, about a parcel DHL never heard of, goes to Junk;
/// one whose parcel DHL knows stays where it was.
#[tokio::test(flavor = "multi_thread")]
async fn a_doubtful_mail_about_an_unknown_parcel_goes_to_junk() {
    // Suspicious, not spam: the filter alone would deliver it after greylisting.
    let a = spam_test_server(SpamConfig { junk_score: 20.0, greylist_score: 1.0, ..SpamConfig::default() }, None).await;
    let fake = with_carriers(&a);
    let fake_dhl = |number: &str| {
        format!(
            "From: DHL Paket <news@sender.test>\r\nSubject: Ihr DHL Paket kommt bald\r\n\r\n\
             Ihre Sendung {number} von Beispielshop wurde an DHL \u{fc}bergeben.\r\n"
        )
    };
    let reply = relay_message_from_outside(&a, &fake_dhl("00340434169999000003")).await;
    assert!(reply.starts_with("451"), "{reply}");
    let reply = relay_message_from_outside(&a, &fake_dhl("00340434169999000003")).await;
    assert!(reply.starts_with("250"), "{reply}");
    let started = std::time::Instant::now();
    while a.mailbox("mini@a.test", MailboxRole::Junk).await.is_empty() {
        assert!(started.elapsed() < Duration::from_secs(20), "the mail never went to Junk, asked {}", fake.asked());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The move and its log entry are written one after the other: wait for the entry too.
    let entry = loop {
        let log =
            a.smtp.store().spam_log(uwumail_store::SpamLogFilter { limit: 10, ..Default::default() }).await.unwrap();
        if let Some(entry) =
            log.iter().find(|entry| entry.hits.iter().any(|hit| hit.rule == "PARCEL_NUMBER_UNKNOWN")).cloned()
        {
            break entry;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{log:#?} asked {}", fake.asked());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(entry.action, "junk");
    assert_eq!(entry.recipients[0].address, "mini@a.test");

    // DHL is asked once in five seconds at most, so the next one goes to a server of its own.
    let b = spam_test_server(SpamConfig { junk_score: 20.0, greylist_score: 1.0, ..SpamConfig::default() }, None).await;
    let known = with_carriers(&b);
    known.answer(
        "trackingNumber=00340434169999000004",
        200,
        json!({ "shipments": [{ "events": [{ "timestamp": "2027-01-11T20:00:00+01:00", "statusCode": "transit", "description": "Unterwegs" }] }] }),
    );
    let reply = relay_message_from_outside(&b, &fake_dhl("00340434169999000004")).await;
    assert!(reply.starts_with("451"), "{reply}");
    let reply = relay_message_from_outside(&b, &fake_dhl("00340434169999000004")).await;
    assert!(reply.starts_with("250"), "{reply}");
    b.wait_for_mail("mini@a.test", 1).await;
    while known.asked() < 1 {
        assert!(started.elapsed() < Duration::from_secs(20), "DHL was never asked");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(b.mailbox("mini@a.test", MailboxRole::Junk).await.is_empty(), "a known parcel stays put");
}

/// A PayPal receipt shaped like a real one (docs/jmap-receipts.md), for the order `order`.
fn paypal_receipt(from: &str, order: &str) -> String {
    format!(
        "From: PayPal <{from}>\r\nTo: mini@a.test\r\nSubject: =?UTF-8?Q?Beleg_f=C3=BCr_Ihre_Zahlung_an_fainz_Shop?=\r\n\
         Message-ID: <receipt-{order}@paypal.example>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <table><tr><td>Sie haben 26,00&nbsp;\u{20ac} EUR an fainz Shop gezahlt</td></tr></table>\r\n\
         <table><tr><td>H\u{e4}ndler</td><td>fainz Shop<br>paypal@fainz.example</td></tr>\r\n\
         <tr><td>Bestellnummer</td><td>{order}</td></tr></table>\r\n\
         <table><tr><td>Gesamtbetrag</td><td>26,00 \u{20ac} EUR</td></tr></table>\r\n\
         <p>Transaktionscode: 1AB23456CD7890123E</p>\r\n"
    )
}

/// An authenticated PayPal receipt becomes a receipt at delivery and joins the shop's order that
/// comes later; the same receipt from a sender nothing vouches for makes none.
#[tokio::test(flavor = "multi_thread")]
async fn a_receipt_is_noted_at_delivery_and_joins_its_order() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    for domain in ["paypal.example", "t.shopifyemail.com"] {
        a.smtp.dns_cache().pin_txt(domain, "v=spf1 ip4:127.0.0.1 -all").unwrap();
    }
    for name in [
        "_dmarc.paypal.example",
        "_dmarc.t.shopifyemail.com",
        "_dmarc.shopifyemail.com",
        "unsigned.example",
        "_dmarc.unsigned.example",
        "relay.local",
    ] {
        a.smtp.dns_cache().pin_no_txt(name);
    }

    hand_in_from(&a, "service@unsigned.example", &paypal_receipt("service@unsigned.example", "136154FZ")).await;
    a.wait_for_mail("mini@a.test", 1).await;
    assert!(store.receipts(mini, None).await.unwrap().is_empty(), "nothing vouches for the sender");

    hand_in_from(&a, "service@paypal.example", &paypal_receipt("service@paypal.example", "136154FZ")).await;
    let inbox = a.wait_for_mail("mini@a.test", 2).await;
    let receipts = store.receipts(mini, None).await.unwrap();
    assert_eq!(receipts.len(), 1, "{receipts:?}");
    assert_eq!((receipts[0].amount_minor, receipts[0].provider.as_deref()), (2600, Some("paypal")));
    assert_eq!(receipts[0].order_ref.as_deref(), Some("136154FZ"));
    assert!(inbox.iter().any(|mail| receipts[0].email_ids() == [mail.id]));
    assert_eq!(receipts[0].shipment_id, None);

    hand_in_from(&a, "store+1@t.shopifyemail.com", &fixture("shopify-order-confirmed")).await;
    a.wait_for_mail("mini@a.test", 3).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1);
    let receipts = store.receipts(mini, None).await.unwrap();
    assert_eq!(receipts[0].shipment_id, Some(shipments[0].id), "the order found its receipt");
    assert_eq!(shipments[0].receipts.len(), 1);

    // Receipts keep their mail, but never keep the account from going.
    store.delete_account("mini@a.test").await.unwrap();
    assert!(store.account("mini@a.test").await.unwrap().is_none());
}

/// DHL's own announcement in its Christmas layout is a parcel (missed on 23.12.2026), and a shop
/// the person taught („Als Paket erkennen“ with its sender) needs no other sign: its newsletter
/// naming the parcel counts, while the same newsletter from an untaught shop does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_carriers_newsletter_layout_and_a_taught_sender_make_parcels() {
    let a = start("a.test", &["mini"], &[]).await;
    let store = a.smtp.store();
    let mini = store.account("mini@a.test").await.unwrap().unwrap().id;
    for domain in ["dhl.example", "shop.example", "other.example"] {
        a.smtp.dns_cache().pin_txt(domain, "v=spf1 ip4:127.0.0.1 -all").unwrap();
    }
    for name in ["_dmarc.dhl.example", "_dmarc.shop.example", "_dmarc.other.example", "relay.local"] {
        a.smtp.dns_cache().pin_no_txt(name);
    }

    hand_in_from(&a, "paketankuendigung@dhl.example", &fixture("dhl-christmas-announcement")).await;
    a.wait_for_mail("mini@a.test", 1).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert_eq!(shipments.len(), 1, "{shipments:?}");
    assert_eq!(shipments[0].number.as_deref(), Some("00340434161234567890"));
    assert_eq!(shipments[0].merchant.as_deref(), Some("Beispiel Confiserie"));

    let newsletter = |shop: &str, number: &str| {
        format!(
            "From: Shop <news@{shop}>\r\nTo: mini@a.test\r\nSubject: Frohe Weihnachten\r\n\
             Message-ID: <{number}@{shop}>\r\nList-Unsubscribe: <https://{shop}/abmelden>\r\n\r\n\
             20 % Rabatt mit dem Gutschein XMAS!\r\nIhr Paket {number} ist bei DHL.\r\n"
        )
    };
    hand_in_from(&a, "news@other.example", &newsletter("other.example", "00340434161234567803")).await;
    a.wait_for_mail("mini@a.test", 2).await;
    assert_eq!(store.shipments(mini, None).await.unwrap().len(), 1, "an untaught newsletter is no parcel");

    // The person called one such mail a parcel and taught its sender.
    hand_in_from(&a, "news@shop.example", &newsletter("shop.example", "00340434161234567810")).await;
    let mails = a.wait_for_mail("mini@a.test", 3).await;
    let taught = mails.iter().map(|m| m.id).max().unwrap();
    let facts = uwumail_labels::ShipmentFacts {
        carrier: None,
        numbers: Vec::new(),
        tracking_url: None,
        shop_tracking_url: None,
        status: None,
        expected: None,
        merchant: None,
        order_ref: None,
        more_orders: Vec::new(),
        pickup: None,
        confidence: 0.0,
    };
    let asked = store.record_shipment_asked(mini, taught, facts, true, None).await.unwrap();
    assert_eq!(asked.learned_sender.as_deref(), Some("news@shop.example"));
    hand_in_from(&a, "news@shop.example", &newsletter("shop.example", "00340434161234567827")).await;
    a.wait_for_mail("mini@a.test", 4).await;
    let shipments = store.shipments(mini, None).await.unwrap();
    assert!(
        shipments.iter().any(|s| s.number.as_deref() == Some("00340434161234567827")),
        "a taught sender's mail is a parcel: {shipments:?}"
    );
}
