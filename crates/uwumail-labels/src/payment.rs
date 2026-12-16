//! Money sent to or received from a person, read from a payment service's notice (PRM 2,
//! docs/plans/prm-channels.md §10). Only the words, never a link; the caller makes sure the mail
//! really comes from a payment service (a DKIM signature of its domain) before asking.

use crate::Mail;
use crate::detect::amount_at;
use crate::text::fold;

/// What a payment notice says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaymentFacts {
    /// `true`: the reader sent the money; `false`: the reader received it.
    pub out: bool,
    /// `12.50`, a dot before the cents.
    pub amount: String,
    /// ISO 4217, upper case.
    pub currency: String,
    pub counterparty_name: Option<String>,
    pub counterparty_email: Option<String>,
    pub note: Option<String>,
}

/// Phrases right after the other side's name when money came in, and after the amount when it
/// went out, folded.
const RECEIVED_AFTER_NAME: &[&str] = &[" hat dir ", " hat ihnen ", " sent you ", " has sent you ", " t'a envoyé "];
const SENT_BEFORE_NAME: &[&str] = &[" an ", " to ", " à "];
const SENT_STARTS: &[&str] =
    &["du hast ", "sie haben ", "you sent ", "you've sent ", "you have sent ", "vous avez envoyé "];
const SENT_VERBS: &[&str] = &["gesendet", "geschickt", "überwiesen", "bezahlt", "sent", "paid", "envoyé"];
const RECEIVED_FROM: &[(&str, &str)] =
    &[("you received ", " from "), ("you've received ", " from "), ("du hast ", " von ")];
const RECEIVED_VERBS: &[&str] = &["erhalten", "bekommen", "received"];
const NOTE_LABELS: &[&str] =
    &["mitteilung", "nachricht", "verwendungszweck", "notiz", "note", "message", "note from", "mitteilung von"];
/// A line with one of these asks for money or bills it: nothing was paid (security audit 0.60.0,
/// P-1). Anyone with an account at the service can send such a notice with their own words.
const NOT_PAID: &[&str] =
    &["aufforderung", "anfrage", "angefordert", "request", "rechnung", "invoice", "demande", "facture"];
/// Words that are no name: the start of a sentence the phrase came after.
const NO_NAME: &[&str] = &["you", "du", "sie", "jemand", "someone"];

fn currency(symbol: &str) -> &'static str {
    match symbol.to_ascii_lowercase().as_str() {
        "€" | "eur" => "EUR",
        "$" | "usd" => "USD",
        "£" | "gbp" => "GBP",
        _ => "CHF",
    }
}

/// `25,00 €`, `€25.00`, `1.234,50 EUR` → (`25.00`, `EUR`).
fn money(found: &str) -> Option<(String, String)> {
    let start = found.find(|c: char| c.is_ascii_digit())?;
    let end = found.rfind(|c: char| c.is_ascii_digit())? + 1;
    let number = &found[start..end];
    let symbol = format!("{}{}", &found[..start], &found[end..]);
    let (whole, cents) = number.split_at(number.len() - 3);
    let whole: String = whole.chars().filter(char::is_ascii_digit).collect();
    let whole = whole.trim_start_matches('0');
    let amount = format!("{}.{}", if whole.is_empty() { "0" } else { whole }, &cents[1..]);
    Some((amount, currency(symbol.trim()).to_owned()))
}

/// A person's name as written in `original` at the byte range of its folded copy; only when
/// folding kept the lengths (no special case changed a character's size).
fn name_from(original: &str, folded: &str, range: std::ops::Range<usize>) -> Option<String> {
    let source = if original.len() == folded.len() { original.get(range)? } else { folded.get(range)? };
    let name = source.trim().trim_matches(|c: char| !c.is_alphanumeric()).trim();
    let name: String = name.chars().take(100).collect();
    let words = name.split_whitespace().count();
    let usable =
        name.chars().any(char::is_alphabetic) && (1..=6).contains(&words) && !NO_NAME.contains(&fold(&name).as_str());
    usable.then_some(name)
}

/// One line: the direction, the amount and the name, if it says so.
fn line_facts(line: &str) -> Option<(bool, String, String, Option<String>)> {
    let original: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let folded = fold(&original);
    if NOT_PAID.iter().any(|word| folded.contains(word)) {
        return None;
    }
    let (found, at) = amount_at(&folded)?;
    let (amount, currency) = money(&found)?;
    // "<name> hat dir 25,00 € gesendet", "<name> sent you €25.00"
    for phrase in RECEIVED_AFTER_NAME {
        if let Some(index) = folded[..at.start].rfind(phrase) {
            let name_start = folded[..index].rfind(['.', '!', ':', '\u{a0}']).map_or(0, |i| i + 1);
            return Some((false, amount, currency, name_from(&original, &folded, name_start..index)));
        }
    }
    // "you received €25.00 from <name>", "du hast 25,00 € von <name> erhalten"
    for (start, from) in RECEIVED_FROM {
        let verb = RECEIVED_VERBS.iter().any(|v| folded.contains(v));
        if folded.contains(start)
            && (verb || start.starts_with("you"))
            && let Some(index) = folded[at.end..].find(from)
        {
            let begin = at.end + index + from.len();
            let end =
                RECEIVED_VERBS.iter().filter_map(|v| folded[begin..].find(v)).min().map_or(folded.len(), |e| begin + e);
            return Some((false, amount, currency, name_from(&original, &folded, begin..end)));
        }
    }
    // "du hast 25,00 € an <name> gesendet", "you sent €25.00 to <name>"
    if SENT_STARTS.iter().any(|s| folded.contains(s)) && SENT_VERBS.iter().any(|v| folded.contains(v)) {
        for phrase in SENT_BEFORE_NAME {
            if let Some(index) = folded[at.end..].find(phrase) {
                let begin = at.end + index + phrase.len();
                let end = SENT_VERBS
                    .iter()
                    .filter_map(|v| folded[begin..].find(v))
                    .chain(folded[begin..].find(['.', '!', ',', '(']))
                    .min()
                    .map_or(folded.len(), |e| begin + e);
                return Some((true, amount, currency, name_from(&original, &folded, begin..end)));
            }
        }
    }
    None
}

