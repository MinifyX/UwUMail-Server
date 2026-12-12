//! A receipt a mail is (docs/labels.md, "Receipts"): a payment by PayPal, Stripe or Klarna, a
//! shop's invoice, or a refund, with amount, payee, payment method, transaction id, order and
//! invoice number and day, by rules, without I/O.
//!
//! Only from authenticated senders (the same rule as shipments and codes): anyone can write
//! "Zahlungsbeleg" into a subject. Rather no receipt than a wrong amount: an amount counts only
//! right after a word such as „Gesamtbetrag“, never the first price in a mail.

use crate::detect::{amount_at, date};
use crate::facts::Facts;
use crate::mail::Mail;
use crate::shipment::{Day, MAX_NAME_CHARS, MAX_REF_CHARS, amazon_order, merchant_of, parse_date, window};
use crate::text::{boundary, find_any, fold};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptKind {
    /// Money paid: a payment service's receipt or a shop's payment confirmation.
    Payment,
    /// A bill, paid or still to be paid.
    Invoice,
    /// Money back; its amount is negative.
    Refund,
}

impl ReceiptKind {
    pub fn id(self) -> &'static str {
        match self {
            ReceiptKind::Payment => "payment",
            ReceiptKind::Invoice => "invoice",
            ReceiptKind::Refund => "refund",
        }
    }
}

/// A payment service that writes receipts for others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    PayPal,
    Stripe,
    Klarna,
}

impl Provider {
    pub fn id(self) -> &'static str {
        match self {
            Provider::PayPal => "paypal",
            Provider::Stripe => "stripe",
            Provider::Klarna => "klarna",
        }
    }

    /// The service whose own host this is: one of its domains or under one, so `paypal.evil.example`
    /// and `paypal-service.com` are not. `<name>.example` (RFC 2606) stands in for it in tests.
    pub fn of_host(host: &str) -> Option<Provider> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let under = |domain: &str| host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
        PROVIDER_DOMAINS
            .iter()
            .find(|(domain, _)| {
                under(domain) || domain.split('.').next().is_some_and(|name| under(&format!("{name}.example")))
            })
            .map(|(_, provider)| *provider)
    }
}

const PROVIDER_DOMAINS: &[(&str, Provider)] = &[
    ("paypal.com", Provider::PayPal),
    ("paypal.de", Provider::PayPal),
    ("paypal.at", Provider::PayPal),
    ("paypal.ch", Provider::PayPal),
    ("paypal.co.uk", Provider::PayPal),
    ("paypal.fr", Provider::PayPal),
    ("paypal.it", Provider::PayPal),
    ("paypal.es", Provider::PayPal),
    ("paypal.nl", Provider::PayPal),
    ("stripe.com", Provider::Stripe),
    ("klarna.com", Provider::Klarna),
    ("klarna.de", Provider::Klarna),
    ("klarna.at", Provider::Klarna),
];

#[derive(Debug, Clone, PartialEq)]
pub struct ReceiptFacts {
    pub kind: ReceiptKind,
    /// In the currency's minor unit (cents); negative for a refund.
    pub amount_minor: i64,
    /// ISO 4217: `EUR`, `USD`, `GBP`, `CHF`.
    pub currency: &'static str,
    /// Who was paid, as the mail names them (a cut-off name without its „…“).
    pub payee: Option<String>,
    /// The payee's mail address, when the payment service names it: the shop to match orders by.
    pub payee_address: Option<String>,
    pub provider: Option<Provider>,
    /// How it was paid: „PayPal-Guthaben“, „Mastercard ••1234 + PayPal-Guthaben“, „Lastschrift“.
    pub method: Option<String>,
    /// In capitals.
    pub transaction_id: Option<String>,
    pub order_ref: Option<String>,
    pub invoice_ref: Option<String>,
    /// The day of the payment or the invoice; without one the mail's own date stands.
    pub date: Option<Day>,
}

