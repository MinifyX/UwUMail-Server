//! What a fake mailbox holds when it is first opened: mail, sent mail, contacts and appointments
//! that look lived in. Made from templates in German and English and a seed per trap, so two traps
//! never look alike and one always looks the same. Every name and domain is a reserved one
//! (RFC 2606/6761); the only real host is our own, in the bait links.

use chrono::{TimeZone, Utc};

/// splitmix64: small, good enough to pick templates, and the same everywhere.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub(crate) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

pub(crate) struct FakeMail {
    pub(crate) raw: Vec<u8>,
    pub(crate) sent: bool,
    pub(crate) received_at: i64,
    pub(crate) seen: bool,
}

pub(crate) struct Content {
    pub(crate) display_name: String,
    pub(crate) mails: Vec<FakeMail>,
    pub(crate) cards: Vec<(String, String)>,
    /// uid, iCalendar, start, end
    pub(crate) events: Vec<(String, String, i64, i64)>,
}

const PEOPLE: &[(&str, &str)] = &[
    ("Anna", "Becker"),
    ("Jonas", "Hartmann"),
    ("Lea", "Wolf"),
    ("Felix", "Krüger"),
    ("Sophie", "Neumann"),
    ("Paul", "Schreiber"),
    ("Emily", "Carter"),
    ("Noah", "Brooks"),
    ("Mia", "Lorenz"),
    ("Ben", "Fischer"),
];

const COMPANIES: &[&str] = &["example.com", "example.net", "example.org", "acme.example", "nordlicht.example"];

struct Lang {
    newsletters: &'static [(&'static str, &'static str)],
    invoices: &'static [(&'static str, &'static str)],
    colleagues: &'static [(&'static str, &'static str)],
    sent: &'static [(&'static str, &'static str)],
    events: &'static [&'static str],
    greeting: &'static str,
    regards: &'static str,
    link_intro: &'static str,
}

const DE: Lang = Lang {
    newsletters: &[
        ("Ihr Wochenrückblick", "Die wichtigsten Neuigkeiten der Woche auf einen Blick."),
        (
            "Neue Funktionen im Kundenkonto",
            "Wir haben das Kundenkonto überarbeitet. Schauen Sie sich die Neuerungen an.",
        ),
        ("Nur noch heute: 20 % Rabatt", "Unser Angebot endet heute um Mitternacht."),
    ],
    invoices: &[
        ("Ihre Rechnung {n}", "anbei Ihre Rechnung {n} über {amount} EUR. Der Betrag wird in 14 Tagen fällig."),
        (
            "Zahlungserinnerung zu Rechnung {n}",
            "zu Rechnung {n} über {amount} EUR konnten wir noch keinen Zahlungseingang feststellen.",
        ),
    ],
    colleagues: &[
        (
            "Zugang zum Server",
            "wie besprochen hier der neue Zugang zur Verwaltung. Die Zugangsdaten stehen im Dokument.",
        ),
        (
            "Unterlagen für Donnerstag",
            "kannst du dir die Unterlagen bis Donnerstag ansehen? Die Zusammenfassung liegt hier.",
        ),
        ("Passwörter fürs Team", "ich habe die Liste mit den gemeinsamen Zugängen aktualisiert."),
        ("Kurze Frage zum Angebot", "hast du schon eine Rückmeldung vom Kunden zum Angebot?"),
    ],
    sent: &[
        ("Re: Unterlagen für Donnerstag", "danke, schaue ich mir an und melde mich morgen."),
        ("Urlaub", "ich bin vom 12. bis 23. nicht erreichbar. Vertretung hat Jonas."),
        ("Re: Kurze Frage zum Angebot", "noch nicht, ich hake nächste Woche nach."),
    ],
    events: &["Teambesprechung", "Zahnarzt", "Abstimmung Angebot", "Quartalszahlen"],
    greeting: "Hallo",
    regards: "Viele Grüße",
    link_intro: "Hier der Link:",
};