/// The note the payer wrote: the text after a label like `Mitteilung:`, or the next line.
fn note(lines: &[&str]) -> Option<String> {
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let Some((label, rest)) = trimmed.split_once(':') else {
            if NOTE_LABELS.contains(&fold(trimmed).as_str()) {
                return lines
                    .get(index + 1)
                    .map(|l| l.trim().chars().take(300).collect())
                    .filter(|n: &String| !n.is_empty());
            }
            continue;
        };
        if !NOTE_LABELS.contains(&fold(label).as_str()) {
            continue;
        }
        let rest = rest.trim();
        let text = if rest.is_empty() { lines.get(index + 1).map(|l| l.trim()).unwrap_or_default() } else { rest };
        let text = text.trim_matches(['"', '„', '“', '”']).trim();
        if !text.is_empty() {
            return Some(text.chars().take(300).collect());
        }
    }
    None
}

/// The other side's address, when the notice names one besides the reader's and the service's.
fn counterparty_email(mail: &Mail) -> Option<String> {
    let service = mail.from.rsplit_once('@').map(|(_, domain)| domain.to_owned()).unwrap_or_default();
    mail.text
        .split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '(' | ')' | ',' | ';' | '"'))
        .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase())
        .filter(|word| {
            let Some((local, domain)) = word.split_once('@') else { return false };
            !local.is_empty() && domain.contains('.') && !domain.ends_with(&service) && !mail.to.contains(word)
        })
        .find(|word| !word.starts_with("no-reply") && !word.starts_with("noreply") && !word.starts_with("service"))
}

/// What a payment notice says, or `None` when it is no notice of money between people.
pub fn payment(mail: &Mail) -> Option<PaymentFacts> {
    let lines: Vec<&str> = std::iter::once(mail.subject.as_str()).chain(mail.text.lines()).take(200).collect();
    let (out, amount, currency, name) = lines.iter().find_map(|line| line_facts(line))?;
    Some(PaymentFacts {
        out,
        amount,
        currency,
        counterparty_name: name,
        counterparty_email: counterparty_email(mail),
        note: note(&lines),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(subject: &str, text: &str) -> Mail {
        let mut mail = Mail::new("service@pay.example", subject, text, Vec::new(), false, Vec::new());
        mail.to = vec!["mini@example.org".into()];
        mail
    }

    #[test]
    fn money_received_in_german() {
        let found = payment(&mail(
            "Du hast eine Zahlung erhalten",
            "Hallo Mini,\n\nNyu Example hat dir 25,00 € gesendet.\n\nMitteilung:\nPizza vom Freitag\n\nnyu@example.net",
        ))
        .unwrap();
        assert!(!found.out);
        assert_eq!((found.amount.as_str(), found.currency.as_str()), ("25.00", "EUR"));
        assert_eq!(found.counterparty_name.as_deref(), Some("Nyu Example"));
        assert_eq!(found.note.as_deref(), Some("Pizza vom Freitag"));
        assert_eq!(found.counterparty_email.as_deref(), Some("nyu@example.net"));
    }

    #[test]
    fn money_sent_in_english_and_german() {
        let found = payment(&mail("Receipt", "You sent €1,234.50 EUR to Leni Example.\nNote: Konzertkarten")).unwrap();
        assert!(found.out);
        assert_eq!(found.amount, "1234.50");
        assert_eq!(found.counterparty_name.as_deref(), Some("Leni Example"));
        assert_eq!(found.note.as_deref(), Some("Konzertkarten"));
        let found = payment(&mail("Zahlung gesendet", "Du hast 12,50 EUR an Leni Example gesendet.")).unwrap();
        assert!(found.out);
        assert_eq!((found.amount.as_str(), found.counterparty_name.as_deref()), ("12.50", Some("Leni Example")));
        let found = payment(&mail("You've got money", "Nyu sent you $5.00 USD")).unwrap();
        assert_eq!(
            (found.out, found.currency.as_str(), found.counterparty_name.as_deref()),
            (false, "USD", Some("Nyu"))
        );
    }

    #[test]
    fn other_mail_is_no_payment() {
        assert!(payment(&mail("Ihre Rechnung", "Der Betrag von 25,00 € wird abgebucht.")).is_none());
        assert!(payment(&mail("Newsletter", "Spare 10,00 € auf alles!")).is_none());
        // A request for money is no payment, whatever the requester wrote.
        let asked = "Nyu Example hat dir eine Zahlungsaufforderung über 25,00 € gesendet.";
        assert!(payment(&mail("Zahlungsaufforderung", asked)).is_none());
        assert!(payment(&mail("Money request", "Nyu sent you a request for $5.00 USD")).is_none());
    }
}
