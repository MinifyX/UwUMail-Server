//! A shipment a mail tells of (docs/labels.md, "Shipments"): carrier, tracking numbers, status,
//! expected day, shop, order number and pickup place, by rules, without I/O. Links are read, never
//! opened: a redirect that names its target in the link is followed in the text of the link only.
//!
//! Rather no shipment than a wrong one: a number alone counts only beside a carrier and a shipping
//! word, a tracking link only on a carrier's own host.

use crate::detect::{ORDER_SUBJECT_WORDS, SHIPPING_WORDS, carrier_in, date, own_number, time, tracking};
use crate::facts::Facts;
use crate::mail::Mail;
use crate::text::{find_any, fold, has_word, words};

/// Tracking numbers of one mail that are kept, at most.
pub const MAX_NUMBERS: usize = 10;
/// Characters of an order number, a shop's name and a pickup place's name, at most.
pub const MAX_REF_CHARS: usize = 40;
pub const MAX_NAME_CHARS: usize = 100;
/// Characters after a word such as „voraussichtlich“ that are looked at for a day and times.
const WINDOW_CHARS: usize = 160;
/// Redirects in a link that are followed, at most.
const MAX_REDIRECTS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Carrier {
    Dhl,
    DeutschePost,
    Dpd,
    Hermes,
    Gls,
    Ups,
    AmazonLogistics,
    Fedex,
    /// Another carrier, by its name if known.
    Other(String),
}

impl Carrier {
    /// The id in JMAP (docs/jmap-shipments.md): lower camelCase.
    pub fn id(&self) -> &'static str {
        match self {
            Carrier::Dhl => "dhl",
            Carrier::DeutschePost => "deutschePost",
            Carrier::Dpd => "dpd",
            Carrier::Hermes => "hermes",
            Carrier::Gls => "gls",
            Carrier::Ups => "ups",
            Carrier::AmazonLogistics => "amazonLogistics",
            Carrier::Fedex => "fedex",
            Carrier::Other(_) => "other",
        }
    }

    /// The carrier of an id; `None` for an id that is none of [`Carrier::id`].
    pub fn from_id(id: &str) -> Option<Carrier> {
        Some(match id {
            "dhl" => Carrier::Dhl,
            "deutschePost" => Carrier::DeutschePost,
            "dpd" => Carrier::Dpd,
            "hermes" => Carrier::Hermes,
            "gls" => Carrier::Gls,
            "ups" => Carrier::Ups,
            "amazonLogistics" => Carrier::AmazonLogistics,
            "fedex" => Carrier::Fedex,
            "other" => Carrier::Other(String::new()),
            _ => return None,
        })
    }

    /// The carrier [`crate::Facts`] names (`"DHL"`, `"Deutsche Post"` …).
    fn from_name(name: &str) -> Carrier {
        match name {
            "DHL" => Carrier::Dhl,
            "Deutsche Post" => Carrier::DeutschePost,
            "DPD" => Carrier::Dpd,
            "Hermes" => Carrier::Hermes,
            "GLS" => Carrier::Gls,
            "UPS" => Carrier::Ups,
            "Amazon" => Carrier::AmazonLogistics,
            "FedEx" => Carrier::Fedex,
            other => Carrier::Other(other.to_owned()),
        }
    }

    /// The carrier whose own host this is: the host is one of the carrier's registrable domains
    /// (`dhl.de`) or under one (`nolp.dhl.de`), so `dhl.evil.example` and `hermes.com` are not.
    pub fn of_host(host: &str) -> Option<Carrier> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty()
            || !host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        {
            return None;
        }
        let under = |domain: &str| host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
        CARRIER_DOMAINS
            .iter()
            .find(|(domain, _)| {
                // `.example` is reserved (RFC 2606) and never registrable: `dhl.example` stands in
                // for `dhl.de` in tests.
                under(domain) || domain.split('.').next().is_some_and(|name| under(&format!("{name}.example")))
            })
            .and_then(|(_, id)| Carrier::from_id(id))
    }

    /// The carrier's public tracking page for a number, `None` for [`Carrier::Other`] and a number
    /// that is not letters and digits.
    pub fn tracking_url(&self, number: &str) -> Option<String> {
        if number.is_empty() || !number.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return None;
        }
        let page = match self {
            Carrier::Dhl => "https://www.dhl.de/de/privatkunden/pakete-empfangen/verfolgen.html?piececode=",
            Carrier::DeutschePost => "https://www.deutschepost.de/de/s/sendungsverfolgung.html?piececode=",
            Carrier::Dpd => "https://tracking.dpd.de/status/de_DE/parcel/",
            Carrier::Hermes => "https://www.myhermes.de/empfangen/sendungsverfolgung/sendungsinformation#",
            Carrier::Gls => "https://gls-group.eu/DE/de/paketverfolgung?match=",
            Carrier::Ups => "https://www.ups.com/track?tracknum=",
            Carrier::AmazonLogistics => "https://track.amazon.de/tracking/",
            Carrier::Fedex => "https://www.fedex.com/fedextrack/?trknbr=",
            Carrier::Other(_) => return None,
        };
        Some(format!("{page}{number}"))
    }
}

/// The carriers' own registrable domains, by [`Carrier::from_id`].
const CARRIER_DOMAINS: &[(&str, &str)] = &[
    ("dhl.de", "dhl"),
    ("dhl.com", "dhl"),
    ("dhl.at", "dhl"),
    ("dhl.ch", "dhl"),
    ("dhl.nl", "dhl"),
    ("dhl.be", "dhl"),
    ("dhl.fr", "dhl"),
    ("dhl.it", "dhl"),
    ("dhl.es", "dhl"),
    ("dhl.pl", "dhl"),
    ("dhl.co.uk", "dhl"),
    ("deutschepost.de", "deutschePost"),
    ("deutschepost.com", "deutschePost"),
    ("deutsche-post.de", "deutschePost"),
    ("dpd.de", "dpd"),
    ("dpd.com", "dpd"),
    ("dpd.at", "dpd"),
    ("dpd.ch", "dpd"),
    ("dpd.nl", "dpd"),
    ("dpd.be", "dpd"),
    ("dpd.fr", "dpd"),
    ("dpd.pl", "dpd"),
    ("dpd.co.uk", "dpd"),
    ("dpdgroup.com", "dpd"),
    ("myhermes.de", "hermes"),
    ("myhermes.at", "hermes"),
    ("hermesworld.com", "hermes"),
    ("gls-pakete.de", "gls"),
    ("gls-group.eu", "gls"),
    ("gls-group.com", "gls"),
    ("gls-germany.com", "gls"),
    ("gls-austria.com", "gls"),
    ("ups.com", "ups"),
    ("amazon.de", "amazonLogistics"),
    ("amazon.com", "amazonLogistics"),
    ("amazon.at", "amazonLogistics"),
    ("amazon.co.uk", "amazonLogistics"),
    ("amazon.fr", "amazonLogistics"),
    ("amazon.it", "amazonLogistics"),
    ("amazon.es", "amazonLogistics"),
    ("amazon.nl", "amazonLogistics"),
    ("amazon.pl", "amazonLogistics"),
    ("amazon.se", "amazonLogistics"),
    ("amazon.com.be", "amazonLogistics"),
    ("fedex.com", "fedex"),
];

