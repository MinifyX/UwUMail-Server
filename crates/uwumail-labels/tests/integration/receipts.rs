//! Receipts by rules (docs/labels.md, "Receipts"): a PayPal receipt shaped like a real one (HTML
//! only, table cells that run together, a cut-off shop name, a split payment), a PayPal refund,
//! Stripe, Klarna, a shop's invoice, and mails that are no receipt. Names, amounts, ids and
//! addresses are made up; the services' hosts are under `.example`.

use uwumail_labels::{Day, Mail, Provider, ReceiptFacts, ReceiptKind, receipt};

use crate::{html_message, message, with_attachment};

fn found(mail: &Mail) -> ReceiptFacts {
    receipt(mail).unwrap_or_else(|| panic!("no receipt in {:?}", mail.subject))
}

fn paypal() -> Mail {
    html_message(
        &[
            "From: PayPal <service@paypal.example>",
            "To: max@example.org",
            "Subject: =?UTF-8?Q?Beleg_f=C3=BCr_Ihre_Zahlung_an_Beispielhandel-Nord...?=",
        ],
        r#"<table><tr><td><p>Max Muster, Sie haben eine Zahlung gesendet.</p></td></tr>
        <tr><td>Sie haben 26,00&nbsp;€ EUR an Beispielhandel-Nord... gezahlt</td></tr></table>
        <table><tr><td><span>Händler</span></td><td><span>Beispielhandel-Nord...</span><br><span>paypal@shop.example</span></td></tr>
        <tr><td>Transaktionsdatum</td><td>12.12.2026</td></tr>
        <tr><td>Bestellnummer</td><td>GEWE0000/GEWA10000000001</td></tr></table>
        <table><tr><td>Sticker-Set</td><td>Menge: 1</td><td>26,00 €</td></tr>
        <tr><td>Zwischensumme</td><td>26,00 € EUR</td></tr>
        <tr><td>Gesamtbetrag</td><td>26,00 € EUR</td></tr></table>
        <p>Beispielhandel-Nord... bezahlt mit</p>
        <table><tr><td>MASTER_CARD Debitkarte ••1234</td><td>16,00 € EUR</td></tr>
        <tr><td>PayPal-Guthaben</td><td>10,00 € EUR</td></tr></table>
        <p>Kreditkartenabrechnung als "PAYPAL *BEISPIELHA"</p>
        <p>Transaktionscode: 1AB23456CD7890123E</p>
        <p>Ihre Zahlung wurde gesendet von max@example.org</p>"#,
    )
}

#[test]
fn paypal_payment() {
    let facts = found(&paypal());
    assert_eq!(facts.kind, ReceiptKind::Payment);
    assert_eq!((facts.amount_minor, facts.currency), (2600, "EUR"), "the total, not a part of a split payment");
    assert_eq!(facts.provider, Some(Provider::PayPal));
    assert_eq!(facts.payee.as_deref(), Some("Beispielhandel-Nord"), "without the cut-off's dots");
    assert_eq!(facts.payee_address.as_deref(), Some("paypal@shop.example"));
    assert_eq!(facts.method.as_deref(), Some("Mastercard ••1234 + PayPal-Guthaben"));
    assert_eq!(facts.transaction_id.as_deref(), Some("1AB23456CD7890123E"));
    assert_eq!(facts.order_ref.as_deref(), Some("GEWE0000/GEWA10000000001"));
    assert_eq!(facts.invoice_ref, None);
    assert_eq!(facts.date, Some(Day::On { year: Some(2026), month: 12, day: 12 }));
}

#[test]
fn paypal_needs_authentication() {
    let mut mail = paypal();
    mail.from_trusted = false;
    assert_eq!(receipt(&mail), None, "anyone can write a PayPal receipt");
    let mut lookalike = paypal();
    lookalike.from = "service@paypal-service.example".into();
    assert_eq!(found(&lookalike).provider, None, "only PayPal's own domains are PayPal");
}

#[test]
fn paypal_plain_balance_and_refund() {
    let balance = message(
        &["From: PayPal <service@paypal.example>", "Subject: Beleg für Ihre Zahlung an Kiosk am Eck"],
        "Sie haben eine Zahlung über 4,50 € EUR an Kiosk am Eck gesendet.\nTransaktionsdatum: 3. Dezember 2026\nTransaktionscode: 9ZY87654XW3210987",
    );
    let facts = found(&balance);
    assert_eq!((facts.amount_minor, facts.payee.as_deref()), (450, Some("Kiosk am Eck")));
    assert_eq!(facts.method.as_deref(), Some("PayPal"), "PayPal when the mail names no other way");
    assert_eq!(facts.date, Some(Day::On { year: Some(2026), month: 12, day: 3 }));

    let refund = message(
        &["From: PayPal <service@paypal.example>", "Subject: Rückzahlung von Beispielhandel-Nord"],
        "Beispielhandel-Nord hat Ihnen eine Rückzahlung über 12,00 € EUR gesendet.\nTransaktionscode: 5QR12345ST6789012",
    );
    let facts = found(&refund);
    assert_eq!(facts.kind, ReceiptKind::Refund);
    assert_eq!(facts.amount_minor, -1200, "money back counts against the total");
}