/// The receipt `mail` is, if any.
pub fn receipt(mail: &Mail) -> Option<ReceiptFacts> {
    if !mail.from_trusted {
        return None;
    }
    let subject = fold(&mail.subject);
    let text = fold(&mail.text);
    let facts = Facts::of_folded(mail, &subject, &text);
    // A shop's advertising with prices.
    if facts.mass_mail() && facts.sales.len() >= 2 {
        return None;
    }
    let provider = Provider::of_host(mail.from_domain());
    let both = format!("{subject} {text}");
    // Money the person got, a reminder of a bill already known, a quote: no receipt of their own.
    if find_any(&both, NOT_RECEIPT_WORDS).is_some() || find_any(&subject, NOT_RECEIPT_SUBJECT_WORDS).is_some() {
        return None;
    }
    let refund = find_any(&subject, REFUND_WORDS).is_some();
    let invoice_pdf = mail.attachments.iter().any(|attachment| {
        let name = fold(&attachment.name);
        name.ends_with(".pdf") && find_any(&name, INVOICE_WORDS).is_some()
    });
    let kind = if refund {
        ReceiptKind::Refund
    } else if provider.is_some() || find_any(&subject, PAYMENT_WORDS).is_some() {
        ReceiptKind::Payment
    } else if find_any(&subject, INVOICE_WORDS).is_some() || invoice_pdf {
        ReceiptKind::Invoice
    } else {
        return None;
    };
    // A payment service's other mail (security notices, new terms) names no amount after a total.
    let (amount_minor, currency) = labelled(&text, AMOUNT_LABELS, 40, amount_in)?;

    let payee = match provider {
        Some(Provider::Stripe) => phrase(&mail.subject, PAYEE_PHRASES).or_else(|| name(&mail.from_name)),
        Some(_) => phrase(&mail.subject, PAYEE_PHRASES),
        None => merchant_of(mail),
    };
    let payee_address = provider.and_then(|_| payee_address(&text, mail));
    let method = method(&text).or_else(|| match provider {
        Some(Provider::PayPal) => Some("PayPal".to_owned()),
        Some(Provider::Klarna) => Some("Klarna".to_owned()),
        _ => None,
    });
    Some(ReceiptFacts {
        kind,
        amount_minor: if kind == ReceiptKind::Refund { -amount_minor } else { amount_minor },
        currency,
        payee,
        payee_address,
        provider,
        method,
        transaction_id: labelled(&text, TRANSACTION_LABELS, 60, |rest| reference(rest, 6)),
        order_ref: labelled(&text, ORDER_LABELS, 60, |rest| reference(rest, 4))
            .or_else(|| amazon_order(&subject))
            .or_else(|| amazon_order(&text)),
        invoice_ref: labelled(&text, INVOICE_LABELS, 60, |rest| reference(rest, 3)),
        date: labelled(&text, DATE_LABELS, 40, |rest| date(rest).and_then(|written| parse_date(&written, rest))),
    })
}

/// Words in a subject that make it a receipt for money paid.
const PAYMENT_WORDS: &[&str] = &[
    "zahlungsbeleg",
    "beleg für",
    "quittung",
    "zahlungsbestätigung",
    "zahlungseingang",
    "kaufbeleg",
    "kassenbon",
    "receipt",
    "payment confirmation",
    "payment received",
    "zahlung ist eingegangen",
    "you paid",
    "buchungsbestätigung",
    "booking confirm",
    "abo wurde verlängert",
    "subscription renewed",
];
/// Words in a subject or an attachment's name that make it an invoice.
const INVOICE_WORDS: &[&str] = &["rechnung", "invoice", "faktura", "abrechnung", "your bill", "bill is ready"];
/// Words in a subject that make it a refund.
const REFUND_WORDS: &[&str] = &["rückzahlung", "erstattung", "rückerstattung", "gutschrift", "refund", "credit note"];
/// Money the person received, and requests to pay.
const NOT_RECEIPT_WORDS: &[&str] = &[
    "zahlung erhalten",
    "geld erhalten",
    "you've got money",
    "you received a payment",
    "sie haben eine zahlung erhalten",
    "zahlung angefordert",
    "zahlungsaufforderung",
    "requested a payment",
];
const NOT_RECEIPT_SUBJECT_WORDS: &[&str] =
    &["mahnung", "zahlungserinnerung", "payment reminder", "overdue", "angebot", "quote", "fehlgeschlagen", "failed"];

/// Words right before the amount, the surest first: the total, never a subtotal or a part.
const AMOUNT_LABELS: &[&str] = &[
    "gesamtbetrag",
    "rechnungsbetrag",
    "gesamtsumme",
    "endbetrag",
    "bezahlter betrag",
    "amount paid",
    "total paid",
    "zu zahlen",
    "total charged",
    "amount charged",
    "we charged",
    "gutschriftsbetrag",
    "nachzahlung",
    "rechnung über",
    "restbetrag von",
    "refunded",
    "rückzahlung über",
    "erstattung über",
    "refund of",
    "zahlung über",
    "payment of",
    "sie haben",
    "du hast",
    "you sent",
    "you paid",
    "total",
    "summe",
    "gesamt",
    "betrag",
    "amount",
];
const TRANSACTION_LABELS: &[&str] = &[
    "transaktionscode",
    "transaktions-id",
    "transaktionsnummer",
    "transaction id",
    "zahlungs-id",
    "quittungsnummer",
    "quittung #",
    "belegnummer",
    "receipt #",
    "receipt number",
    "beleg-nr",
];
const ORDER_LABELS: &[&str] = &[
    "bestellnummer",
    "bestell-nr",
    "bestellnr",
    "auftragsnummer",
    "auftrags-nr",
    "order number",
    "order no",
    "order id",
    "order #",
    "bestellung nr",
    "bestellung #",
];
const INVOICE_LABELS: &[&str] =
    &["rechnungsnummer", "rechnungs-nr", "rechnungsnr", "rechnung nr", "invoice number", "invoice no", "invoice #"];