/// Where a shipment is. Forward is the order here, see [`ShipmentStatus::moves_to`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ShipmentStatus {
    Ordered,
    Shipped,
    InTransit,
    OutForDelivery,
    Delivered,
    ReadyForPickup,
    DeliveryFailed,
    Returned,
    Cancelled,
}

impl ShipmentStatus {
    pub const ALL: [ShipmentStatus; 9] = [
        ShipmentStatus::Ordered,
        ShipmentStatus::Shipped,
        ShipmentStatus::InTransit,
        ShipmentStatus::OutForDelivery,
        ShipmentStatus::Delivered,
        ShipmentStatus::ReadyForPickup,
        ShipmentStatus::DeliveryFailed,
        ShipmentStatus::Returned,
        ShipmentStatus::Cancelled,
    ];

    /// The id in JMAP: camelCase.
    pub fn id(self) -> &'static str {
        match self {
            ShipmentStatus::Ordered => "ordered",
            ShipmentStatus::Shipped => "shipped",
            ShipmentStatus::InTransit => "inTransit",
            ShipmentStatus::OutForDelivery => "outForDelivery",
            ShipmentStatus::Delivered => "delivered",
            ShipmentStatus::ReadyForPickup => "readyForPickup",
            ShipmentStatus::DeliveryFailed => "deliveryFailed",
            ShipmentStatus::Returned => "returned",
            ShipmentStatus::Cancelled => "cancelled",
        }
    }

    pub fn from_id(id: &str) -> Option<ShipmentStatus> {
        ShipmentStatus::ALL.into_iter().find(|status| status.id() == id)
    }

    /// Delivered, returned or cancelled: nothing more is coming.
    pub fn is_done(self) -> bool {
        matches!(self, ShipmentStatus::Delivered | ShipmentStatus::Returned | ShipmentStatus::Cancelled)
    }

    /// Whether a shipment at `self` takes `next` as its status: only forward, except that a failed
    /// delivery, a return and a cancellation always count, a failed delivery is tried again (and then
    /// delivered), and a shipment ready for pickup is then picked up (delivered).
    pub fn moves_to(self, next: ShipmentStatus) -> bool {
        next != self
            && (next > self
                || matches!(
                    next,
                    ShipmentStatus::DeliveryFailed | ShipmentStatus::Returned | ShipmentStatus::Cancelled
                )
                || (self == ShipmentStatus::DeliveryFailed && next != ShipmentStatus::Ordered)
                || (self == ShipmentStatus::ReadyForPickup && next == ShipmentStatus::Delivered))
    }
}

/// A day as a mail names it: a date (the year if written) or days after the mail's own `Date`
/// (`heute` 0, `morgen` 1). The caller knows the mail's date and the person's time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    On { year: Option<i32>, month: u32, day: u32 },
    InDays(u32),
}

/// When a shipment is expected: a day, with a time window (hour, minute) if the mail names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateWindow {
    pub day: Day,
    pub from: Option<(u32, u32)>,
    pub to: Option<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickupKind {
    Packstation,
    PostOffice,
    ParcelShop,
    AccessPoint,
}

impl PickupKind {
    pub fn id(self) -> &'static str {
        match self {
            PickupKind::Packstation => "packstation",
            PickupKind::PostOffice => "postOffice",
            PickupKind::ParcelShop => "parcelShop",
            PickupKind::AccessPoint => "accessPoint",
        }
    }
}

/// Where a shipment waits to be picked up, and until when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pickup {
    pub kind: PickupKind,
    pub name: Option<String>,
    pub address: Option<String>,
    pub until: Option<Day>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ShipmentFacts {
    pub carrier: Option<Carrier>,
    /// In capitals; one mail can name several shipments of one carrier.
    pub numbers: Vec<String>,
    pub tracking_url: Option<String>,
    /// The shop's own tracking page, from authenticated mail only and on the From address's
    /// domain, without tracking parameters. Only read, never opened.
    pub shop_tracking_url: Option<String>,
    pub status: Option<ShipmentStatus>,
    pub expected: Option<DateWindow>,
    pub merchant: Option<String>,
    pub order_ref: Option<String>,
    /// Other Amazon orders the mail names: one parcel can carry several (the shipment of one order,
    /// the items of another).
    pub more_orders: Vec<String>,
    pub pickup: Option<Pickup>,
    pub confidence: f32,
}

/// The shipment `mail` tells of, if any.
pub fn shipment(mail: &Mail) -> Option<ShipmentFacts> {
    let subject = fold(&mail.subject);
    let text = fold(&mail.text);
    let facts = Facts::of_folded(mail, &subject, &text);
    shipment_of(mail, &subject, &text, &facts, false, false)
}

/// The shipment in a mail the person says is about a parcel („Als Paket erkennen“): read as
/// [`shipment`] does, but without asking whether it is shipping mail at all (newsletter, sender, a
/// number without a second sign). Sure (0.8) once it has a number or an order; without either,
/// what it found for the person to fill in (the shop at least).
pub fn shipment_asked(mail: &Mail) -> ShipmentFacts {
    let subject = fold(&mail.subject);
    let text = fold(&mail.text);
    let facts = Facts::of_folded(mail, &subject, &text);
    shipment_of(mail, &subject, &text, &facts, true, false).unwrap_or_else(|| ShipmentFacts {
        carrier: carrier_in(mail, &subject, &text).filter(|name| *name != "Amazon").map(Carrier::from_name),
        numbers: Vec::new(),
        tracking_url: None,
        shop_tracking_url: None,
        status: None,
        expected: None,
        merchant: merchant_of(mail).or_else(|| shop_in_subject(&mail.subject)),
        order_ref: None,
        more_orders: Vec::new(),
        pickup: None,
        confidence: 0.0,
    })
}

/// The shipment in mail from a sender the person taught („Künftige Mails von diesem Absender auch
/// erkennen“): no question whether it is shipping mail, as with [`shipment_asked`], but nobody
/// looked at this mail, so an impostor's or phishing's signs and a return label still make no card
/// (security review 0.62.0, S-M1).
pub fn shipment_taught(mail: &Mail) -> Option<ShipmentFacts> {
    let subject = fold(&mail.subject);
    let text = fold(&mail.text);
    let facts = Facts::of_folded(mail, &subject, &text);
    shipment_of(mail, &subject, &text, &facts, false, true)
}