#[test]
fn stripe_receipt() {
    let mail = message(
        &[
            "From: Beispiel Studio <receipts+acct_1abc@stripe.example>",
            "Subject: Your receipt from Beispiel Studio #1234-5678",
        ],
        "Receipt from Beispiel Studio\nAmount paid $49.00\nDate paid Dec 10, 2026\nPayment method Visa - 4242\nReceipt #1234-5678",
    );
    let facts = found(&mail);
    assert_eq!((facts.kind, facts.provider), (ReceiptKind::Payment, Some(Provider::Stripe)));
    assert_eq!((facts.amount_minor, facts.currency), (4900, "USD"));
    assert_eq!(facts.payee.as_deref(), Some("Beispiel Studio"));
    assert_eq!(facts.method.as_deref(), Some("Visa ••4242"));
    assert_eq!(facts.transaction_id.as_deref(), Some("1234-5678"));
    assert_eq!(facts.date, Some(Day::On { year: Some(2026), month: 12, day: 10 }));
}

#[test]
fn klarna_purchase() {
    let mail = message(
        &["From: Klarna <noreply@klarna.example>", "Subject: Dein Einkauf bei Beispiel Mode - Bestätigung"],
        "Danke für deinen Einkauf bei Beispiel Mode.\nBestellnummer: BM-204811\nGesamtbetrag: 89,90 €\nZahlungsart: Rechnungskauf, zahlbar in 30 Tagen",
    );
    let facts = found(&mail);
    assert_eq!(facts.provider, Some(Provider::Klarna));
    assert_eq!((facts.amount_minor, facts.payee.as_deref()), (8990, Some("Beispiel Mode")));
    assert_eq!(facts.order_ref.as_deref(), Some("BM-204811"));
    assert_eq!(facts.method.as_deref(), Some("Rechnung"));
}

#[test]
fn shop_invoice() {
    let mail = with_attachment(
        &["From: Beispiel Hosting <buchhaltung@hosting.example>", "Subject: Ihre Rechnung RE-2026-0412"],
        "Guten Tag,\n\nanbei Ihre Rechnung.\nRechnungsnummer: RE-2026-0412\nRechnungsdatum: 01.12.2026\nRechnungsbetrag: 1.249,00 €\nDer Betrag wird per Lastschrift eingezogen.",
        "application/pdf",
        "Rechnung_RE-2026-0412.pdf",
    );
    let facts = found(&mail);
    assert_eq!(facts.kind, ReceiptKind::Invoice);
    assert_eq!((facts.amount_minor, facts.currency), (124900, "EUR"));
    assert_eq!(facts.payee.as_deref(), Some("Beispiel Hosting"));
    assert_eq!(facts.invoice_ref.as_deref(), Some("RE-2026-0412"));
    assert_eq!(facts.provider, None);
    assert_eq!(facts.date, Some(Day::On { year: Some(2026), month: 12, day: 1 }));
}

#[test]
fn no_receipts() {
    let cases = [
        // Money the person got.
        message(
            &["From: PayPal <service@paypal.example>", "Subject: Sie haben eine Zahlung erhalten"],
            "Leni Beispiel hat Ihnen 20,00 € EUR gesendet.\nGesamtbetrag 20,00 € EUR",
        ),
        // PayPal's other mail.
        message(
            &["From: PayPal <service@paypal.example>", "Subject: Neue Anmeldung bei Ihrem Konto"],
            "Wir haben eine neue Anmeldung bemerkt.",
        ),
        // A reminder of a bill already known.
        message(
            &[
                "From: Beispiel Hosting <buchhaltung@hosting.example>",
                "Subject: Zahlungserinnerung Rechnung RE-2026-0412",
            ],
            "Rechnungsbetrag: 1.249,00 €",
        ),
        // An invoice word without a labelled total.
        message(
            &["From: Beispiel Hosting <buchhaltung@hosting.example>", "Subject: Ihre Rechnung ist online"],
            "Ihre Rechnung steht im Kundenbereich bereit.",
        ),
        // A newsletter about a payment option.
        message(
            &[
                "From: Beispiel Mode <news@mode.example>",
                "Subject: Jetzt mit Klarna auf Rechnung kaufen",
                "List-Unsubscribe: <https://mode.example/u>",
            ],
            "Sale: Mäntel ab 49,99 € statt 89,99 €, Schuhe -30 %, Rabatt bis Sonntag. Gesamtbetrag erst in 30 Tagen zahlen.",
        ),
    ];
    for mail in &cases {
        assert_eq!(receipt(mail), None, "{:?}", mail.subject);
    }
}

/// No mail of the corpus that is not an invoice becomes a receipt.
#[test]
fn corpus_receipts_are_invoices() {
    for case in crate::corpus::synthetic() {
        if let Some(facts) = receipt(&case.mail) {
            eprintln!("{}: {:?} {} {:?}", case.id, facts.kind, facts.amount_minor, facts.payee);
            assert!(
                case.truth.contains(&uwumail_labels::Base::Invoice),
                "{} is no invoice but a receipt: {facts:?}",
                case.id
            );
        }
    }
}