const DATE_LABELS: &[&str] = &[
    "transaktionsdatum",
    "zahlungsdatum",
    "bezahlt am",
    "date paid",
    "payment date",
    "rechnungsdatum",
    "invoice date",
    "kaufdatum",
    "datum",
    "date",
];
/// Phrases in a payment service's subject before the payee, ASCII lower case.
const PAYEE_PHRASES: &[&str] = &[
    "zahlung an ",
    "payment to ",
    "receipt from ",
    "quittung von ",
    "einkauf bei ",
    "bestellung bei ",
    "kauf bei ",
    "purchase at ",
    "purchase from ",
];

/// The first value `read` finds right after one of `labels` in folded `text`, within `chars`
/// characters; the labels are tried in order, each where it starts a word (cells of an HTML table
/// run together in the text: „Gesamtbetrag26,00 €“).
fn labelled<T>(text: &str, labels: &[&str], chars: usize, read: impl Fn(&str) -> Option<T>) -> Option<T> {
    labels.iter().find_map(|label| {
        text.match_indices(label).take(5).find_map(|(at, _)| {
            if !boundary(text[..at].chars().next_back()) {
                return None;
            }
            let rest = text[at + label.len()..].trim_start_matches([':', ' ', '#']);
            read(window(rest, 0, chars))
        })
    })
}

/// The first amount in `text` in minor units, with its currency.
fn amount_in(text: &str) -> Option<(i64, &'static str)> {
    let (written, _) = amount_at(text)?;
    let digits: String = written.chars().filter(char::is_ascii_digit).collect();
    let minor = digits.parse::<i64>().ok().filter(|minor| *minor > 0)?;
    let lower = written.to_lowercase();
    let currency = if lower.contains('€') || lower.contains("eur") {
        "EUR"
    } else if lower.contains('$') || lower.contains("usd") {
        "USD"
    } else if lower.contains('£') || lower.contains("gbp") {
        "GBP"
    } else if lower.contains("chf") {
        "CHF"
    } else {
        return None;
    };
    Some((minor, currency))
}

/// A number such as a transaction code at the start of `rest`: letters, digits, `-`, `_` and `/`,
/// with at least three digits, in capitals.
fn reference(rest: &str, min: usize) -> Option<String> {
    let candidate: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/'))
        .take(MAX_REF_CHARS + 1)
        .collect();
    let candidate = candidate.trim_matches(['-', '/']);
    // Not a word such as „bitte“ after an empty cell.
    let letters = candidate.split(|c: char| !c.is_ascii_alphabetic()).map(str::len).max().unwrap_or(0);
    ((min..=MAX_REF_CHARS).contains(&candidate.len())
        && candidate.bytes().filter(u8::is_ascii_digit).count() >= 3
        && letters < 8)
        .then(|| candidate.to_ascii_uppercase())
}

/// A name as written, without a cut-off's „…“, at most [`MAX_NAME_CHARS`].
fn name(written: &str) -> Option<String> {
    let name = written.trim().trim_end_matches("...").trim_end_matches('…').trim();
    let name: String = name.chars().take(MAX_NAME_CHARS).collect();
    (!name.is_empty()).then_some(name)
}

/// The words after one of `phrases` in `subject`, up to a number sign or a dash between words.
fn phrase(subject: &str, phrases: &[&str]) -> Option<String> {
    // ASCII lower case keeps every byte where it was.
    let lower = subject.to_ascii_lowercase();
    let (_, at) = find_any(&lower, phrases)?;
    let start = at + phrases.iter().find(|phrase| lower[at..].starts_with(**phrase))?.len();
    let rest = &subject[start..];
    let end = [" #", " - ", " – ", " (", " | "].iter().filter_map(|stop| rest.find(stop)).min().unwrap_or(rest.len());
    name(&rest[..end])
}