/// `asked`: the person clicked this mail and vouches for it. `taught`: its sender was taught, so
/// whether it is shipping mail is not asked, but no sign against a card is overridden.
pub(crate) fn shipment_of(
    mail: &Mail,
    subject: &str,
    text: &str,
    facts: &Facts,
    asked: bool,
    taught: bool,
) -> Option<ShipmentFacts> {
    let shipping_mail = asked || taught;
    // A carrier's own authenticated mail is about parcels even when it looks like a newsletter: DHL's
    // seasonal announcements carry List-Unsubscribe and an advert for its app (missed 23.12.2026).
    let carrier_sends = facts.authenticated && Carrier::of_host(mail.from_domain()).is_some();
    let carrier_writes =
        carrier_sends && matches!(Carrier::of_host(mail.from_domain()), Some(c) if c != Carrier::AmazonLogistics);
    // A shop's newsletter about free shipping.
    if facts.mass_mail() && facts.sales.len() >= 2 && !carrier_writes && !shipping_mail {
        return None;
    }
    // These make no card, but their numbers are still read: delivery asks the carrier about an
    // unauthenticated mail's numbers and junks it if the carrier never heard of them, and the model
    // is not asked either (confidence 0, security review 0.38.1).
    // A carrier's name on mail from somewhere else is an impostor's: carriers write from their own,
    // authenticated domains. Fees for a parcel are the carrier's to ask, and phishing's.
    let from_name = fold(&mail.from_name);
    let mut no_card = (!carrier_sends
        && (CARRIER_NAMES.iter().any(|name| has_word(&from_name, name))
            || from_name.contains("fed-ex")
            || find_any(text, FEE_WORDS).is_some()))
        // A parcel the person sends themselves, a request to "verify your details", a quote.
        || find_any(subject, NO_SHIPMENT_SUBJECT_WORDS).is_some()
        // A subject with the recipient's own address in it is a mass mailing's.
        || mail.to.iter().any(|to| !to.is_empty() && subject.contains(to.as_str()));
    let status =
        status_of(subject).or_else(|| confirmed_order(subject)).or_else(|| status_of(&without_progress_bar(text)));
    // A label for a return the person still has to send is no shipment yet.
    if status != Some(ShipmentStatus::Returned)
        && !asked
        && (find_any(subject, RETURN_LABEL_WORDS).is_some() || find_any(text, RETURN_LABEL_WORDS).is_some())
    {
        return None;
    }

    let links: Vec<CarrierLink> = mail.links.iter().filter_map(|link| carrier_link(link)).collect();
    let mut numbers: Vec<(Carrier, String, f32)> = Vec::new();
    let add = |carrier: Carrier, number: String, confidence: f32, numbers: &mut Vec<(Carrier, String, f32)>| {
        if numbers.len() < MAX_NUMBERS && !numbers.iter().any(|(_, known, _)| *known == number) {
            numbers.push((carrier, number, confidence));
        }
    };
    for link in &links {
        if let Some(number) = &link.number {
            add(link.carrier.clone(), number.clone(), 0.95, &mut numbers);
        }
    }
    // A shop's tracking page on a shipping platform (Sendcloud, AfterShip …) names the number but
    // not the carrier: the number's own shape or the carrier the mail names. Authenticated mail
    // only, as anyone can link there.
    let named = carrier_in(mail, subject, text).filter(|name| *name != "Amazon");
    let platform_numbers: Vec<String> = if facts.authenticated {
        mail.links.iter().filter_map(|link| platform_number(link)).collect()
    } else {
        Vec::new()
    };
    let mut platform_vouches = false;
    for number in &platform_numbers {
        let carrier = own_number(&number.to_ascii_lowercase()).map(|(carrier, _)| carrier).or(named);
        if let Some(carrier) = carrier {
            add(Carrier::from_name(carrier), number.clone(), 0.9, &mut numbers);
            platform_vouches = true;
        }
    }
    let order_ref = amazon_order(subject)
        .or_else(|| amazon_order(text))
        .or_else(|| order_number(subject))
        .or_else(|| order_number(text));
    // Bare digits count beside a second sign: a link to the carrier, the carrier as sender, or the
    // shop's order they belong to. Phishing copies real number formats.
    let vouched = !links.is_empty() || platform_vouches || carrier_sends || order_ref.is_some();
    let mut guessed = false;
    for (_, word) in words(subject).chain(words(text)) {
        if let Some((carrier, number)) = own_number(word) {
            add(Carrier::from_name(carrier), number, 0.9, &mut numbers);
        }
    }
    // Unvouched, a labelled number of an unauthenticated mail is still worth asking the carrier about.
    if numbers.is_empty()
        && (vouched || !facts.authenticated || shipping_mail)
        && (!facts.mass_mail() || shipping_mail)
        && let Some((carrier, number)) = tracking(mail, subject, text)
    {
        add(Carrier::from_name(carrier), number.to_ascii_uppercase(), 0.85, &mut numbers);
        guessed = !vouched && !shipping_mail;
    }
    no_card |= guessed;

    // One parcel can carry several orders: Amazon's own mail about it then links another order's
    // tracker. Only Amazon's authenticated mail about a parcel under way names them.
    let mut more_orders: Vec<String> = Vec::new();
    let amazon_sends = facts.authenticated && Carrier::of_host(mail.from_domain()) == Some(Carrier::AmazonLogistics);
    let parcel_status = matches!(
        status,
        Some(
            ShipmentStatus::Shipped
                | ShipmentStatus::InTransit
                | ShipmentStatus::OutForDelivery
                | ShipmentStatus::DeliveryFailed
                | ShipmentStatus::Delivered
                | ShipmentStatus::ReadyForPickup
        )
    );
    if amazon_sends && parcel_status {
        for link in links.iter().filter(|link| link.carrier == Carrier::AmazonLogistics) {
            let Some(parts) = Url::split(&link.url).filter(|parts| parts.path.contains("progress-tracker")) else {
                continue;
            };
            let order = parts.query_pairs().find(|(key, _)| key.eq_ignore_ascii_case("orderId"));
            if let Some(order) = order.and_then(|(_, value)| amazon_order(value))
                && Some(&order) != order_ref.as_ref()
                && !more_orders.contains(&order)
            {
                more_orders.push(order);
                if more_orders.len() == MAX_NUMBERS {
                    break;
                }
            }
        }
    }
    let order_subject = find_any(subject, ORDER_SUBJECT_WORDS).is_some() || find_any(subject, SHIPPING_WORDS).is_some();
    let mut confidence;
    if numbers.is_empty() {
        // Food from a delivery service and things that only download never travel as a parcel: no
        // card, and the model is not asked either.
        let sender = format!("{from_name} {}", mail.from_domain());
        no_card |= [subject, sender.as_str()].iter().any(|part| find_any(part, NO_PARCEL_SENDER_WORDS).is_some())
            || find_any(text, NO_PARCEL_TEXT_WORDS).is_some();
        // An order confirmation or a shop's shipping notice without a number: by shop and order.
        // Without a status it says nothing a card could show ("Deine Bestellung bei …").
        if shipping_mail {
            order_ref.as_ref()?;
        } else if !no_card
            && (order_ref.is_none()
                || status.is_none()
                || facts.mass_mail()
                || !order_subject
                || is_ticket(mail, subject, text)
                || is_contract(subject, text))
        {
            return None;
        }
        confidence = 0.8;
    } else {
        // A number in a mail about something else: an invoice's small print, a shop's promotion.
        // A carrier writes about nothing else, Amazon about much else.
        no_card |= !order_subject && status.is_none() && !carrier_writes && !shipping_mail;
        confidence = numbers.iter().map(|(_, _, c)| *c).fold(0.0, f32::max);
    }
    if !facts.authenticated {
        confidence -= 0.1;
    }
    if no_card {
        confidence = 0.0;
    }
    // The person vouches for it.
    if asked {
        confidence = confidence.max(0.8);
    }

    let carrier = numbers
        .first()
        .map(|(carrier, _, _)| carrier.clone())
        .or_else(|| links.iter().find(|link| link.carrier != Carrier::AmazonLogistics).map(|link| link.carrier.clone()))
        .or_else(|| named.map(Carrier::from_name));
    let numbers: Vec<String> =
        numbers.into_iter().filter(|(of, _, _)| Some(of) == carrier.as_ref()).map(|(_, number, _)| number).collect();
    // With a number, the carrier's own page, never the mail's link; without one, a link on the
    // carrier's own domain.
    let tracking_url = match (carrier.as_ref(), numbers.first()) {
        (Some(carrier), Some(number)) => carrier.tracking_url(number),
        (Some(carrier), None) => {
            links.iter().find(|link| link.number.is_none() && link.carrier == *carrier).map(|link| link.url.clone())
        }
        // Amazon delivering itself: its own progress tracker is all there is to follow.
        (None, _) => links
            .iter()
            .find(|link| link.number.is_none() && link.carrier == Carrier::AmazonLogistics)
            .map(|link| link.url.clone()),
    };

    // Out for delivery means today unless the mail names another day.
    let today = (status == Some(ShipmentStatus::OutForDelivery)).then_some(Day::InDays(0));
    let expected = expected_of(subject, None)
        .or_else(|| expected_of(text, today))
        .or_else(|| today.map(|day| DateWindow { day, from: None, to: None }));
    let pickup = matches!(status, Some(ShipmentStatus::ReadyForPickup | ShipmentStatus::DeliveryFailed))
        .then(|| pickup_of(text))
        .flatten();
    let shop_tracking_url = if facts.authenticated { shop_link(mail) } else { None };
    Some(ShipmentFacts {
        merchant: merchant_of(mail)
            .or_else(|| if carrier_sends || shipping_mail { shop_in_subject(&mail.subject) } else { None }),
        carrier,
        numbers,
        tracking_url,
        shop_tracking_url,
        status,
        expected,
        order_ref,
        more_orders,
        pickup,
        confidence,
    })
}