const EN: Lang = Lang {
    newsletters: &[
        ("Your weekly digest", "The most important news of the week at a glance."),
        ("New in your account", "We redesigned your account page. Have a look at what changed."),
        ("Today only: 20% off", "Our offer ends tonight at midnight."),
    ],
    invoices: &[
        ("Your invoice {n}", "please find attached invoice {n} for {amount} EUR, due in 14 days."),
        ("Payment reminder for invoice {n}", "we have not yet received payment for invoice {n} of {amount} EUR."),
    ],
    colleagues: &[
        ("Server access", "as discussed, here is the new admin access. The credentials are in the document."),
        ("Documents for Thursday", "could you look at the documents before Thursday? The summary is here."),
        ("Team passwords", "I updated the list with our shared logins."),
        ("Quick question about the quote", "did the customer get back to you about the quote?"),
    ],
    sent: &[
        ("Re: Documents for Thursday", "thanks, I will look at them and get back to you tomorrow."),
        ("Out of office", "I am away from the 12th to the 23rd. Noah covers for me."),
        ("Re: Quick question about the quote", "not yet, I will follow up next week."),
    ],
    events: &["Team meeting", "Dentist", "Quote review", "Quarterly numbers"],
    greeting: "Hi",
    regards: "Best regards",
    link_intro: "Here is the link:",
};

fn date(at: i64) -> String {
    Utc.timestamp_opt(at, 0).single().unwrap_or_default().to_rfc2822()
}

fn ical_time(at: i64) -> String {
    Utc.timestamp_opt(at, 0).single().unwrap_or_default().format("%Y%m%dT%H%M%SZ").to_string()
}

fn message(from: &str, to: &str, subject: &str, body: &str, at: i64, rng: &mut Rng, domain: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nDate: {date}\r\nMessage-ID: <{id:016x}@{domain}>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n",
        date = date(at),
        id = rng.next(),
    )
    .into_bytes()
}