/// The payee's mail address: the first address after „Händler“ or „Merchant“ that is not the
/// person's own.
fn payee_address(text: &str, mail: &Mail) -> Option<String> {
    labelled(text, &["händler", "merchant", "empfänger", "zahlungsempfänger"], 150, |rest| {
        rest.split(|c: char| c.is_whitespace() || "<>()[];,\"'".contains(c))
            .filter_map(|word| {
                let (local, host) = word.split_once('@')?;
                let host = host.trim_end_matches('.');
                (!local.is_empty() && host.contains('.') && !host.contains('@')).then(|| format!("{local}@{host}"))
            })
            .find(|address| !mail.to.contains(address))
    })
}

/// Ways to pay, folded, with the name shown; a card's own.
const METHODS: &[(&str, &str)] = &[
    ("paypal-guthaben", "PayPal-Guthaben"),
    ("paypal balance", "PayPal-Guthaben"),
    ("lastschrift", "Lastschrift"),
    ("bankkonto", "Bankkonto"),
    ("bank account", "Bankkonto"),
    ("überweisung", "Überweisung"),
    ("sofortüberweisung", "Sofortüberweisung"),
    ("apple pay", "Apple Pay"),
    ("google pay", "Google Pay"),
    ("klarna", "Klarna"),
    ("rechnungskauf", "Rechnung"),
];
const CARDS: &[(&str, &str)] = &[
    ("master_card", "Mastercard"),
    ("mastercard", "Mastercard"),
    ("visa", "Visa"),
    ("american express", "American Express"),
    ("amex", "American Express"),
    ("maestro", "Maestro"),
    ("debitkarte", "Debitkarte"),
    ("debit card", "Debitkarte"),
    ("kreditkarte", "Kreditkarte"),
    ("credit card", "Kreditkarte"),
];
const METHOD_LABELS: &[&str] = &[
    "bezahlt mit",
    "paid with",
    "zahlungsmethode",
    "zahlungsart",
    "payment method",
    "zahlungsquelle",
    "funding source",
];
/// Where a list of ways to pay ends: PayPal's line about the card statement names „Kreditkarte“.
const METHOD_ENDS: &[&str] = &["kreditkartenabrechnung", "abrechnung als", "statement as", "transaktionscode"];

/// How it was paid, after „bezahlt mit“: every way in order, a card with its last four digits.
fn method(text: &str) -> Option<String> {
    labelled(text, METHOD_LABELS, 200, |rest| {
        let rest = find_any(rest, METHOD_ENDS).map_or(rest, |(_, end)| &rest[..end]);
        let mut found: Vec<(usize, String)> = Vec::new();
        let mut card_at: Option<usize> = None;
        for (word, shown) in CARDS {
            if let Some(at) = word_at(rest, word) {
                // One card is often named twice, „MASTER_CARD Debitkarte“: the first name stands.
                if card_at.is_none_or(|known| at < known) {
                    card_at = Some(at);
                    found.retain(|(_, known)| !CARDS.iter().any(|(_, card)| card == known));
                    let digits = last_four(window(rest, at, 40));
                    found.push((at, digits.map_or_else(|| (*shown).to_owned(), |d| format!("{shown} ••{d}"))));
                }
            }
        }
        for (word, shown) in METHODS {
            if let Some(at) = word_at(rest, word)
                && !found.iter().any(|(_, known)| known == shown)
            {
                found.push((at, (*shown).to_owned()));
            }
        }
        found.sort_by_key(|(at, _)| *at);
        (!found.is_empty()).then(|| found.into_iter().map(|(_, shown)| shown).collect::<Vec<_>>().join(" + "))
    })
}

/// Where `word` starts a word in `text`.
fn word_at(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word).map(|(at, _)| at).find(|at| boundary(text[..*at].chars().next_back()))
}

/// A card's last four digits in `text`: after „••“ or „**“ (table cells can run on into the next
/// amount, „••123416,00 €“), else the first run of exactly four digits („Visa - 4242“).
fn last_four(text: &str) -> Option<String> {
    let digits = |rest: &str| rest.chars().take_while(char::is_ascii_digit).collect::<String>();
    if let Some(at) = text.find(['•', '*']) {
        let run = digits(text[at..].trim_start_matches(['•', '*', ' ']));
        if run.len() >= 4 {
            return Some(run[..4].to_owned());
        }
    }
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_digit() {
            let start = at;
            while at < bytes.len() && bytes[at].is_ascii_digit() {
                at += 1;
            }
            // Not an amount's „16,00“.
            let before = text[..start].chars().next_back();
            if at - start == 4 && !matches!(before, Some(',' | '.')) && bytes.get(at).is_none_or(|b| !b".,".contains(b))
            {
                return Some(text[start..at].to_owned());
            }
        } else {
            at += 1;
        }
    }
    None
}