/// Senders (name, domain) and subjects of orders that never become a parcel: food, audio books.
const NO_PARCEL_SENDER_WORDS: &[&str] =
    &["lieferando", "wolt", "uber eats", "ubereats", "deliveroo", "restaurant", "pizzeria", "audible", "hörbuch"];

/// Words in the text of an order that only downloads.
const NO_PARCEL_TEXT_WORDS: &[&str] =
    &["gleich loshören", "jetzt loshören", "download-link", "downloadlink", "lizenzschlüssel", "product key"];

/// The progress bar of a shop's mail names every status at once; folded, with any white space between.
const PROGRESS_BARS: &[&[&str]] = &[
    &["bestellt", "versendet", "in zustellung", "zugestellt"],
    &["bestellt", "versandt", "in zustellung", "zugestellt"],
    &["ordered", "shipped", "out for delivery", "delivered"],
];

/// `folded` without such progress bars.
fn without_progress_bar(folded: &str) -> std::borrow::Cow<'_, str> {
    // The first bar in `rest`, as (start, end).
    let first_bar = |rest: &str| {
        PROGRESS_BARS.iter().find_map(|bar| {
            rest.match_indices(bar[0]).find_map(|(at, _)| {
                let mut end = at;
                let whole = bar.iter().all(|step| {
                    let after = rest[end..].trim_start();
                    let fits = after.starts_with(step);
                    end = rest.len() - after.len() + if fits { step.len() } else { 0 };
                    fits
                });
                whole.then_some((at, end))
            })
        })
    };
    let Some(mut bar) = first_bar(folded) else { return folded.into() };
    let mut out = String::with_capacity(folded.len());
    let mut rest = folded;
    loop {
        let (at, end) = bar;
        out.push_str(&rest[..at]);
        out.push(' ');
        rest = &rest[end..];
        match first_bar(rest) {
            Some(next) => bar = next,
            None => break,
        }
    }
    out.push_str(rest);
    out.into()
}

/// The shop in a carrier's announcement: "Ihre <Shop> Sendung ist unterwegs".
fn shop_in_subject(subject: &str) -> Option<String> {
    let rest = ["Ihre ", "Deine ", "Your "].iter().find_map(|start| subject.trim().strip_prefix(start))?;
    let end = [" Sendung", " Bestellung", " Lieferung", " shipment", " order"]
        .iter()
        .filter_map(|word| rest.find(word))
        .min()?;
    // „Ferrero c/o Couponing House GmbH“: the shop, not who sends for it.
    let shop = rest[..end].split(" c/o ").next().unwrap_or_default().trim();
    let fits = !shop.is_empty()
        && shop.chars().count() <= MAX_NAME_CHARS
        && !CARRIER_NAMES.iter().any(|name| has_word(&fold(shop), name));
    fits.then(|| shop.to_owned())
}

/// A ticket for an event: an order with a number but nothing that ever travels.
const TICKET_WORDS: &[&str] = &[
    "print@home",
    "e-ticket",
    "eintrittskarte",
    "einlass",
    "deine tickets",
    "ihre tickets",
    "your tickets",
    "mobile ticket",
];

/// Whether `mail` (subject and text folded) sells a ticket rather than ships something.
fn is_ticket(mail: &Mail, subject: &str, text: &str) -> bool {
    has_word(subject, "ticket")
        || subject.contains("ticketbestellung")
        || fold(&mail.from_name).contains("ticket")
        || mail.from_domain().to_ascii_lowercase().contains("ticket")
        || find_any(text, TICKET_WORDS).is_some()
}

/// Words of a contract (hosting, phone, subscription) rather than goods: such mail has an order
/// number too and calls the product a "Paket".
const CONTRACT_SUBJECT_WORDS: &[&str] =
    &["kündigung", "gekündigt", "vertrag", "abonnement", "subscription", "tarifwechsel"];
const CONTRACT_WORDS: &[&str] = &[
    "kündigung erfolgt zum",
    "kündigungsbestätigung",
    "vertragslaufzeit",
    "mindestlaufzeit",
    "monatliche gebühr",
    "monatlichen gebühr",
    "webspace",
    "your subscription",
];