/// The content of the fake mailbox of `login`, as of `now`. `links` are the bait links to scatter.
pub(crate) fn generate(login: &str, language: &str, seed: u64, now: i64, links: &[String]) -> Content {
    let lang = if language == "de" { &DE } else { &EN };
    let mut rng = Rng::new(seed);
    let (local, own_domain) = login.split_once('@').unwrap_or((login, "example.com"));
    let own_name = {
        let mut chars = local.chars();
        chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
    };
    let own = format!("{own_name} <{login}>");
    let people: Vec<(String, String)> = (0..5)
        .map(|_| {
            let (first, last) = rng.pick(PEOPLE);
            let domain = rng.pick(COMPANIES);
            (format!("{first} {last}"), format!("{}.{}@{domain}", first.to_lowercase(), last.to_lowercase()))
        })
        .collect();
    let mut mails = Vec::new();
    let mut at = now - 60 * 86_400;
    let mut links = links.iter();
    let mut step = |rng: &mut Rng| {
        at += 3_600 + rng.below(4 * 86_400) as i64;
        at.min(now - 600)
    };

    for _ in 0..3 {
        let (subject, text) = rng.pick(lang.newsletters);
        let sender = format!("news@{}", rng.pick(COMPANIES));
        let when = step(&mut rng);
        let raw = message(&sender, login, subject, text, when, &mut rng, own_domain);
        mails.push(FakeMail { raw, sent: false, received_at: when, seen: rng.below(3) > 0 });
    }
    for _ in 0..2 {
        let (subject, text) = rng.pick(lang.invoices);
        let n = format!("{}-{:05}", 2026, rng.below(99_999));
        let amount = format!("{},{:02}", 40 + rng.below(900), rng.below(100));
        let (subject, text) = (subject.replace("{n}", &n), text.replace("{n}", &n).replace("{amount}", &amount));
        let sender = format!("billing@{}", rng.pick(COMPANIES));
        let body = format!("{},\r\n\r\n{text}\r\n\r\n{}", lang.greeting, lang.regards);
        let when = step(&mut rng);
        let raw = message(&sender, login, &subject, &body, when, &mut rng, own_domain);
        mails.push(FakeMail { raw, sent: false, received_at: when, seen: true });
    }
    for (subject, text) in lang.colleagues {
        let (name, address) = rng.pick(&people);
        let first = name.split(' ').next().unwrap_or_default();
        let link = links.next().map(|link| format!("\r\n\r\n{} {link}", lang.link_intro)).unwrap_or_default();
        let body = format!("{} {own_name},\r\n\r\n{text}{link}\r\n\r\n{}\r\n{first}", lang.greeting, lang.regards);
        let when = step(&mut rng);
        let raw = message(&format!("{name} <{address}>"), &own, subject, &body, when, &mut rng, own_domain);
        mails.push(FakeMail { raw, sent: false, received_at: when, seen: rng.below(4) > 0 });
    }
    for (subject, text) in lang.sent {
        let (name, address) = rng.pick(&people);
        let first = name.split(' ').next().unwrap_or_default();
        let body = format!("{} {first},\r\n\r\n{text}\r\n\r\n{}\r\n{own_name}", lang.greeting, lang.regards);
        let when = step(&mut rng);
        let raw = message(&own, &format!("{name} <{address}>"), subject, &body, when, &mut rng, own_domain);
        mails.push(FakeMail { raw, sent: true, received_at: when, seen: true });
    }

    let cards = people
        .iter()
        .enumerate()
        .map(|(index, (name, address))| {
            let uid = format!("{:016x}-{index}", seed);
            let (first, last) = name.split_once(' ').unwrap_or((name, ""));
            let card = format!(
                "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:{uid}\r\nFN:{name}\r\nN:{last};{first};;;\r\nEMAIL:{address}\r\nEND:VCARD\r\n"
            );
            (uid, card)
        })
        .collect();

    let day = now - now.rem_euclid(86_400);
    let events = lang
        .events
        .iter()
        .enumerate()
        .map(|(index, title)| {
            let start = day + (index as i64 * 3 + 1 + rng.below(3) as i64) * 86_400 + (8 + rng.below(8) as i64) * 3_600;
            let end = start + 3_600;
            let uid = format!("{:016x}-event-{index}", seed);
            let ics = format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//UwUMail//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:{stamp}\r\n\
                 DTSTART:{start_s}\r\nDTEND:{end_s}\r\nSUMMARY:{title}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
                stamp = ical_time(now),
                start_s = ical_time(start),
                end_s = ical_time(end),
            );
            (uid, ics, start, end)
        })
        .collect();

    Content { display_name: own_name, mails, cards, events }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_content_and_only_reserved_domains() {
        let links = vec!["https://mail.example.org/l/abc".to_owned()];
        let a = generate("admin@example.org", "de", 7, 1_800_000_000, &links);
        let b = generate("admin@example.org", "de", 7, 1_800_000_000, &links);
        let c = generate("admin@example.org", "de", 8, 1_800_000_000, &links);
        assert_eq!(
            a.mails.iter().map(|m| &m.raw).collect::<Vec<_>>(),
            b.mails.iter().map(|m| &m.raw).collect::<Vec<_>>()
        );
        assert_ne!(
            a.mails.iter().map(|m| &m.raw).collect::<Vec<_>>(),
            c.mails.iter().map(|m| &m.raw).collect::<Vec<_>>()
        );
        let all = a.mails.iter().map(|m| String::from_utf8_lossy(&m.raw).into_owned()).collect::<String>();
        assert!(all.contains("https://mail.example.org/l/abc"));
        for word in all.split(|c: char| c.is_whitespace() || c == '<' || c == '>') {
            if let Some((_, domain)) = word.split_once('@') {
                let domain = domain.trim_end_matches(|c: char| !c.is_alphanumeric());
                assert!(
                    ["example.com", "example.net", "example.org"].contains(&domain) || domain.ends_with(".example"),
                    "{domain}"
                );
            }
        }
        assert!(a.mails.iter().all(|m| m.received_at < 1_800_000_000));
        assert_eq!(a.cards.len(), 5);
        assert_eq!(a.events.len(), 4);
    }
}