/// Whether `subject` and `text` (folded) are about a contract rather than something shipped.
fn is_contract(subject: &str, text: &str) -> bool {
    find_any(subject, CONTRACT_SUBJECT_WORDS).is_some() || find_any(text, CONTRACT_WORDS).is_some()
}

/// Words of a status, the most telling first: a mail about a failed delivery also tells what was
/// out for delivery, one about a delivery what was shipped.
const STATUS_WORDS: &[(ShipmentStatus, &[&str])] = &[
    (
        ShipmentStatus::Cancelled,
        &[
            "wurde storniert",
            "ist storniert",
            "storniert:",
            "stornierungsbestätigung",
            "bestellung storniert",
            "has been cancelled",
            "has been canceled",
            "was cancelled",
            "was canceled",
            "order cancelled",
            "order canceled",
        ],
    ),
    (
        ShipmentStatus::Returned,
        &[
            "rücksendung ist unterwegs",
            "retoure ist unterwegs",
            "rücksendung ist auf dem weg",
            "rücksendung erhalten",
            "retoure erhalten",
            "rücksendung ist bei uns eingegangen",
            "retoure ist bei uns eingegangen",
            "zurück an den absender",
            "an den absender zurück",
            "return to sender",
            "returned to sender",
            "we received your return",
            "we've received your return",
            "your return is on its way",
            "your return has been received",
            "refund for your return",
        ],
    ),
    (
        ShipmentStatus::DeliveryFailed,
        &[
            "konnte nicht zugestellt",
            // „konnten wir Sie heute nicht antreffen“, „haben Sie leider nicht angetroffen“
            "nicht antreffen",
            "nicht angetroffen",
            "zustellversuch war nicht erfolgreich",
            "zustellung war nicht möglich",
            "nicht zustellbar",
            "could not be delivered",
            "delivery attempt was unsuccessful",
            "we missed you",
            "delivery failed",
        ],
    ),
    (
        ShipmentStatus::Delivered,
        &[
            "wurde zugestellt",
            "ist zugestellt",
            "erfolgreich zugestellt",
            "zugestellt:",
            "wurde geliefert",
            "geliefert:",
            "paket ist da",
            "ist angekommen",
            "wurde bei deinem nachbarn",
            "wurde bei ihrem nachbarn",
            "wurde beim nachbarn",
            "am ablageort abgelegt",
            "an deinem ablageort",
            "an ihrem ablageort",
            "has been delivered",
            "was delivered",
            "delivered:",
            "your package was delivered",
            "has arrived",
        ],
    ),
    (
        ShipmentStatus::ReadyForPickup,
        &[
            "zur abholung bereit",
            "liegt zur abholung",
            "bereit zur abholung",
            "abholbereit",
            "kann abgeholt werden",
            "kann ab sofort abgeholt",
            "liegt in der packstation",
            "liegt in ihrer packstation",
            "liegt in deiner packstation",
            "ready for pickup",
            "ready for collection",
            "ready to be picked up",
        ],
    ),
    (
        ShipmentStatus::OutForDelivery,
        &[
            "wird heute zugestellt",
            "wird heute geliefert",
            "kommt heute",
            "zustellung heute",
            "heute in zustellung",
            "ist in zustellung",
            "in zustellung",
            "in der zustellung",
            "zustellfahrzeug",
            "out for delivery",
            "arriving today",
            "will be delivered today",
            "zustellung erfolgt heute",
        ],
    ),
    (
        ShipmentStatus::InTransit,
        &[
            "in transit",
            // Read from the subject before the text's "falls … zurück an den Absender".
            "beim transport beschädigt",
            "auf dem transportweg beschädigt",
            "im paketzentrum",
            "im zielpaketzentrum",
            "im start-paketzentrum",
            "wird transportiert",
            "wurde sortiert",
            "im depot",
            "im paketverteilzentrum",
            "ist fast bei dir",
            "ist fast bei ihnen",
            "ist bald bei dir",
            "ist bald bei ihnen",
        ],
    ),
    (
        ShipmentStatus::Shipped,
        &[
            "wurde versandt",
            "wurde versendet",
            "ist versandt",
            "wurde verschickt",
            "wurden versandt",
            "wurden versendet",
            "wurden verschickt",
            "sind unterwegs",
            "sind auf dem weg",
            "versandbestätigung",
            "versendet:",
            "verschickt:",
            "versandt:",
            "ist unterwegs",
            "ist auf dem weg",
            "an den versanddienstleister übergeben",
            "an den paketdienst übergeben",
            "an dhl übergeben",
            "an dpd übergeben",
            "an hermes übergeben",
            "an gls übergeben",
            "an ups übergeben",
            "elektronisch angekündigt",
            "has shipped",
            "has been shipped",
            "was shipped",
            "shipped:",
            "is on its way",
            "dispatched",
            "shipping confirmation",
            // Packed and labelled, handed to the carrier next (Sendcloud's „versandbereit“).
            "versandbereit",
            "ready for shipment",
        ],
    ),
    (
        ShipmentStatus::Ordered,
        &[
            "bestellbestätigung",
            "auftragsbestätigung",
            "bestätigung für deine bestellung",
            "bestätigung für ihre bestellung",
            "bestätigung deiner bestellung",
            "bestätigung ihrer bestellung",
            "vielen dank für deine bestellung",
            "vielen dank für ihre bestellung",
            "danke für deine bestellung",
            "danke für ihre bestellung",
            "bestellung ist eingegangen",
            "bestellung eingegangen",
            "bestellt:",
            "order confirmation",
            "thank you for your order",
            "thanks for your order",
            "we've received your order",
            "we have received your order",
            // Shopify: „Vielen Dank für deinen Einkauf!“; „… ist bestätigt“ see `confirmed_order`.
            "vielen dank für deinen einkauf",
            "vielen dank für ihren einkauf",
            "danke für deinen einkauf",
            "danke für ihren einkauf",
            "order is confirmed",
            "order has been confirmed",
            "order confirmed",
            "thank you for your purchase",
        ],
    ),
];

/// A label for a return still to be sent.
const RETURN_LABEL_WORDS: &[&str] =
    &["rücksendeetikett", "retourenlabel", "retourenschein", "rücksendelabel", "return label", "return shipping label"];

/// Words in a subject that rule a shipment out: a parcel the person sends (DHL's receipt at the
/// counter, a label bought online), a request to check one's details, a quote, an account notice.
const NO_SHIPMENT_SUBJECT_WORDS: &[&str] = &[
    "einlieferungsbeleg",
    "einlieferungsquittung",
    "online-frankierung",
    "online frankierung",
    "paketmarke",
    "internetmarke",
    "prüfen sie",
    "überprüfen sie",
    "bestätigen sie",
    "aktualisieren sie",
    "verify your",
    "confirm your",
    "review your",
    "check your",
    "update your",
    "review requested",
    "request for quote",
    "quotation",
    "your account",
    "ihr konto",
    // A shop's reminder of a cart never ordered.
    "warenkorb",
    "your cart",
    "in your bag",
];

/// A parcel waiting for money, folded. Not „Versandgebühr“: a shop's order names its shipping cost.
const FEE_WORDS: &[&str] = &[
    "zollgebühr",
    "einfuhrabgabe",
    "nachgebühr",
    "zustellgebühr",
    "lagergebühr",
    "ausstehende gebühr",
    "offene gebühr",
    "customs fee",
    "customs duty",
    "redelivery fee",
    "outstanding fee",
    "additional shipping fee",
    "amount due",
];

/// Carriers by name, each a word of its own, in a sender's name.
const CARRIER_NAMES: &[&str] = &["dhl", "dpd", "hermes", "gls", "ups", "fedex", "deutsche post"];

/// Shopify's „Deine Bestellung 1234 ist bestätigt!“: confirmed, in the subject, of an order, not
/// of an appointment or an address (security audit 0.47.1 SP-4).
fn confirmed_order(subject: &str) -> Option<ShipmentStatus> {
    let confirmed = ["ist bestätigt", "wurde bestätigt"].iter().any(|phrase| subject.contains(phrase));
    let order = ["bestellung", "auftrag"].iter().any(|word| subject.contains(word));
    (confirmed && order).then_some(ShipmentStatus::Ordered)
}

/// The most telling status `folded` names.
fn status_of(folded: &str) -> Option<ShipmentStatus> {
    STATUS_WORDS
        .iter()
        .find(|(_, phrases)| phrases.iter().any(|phrase| said(folded, phrase)))
        .map(|(status, _)| *status)
}

/// Whether `folded` says `phrase` as a fact, not as a promise: „Sobald deine Bestellung versendet
/// wird, senden wir dir eine Versandbestätigung“ is an order confirmation.
fn said(folded: &str, phrase: &str) -> bool {
    folded.match_indices(phrase).any(|(at, _)| {
        // The sentence so far, at most 120 characters back.
        let start = folded[..at].char_indices().rev().nth(120).map_or(0, |(i, _)| i);
        let before = &folded[start..at];
        let clause = before.rfind(['.', '!', '?', '\n']).map_or(before, |end| &before[end + 1..]);
        !PROMISE_WORDS.iter().any(|word| has_word(clause, word))
    })
}

/// Words that make what follows in the sentence a promise.
const PROMISE_WORDS: &[&str] = &[
    "bald",
    "in kürze",
    "sobald",
    "wenn",
    "bevor",
    "once",
    "when",
    "as soon as",
    "senden wir",
    "erhältst du",
    "erhalten sie",
];

/// Words before an expected day or time window.
const EXPECTED_WORDS: &[&str] = &[
    "voraussichtlich",
    "zustellung am",
    "lieferung am",
    "liefertermin",
    "lieferdatum",
    "zustelltag",
    "ankunft",
    "zeitfenster",
    "wird am",
    "kommt am",
    "heute zwischen",
    "zwischen",
    "expected",
    "estimated delivery",
    "arriving",
    "delivery date",
    "scheduled delivery",
    "will arrive",
];

/// `text` from byte `at` (a char boundary) on, at most `chars` characters.
pub(crate) fn window(text: &str, at: usize, chars: usize) -> &str {
    let rest = &text[at..];
    rest.char_indices().nth(chars).map_or(rest, |(end, _)| &rest[..end])
}

/// The expected day and time window `folded` names; a window without a day falls back to `default`.
fn expected_of(folded: &str, default: Option<Day>) -> Option<DateWindow> {
    let (word, at) = find_any(folded, EXPECTED_WORDS)?;
    let after = window(folded, at + word.len(), WINDOW_CHARS);
    // „heute zwischen …“: the day may stand just before the word.
    let before_start = folded[..at].char_indices().rev().nth(20).map_or(0, |(i, _)| i);
    let near = &folded[before_start..at + word.len()];
    let relative = |text: &str| {
        if has_word(text, "übermorgen") {
            Some(Day::InDays(2))
        } else if has_word(text, "morgen") || has_word(text, "tomorrow") {
            Some(Day::InDays(1))
        } else if has_word(text, "heute") || has_word(text, "today") {
            Some(Day::InDays(0))
        } else {
            None
        }
    };
    let day = date(after)
        .and_then(|written| parse_date(&written, after))
        .or_else(|| relative(after))
        .or_else(|| relative(near));
    let (from, to) = times(after);
    let day = day.or(default)?;
    Some(DateWindow { day, from, to })
}

/// An hour and minute.
type Clock = (u32, u32);

/// The first time in `text`, and a second one just after it (a window: „10:15 und 12:15“).
fn times(text: &str) -> (Option<Clock>, Option<Clock>) {
    let Some(first) = time(text) else { return (None, None) };
    let Some(at) = text.find(&first) else { return (None, None) };
    let rest = window(text, at + first.len(), 25);
    let from = parse_time(&first, rest);
    let to = time(rest)
        .and_then(|second| {
            let after = rest.find(&second).map_or("", |at| &rest[at + second.len()..]);
            parse_time(&second, after)
        })
        .filter(|to| from.is_some_and(|from| *to > from));
    (from, to)
}

/// A time as [`crate::time`] finds it: `9:30`, `09:30 uhr`, `9 uhr`, `9am`, `2 pm`, `14h`.
/// `after` is the text that follows, for `2:00 pm`.
fn parse_time(written: &str, after: &str) -> Option<(u32, u32)> {
    let digits: String = written.chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
    let (hours, minutes) = digits.split_once(':').unwrap_or((&digits, "0"));
    let mut hours: u32 = hours.parse().ok()?;
    let minutes: u32 = minutes.parse().ok()?;
    let mut unit = written[digits.len()..].trim();
    if unit.is_empty() {
        let next = after.trim_start();
        unit = ["am", "pm"]
            .into_iter()
            .find(|u| next.starts_with(u) && !next[u.len()..].starts_with(char::is_alphanumeric))
            .unwrap_or("");
    }
    if unit == "pm" && hours < 12 {
        hours += 12;
    } else if unit == "am" && hours == 12 {
        hours = 0;
    }
    (hours <= 23 && minutes <= 59).then_some((hours, minutes))
}

/// A date as [`crate::date`] finds it, with a year written just after it in `context`.
pub(crate) fn parse_date(written: &str, context: &str) -> Option<Day> {
    let number = |s: &str| s.trim_end_matches('.').parse::<u32>().ok();
    let (day, month, year) = if let [y, m, d] = written.split('-').collect::<Vec<_>>().as_slice()
        && y.len() == 4
    {
        (number(d)?, number(m)?, Some(number(y)? as i32))
    } else if written.contains('.')
        && written.split('.').nth(1).is_some_and(|m| !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()))
    {
        let mut parts = written.split('.');
        let day = number(parts.next()?)?;
        let month = number(parts.next()?)?;
        let year = parts
            .next()
            .filter(|y| !y.is_empty())
            .and_then(number)
            .map(|y| if y < 100 { 2000 + y as i32 } else { y as i32 });
        (day, month, year)
    } else {
        // „6. oktober“, „october 6“: a day and a month's name.
        let mut day = None;
        let mut month = None;
        for (_, word) in words(written) {
            if let Some(n) = number(word) {
                day = Some(n);
            } else {
                month = month_number(word);
            }
        }
        let rest = context.find(written).map_or("", |at| &context[at + written.len()..]);
        let year = words(rest)
            .next()
            .filter(|(at, word)| *at <= 2 && word.len() == 4)
            .and_then(|(_, word)| word.parse::<i32>().ok())
            .filter(|year| (2000..=2100).contains(year));
        (day?, month?, year)
    };
    ((1..=31).contains(&day) && (1..=12).contains(&month)).then_some(Day::On { year, month, day })
}

fn month_number(word: &str) -> Option<u32> {
    let prefix: String = word.chars().take(3).collect();
    Some(match prefix.as_str() {
        "jan" => 1,
        "feb" => 2,
        "mär" | "mrz" | "mar" => 3,
        "apr" => 4,
        "mai" | "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "okt" | "oct" => 10,
        "nov" => 11,
        "dez" | "dec" => 12,
        _ => return None,
    })
}

/// Words before the last day of a pickup.
const UNTIL_WORDS: &[&str] =
    &["abholfrist", "bis spätestens", "bis zum", "abholen bis", "until", "pick it up by", "collect it by"];

/// Where `folded` says the shipment waits.
fn pickup_of(folded: &str) -> Option<Pickup> {
    let kinds: [(PickupKind, &[&str]); 4] = [
        (PickupKind::Packstation, &["packstation"]),
        (PickupKind::PostOffice, &["postfiliale", "filiale", "post office", "postamt"]),
        (
            PickupKind::ParcelShop,
            &["paketshop", "parcelshop", "parcel shop", "pickup point", "paketladen", "annahmestelle"],
        ),
        (PickupKind::AccessPoint, &["access point"]),
    ];
    let (kind, word, at) = kinds
        .iter()
        .filter_map(|(kind, stems)| find_any(folded, stems).map(|(word, at)| (*kind, word, at)))
        .min_by_key(|(_, _, at)| *at)?;
    let name = (kind == PickupKind::Packstation)
        .then(|| words(&folded[at + word.len()..]).next())
        .flatten()
        .filter(|(offset, number)| *offset <= 1 && number.len() <= 5 && number.bytes().all(|b| b.is_ascii_digit()))
        .map(|(_, number)| format!("Packstation {number}"));
    let until = find_any(folded, UNTIL_WORDS).and_then(|(word, at)| {
        let after = window(folded, at + word.len(), 60);
        date(after).and_then(|written| parse_date(&written, after))
    });
    Some(Pickup { kind, name, address: None, until })
}

/// An Amazon order number, `123-1234567-1234567`, in `text`.
pub(crate) fn amazon_order(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let digits =
        |from: usize, count: usize| bytes.get(from..from + count).is_some_and(|run| run.iter().all(u8::is_ascii_digit));
    (0..bytes.len().saturating_sub(18)).find_map(|start| {
        let fits = (start == 0 || !bytes[start - 1].is_ascii_alphanumeric())
            && digits(start, 3)
            && bytes[start + 3] == b'-'
            && digits(start + 4, 7)
            && bytes[start + 11] == b'-'
            && digits(start + 12, 7)
            && bytes.get(start + 19).is_none_or(|b| !b.is_ascii_alphanumeric());
        fits.then(|| text[start..start + 19].to_owned())
    })
}

/// Words before an order number.
const ORDER_NUMBER_WORDS: &[&str] = &[
    "bestellnummer",
    "bestell-nr",
    "bestellnr",
    "auftragsnummer",
    "auftrags-nr",
    "order number",
    "order no",
    "order #",
    "bestellung nr",
    "bestellung #",
    "bestellung",
    "order",
];

/// The order number after a word such as „Bestellnummer“: letters, digits and dashes with a digit.
fn order_number(folded: &str) -> Option<String> {
    for stem in ORDER_NUMBER_WORDS {
        for (at, _) in folded.match_indices(stem).take(5) {
            let rest = folded[at + stem.len()..].trim_start_matches(|c: char| " :#.".contains(c) || c == '\u{a0}');
            let rest = rest.strip_prefix("nr").map_or(rest, |r| r.trim_start_matches(|c: char| " :#.".contains(c)));
            let candidate: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(MAX_REF_CHARS + 1)
                .collect();
            let candidate = candidate.trim_matches('-');
            // Not `1px` from a style sheet, not a date such as `2025-september-17`.
            let letters = candidate.split(|c: char| !c.is_ascii_alphabetic()).map(str::len).max().unwrap_or(0);
            if (4..=MAX_REF_CHARS).contains(&candidate.len())
                && candidate.bytes().filter(u8::is_ascii_digit).count() >= 3
                && letters < 5
            {
                return Some(candidate.to_ascii_uppercase());
            }
        }
    }
    None
}

/// The shop: Amazon by its domain, else the sender's name, unless a carrier sends.
pub(crate) fn merchant_of(mail: &Mail) -> Option<String> {
    match Carrier::of_host(mail.from_domain()) {
        Some(Carrier::AmazonLogistics) => return Some("Amazon".to_owned()),
        Some(_) => return None,
        None => {}
    }
    let name = mail.from_name.trim();
    // A platform sends for the shop (Shopify, Sendcloud): the shop answers at its own domain.
    // One address only, its registrable domain, never freemail or another platform (security
    // audit 0.47.1 SP-1); else the platform's own name, never none.
    let reply_site = || {
        let to = mail.header("reply-to")?;
        let (_, host) = to.split_once('@').filter(|_| to.matches('@').count() == 1)?;
        let host = host.trim_end_matches(['>', ' ', '"']).to_ascii_lowercase();
        let site = psl::domain_str(&host)?;
        (!is_platform(site) && !crate::facts::FREEMAIL.contains(&site)).then(|| site.to_owned())
    };
    let site = if is_platform(mail.from_domain()) { reply_site() } else { None };
    let domain = site.as_deref().unwrap_or_else(|| mail.from_domain());
    let name = if name.is_empty() {
        let labels: Vec<&str> = domain.split('.').collect();
        labels.len().checked_sub(2).map(|i| labels[i]).unwrap_or_default()
    } else {
        name
    };
    let name: String = name.chars().take(MAX_NAME_CHARS).collect();
    (!name.is_empty()).then_some(name)
}

/// Platforms that send mail or host tracking pages for many shops, by registrable domain: never
/// the shop itself.
const PLATFORM_DOMAINS: &[&str] = &[
    "shopifyemail.com",
    "shopify.com",
    "myshopify.com",
    "sendcloud.com",
    "sendcloud.sc",
    "shipping-portal.com",
    "parcelpanel.com",
    "aftership.com",
    "narvar.com",
    "17track.net",
    "shipstation.com",
    "parcellab.com",
    "trackingmore.com",
    "shipup.co",
    "returnista.com",
];

/// Whether `host` is one of [`PLATFORM_DOMAINS`] or under one.
fn is_platform(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    PLATFORM_DOMAINS
        .iter()
        .any(|domain| host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.')))
}

/// The tracking number a link to a shipping platform's tracking page names.
fn platform_number(link: &str) -> Option<String> {
    let parts = Url::split(link).filter(|parts| link.starts_with("https://") && is_platform(&parts.host))?;
    number_in(&parts)
}

/// Path words of a shop's own tracking page.
const SHOP_TRACKING_WORDS: &[&str] =
    &["sendungsverfolgung", "track", "verfolg", "bestellstatus", "lieferstatus", "order-status", "orderstatus"];
/// Query keys of newsletter and click trackers, dropped from a shop's link.
const TRACKER_PREFIXES: &[&str] = &[
    "utm_",
    "oxm_",
    "mc_",
    "_hs",
    "mkt_tok",
    "fbclid",
    "gclid",
    "gbraid",
    "wbraid",
    "dclid",
    "msclkid",
    "igshid",
    "yclid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "_ga",
    "_gl",
];

/// The first https link to a tracking page on the From address's own registrable domain.
fn shop_link(mail: &Mail) -> Option<String> {
    let from_host = mail.from.rsplit_once('@')?.1.to_ascii_lowercase();
    let site = psl::domain_str(&from_host)?;
    mail.links.iter().find_map(|link| {
        if !link.starts_with("https://") {
            return None;
        }
        let parts = Url::split(link)?;
        // The same characters `Carrier::of_host` allows, so no look-alike host is shown.
        if !parts.host.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-') {
            return None;
        }
        let on_site = parts.host == site || parts.host.ends_with(&format!(".{site}"));
        let path = parts.path.to_ascii_lowercase();
        if !on_site || Carrier::of_host(&parts.host).is_some() || find_any(&path, SHOP_TRACKING_WORDS).is_none() {
            return None;
        }
        let query: Vec<&str> = parts
            .query
            .split('&')
            .filter(|pair| {
                let key = pair.split('=').next().unwrap_or_default().to_ascii_lowercase();
                !pair.is_empty() && !TRACKER_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
            })
            .collect();
        let mut url = format!("https://{}{}", parts.host, parts.path);
        if !query.is_empty() {
            url.push('?');
            url.push_str(&query.join("&"));
        }
        Some(url)
    })
}

/// A link on a carrier's own host, with the number it names.
struct CarrierLink {
    carrier: Carrier,
    number: Option<String>,
    url: String,
}

/// Query keys and path words that hold a tracking number.
const NUMBER_KEYS: &[&str] = &[
    "piececode",
    "idc",
    "tracking-id",
    "trackingid",
    "trackingnumber",
    "tracknum",
    "tracknums",
    "tracknumbers",
    "inquirynumber1",
    "parcelnumber",
    "parcelno",
    "parcelnr",
    "match",
    "trknbr",
    "sendungsnummer",
    "tracking_number",
    "tracking-number",
    "tracknumber",
    "tracking_code",
    "trackingcode",
];
const NUMBER_PATH_WORDS: &[&str] = &["parcel", "sendungsinformation", "tracking", "track", "sendungsverfolgung"];
/// Query keys of redirects that name their target.
const REDIRECT_KEYS: &[&str] =
    &["url", "u", "target", "redirect", "redirect_url", "redirecturl", "dest", "destination", "link", "goto", "r"];

fn carrier_link(link: &str) -> Option<CarrierLink> {
    let mut url = link.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let parts = Url::split(&url)?;
        if let Some(carrier) = Carrier::of_host(&parts.host) {
            let number = number_in(&parts);
            // Only https links of the carrier itself are kept to open later.
            if !url.starts_with("https://") {
                let number = number?;
                return Some(CarrierLink { url: carrier.tracking_url(&number)?, carrier, number: Some(number) });
            }
            let carrier_link = CarrierLink { carrier, number, url: url.clone() };
            if carrier_link.carrier == Carrier::AmazonLogistics
                && carrier_link.number.is_none()
                && !parts.path.contains("progress-tracker")
                && !parts.path.contains("ship-track")
            {
                return None;
            }
            return Some(carrier_link);
        }
        let target = parts
            .query_pairs()
            .find(|(key, _)| REDIRECT_KEYS.contains(&key.to_ascii_lowercase().as_str()))
            .and_then(|(_, value)| percent_decode(value))
            .filter(|target| target.starts_with("https://") || target.starts_with("http://"))?;
        url = target;
    }
    None
}

fn number_in(parts: &Url<'_>) -> Option<String> {
    let valid = |value: &str| {
        let value = value.split(',').next().unwrap_or_default().trim();
        ((8..=35).contains(&value.len())
            && value.bytes().all(|b| b.is_ascii_alphanumeric())
            && value.bytes().filter(u8::is_ascii_digit).count() >= 4)
            .then(|| value.to_ascii_uppercase())
    };
    parts
        .query_pairs()
        .filter(|(key, _)| NUMBER_KEYS.contains(&key.to_ascii_lowercase().as_str()))
        .find_map(|(_, value)| percent_decode(value).as_deref().and_then(valid))
        .or_else(|| {
            let segments: Vec<&str> = parts.path.split('/').filter(|s| !s.is_empty()).collect();
            segments
                .windows(2)
                .filter(|pair| NUMBER_PATH_WORDS.contains(&pair[0].to_ascii_lowercase().as_str()))
                .find_map(|pair| valid(pair[1]))
        })
        .or_else(|| valid(parts.fragment))
}

/// The parts of an `http(s)` link that are read; enough for links, not a URL parser.
struct Url<'a> {
    host: String,
    path: &'a str,
    query: &'a str,
    fragment: &'a str,
}

impl<'a> Url<'a> {
    fn split(url: &'a str) -> Option<Url<'a>> {
        let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        // `https://dhl.de@elsewhere.example/` goes elsewhere.
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = host.split(':').next().unwrap_or_default().to_ascii_lowercase();
        let rest = &rest[end..];
        let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        (!host.is_empty()).then_some(Url { host, path, query, fragment })
    }

    fn query_pairs(&self) -> impl Iterator<Item = (&'a str, &'a str)> {
        self.query.split('&').filter_map(|pair| pair.split_once('='))
    }
}

fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::without_progress_bar;

    #[test]
    fn progress_bars_are_cut_out_one_after_another() {
        let bar = "bestellt versendet  in zustellung zugestellt";
        assert_eq!(without_progress_bar("nichts"), "nichts");
        assert_eq!(
            without_progress_bar(&format!("a {bar} b ordered shipped out for delivery delivered c")),
            "a   b   c"
        );
        let many = format!("{bar} ").repeat(5_000);
        assert_eq!(without_progress_bar(&many).trim(), "");
    }
}
