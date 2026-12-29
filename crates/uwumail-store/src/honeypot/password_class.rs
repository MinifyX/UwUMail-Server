//! What kind of password someone tried at a trap. The password may be a real person's who mistyped a
//! login name, so only the class leaves this file: never the password, a part, its length or a hash.

/// Well-known default passwords, without the digits and signs people put at the end.
const COMMON: &[&str] = &[
    "",
    "1q2w3e",
    "1q2w3e4r",
    "1q2w3e4r5t",
    "1qaz2wsx",
    "abc",
    "abcd",
    "access",
    "admin",
    "administrator",
    "adminadmin",
    "asdf",
    "asdfgh",
    "azerty",
    "backup",
    "changeme",
    "changeit",
    "default",
    "demo",
    "dragon",
    "email",
    "football",
    "geheim",
    "guest",
    "hallo",
    "hello",
    "iloveyou",
    "info",
    "kennwort",
    "letmein",
    "login",
    "mail",
    "manager",
    "master",
    "monkey",
    "office",
    "p@$$w0rd",
    "p@ssw0rd",
    "p@ssword",
    "pa$$w0rd",
    "pass",
    "passw0rd",
    "passwort",
    "password",
    "postmaster",
    "qazwsx",
    "qwer",
    "qwert",
    "qwertz",
    "qwerty",
    "qwertyuiop",
    "root",
    "scan",
    "scanner",
    "secret",
    "service",
    "sommer",
    "summer",
    "support",
    "system",
    "temp",
    "test",
    "tester",
    "user",
    "webmaster",
    "welcome",
    "willkommen",
    "winter",
    "zaq12wsx",
];
/// A domain's bare name counts only from this many letters: shorter ones turn up in any password.
const LABEL_MIN: usize = 4;
/// Parts of a domain that only say what a host does.
const HOST_LABELS: &[&str] = &["email", "imap", "mail", "mailer", "newsletter", "smtp", "webmail"];

/// `text` without the digits and signs at its end. All of it when it is nothing else (`123456`).
fn base(text: &str) -> &str {
    text.trim_end_matches(|c: char| !c.is_alphabetic())
}

/// `common`, `domain` or `other` for a `password` tried with `login`, on a server with these mail `domains`.
pub(super) fn class_of(password: &str, login: &str, domains: &[String]) -> &'static str {
    let password = password.to_lowercase();
    let login = login.to_lowercase();
    let (local, own) = login.rsplit_once('@').unwrap_or((&login, ""));
    let bare = base(&password);
    // Digits and signs alone are common only as far as people know them by heart.
    let digits = bare.is_empty() && !password.is_empty();
    let common = if digits {
        password.len() <= 4
            || "12345678901234567890".contains(&password)
            || "09876543210".contains(&password)
            || password.chars().all(|c| password.starts_with(c))
            || matches!(password.as_str(), "123123" | "121212" | "112233" | "123321" | "147258369")
    } else {
        COMMON.contains(&password.as_str())
            || COMMON.contains(&bare)
            || password == login
            || password == local
            || bare == base(local)
    };
    if common {
        return "common";
    }
    let names = domains.iter().map(|domain| domain.to_lowercase()).chain([own.to_owned()]);
    // Domains are kept as `xn--…`, which nobody types into a password.
    let names = names.flat_map(|name| [idna::domain_to_unicode(&name).0, name]);
    for name in names.filter(|name| !name.is_empty()) {
        // Every part before the ending may be the name people know: `example` of `news.example.co.uk`.
        let parts = name.rsplit_once('.').map_or(name.as_str(), |(parts, _)| parts);
        let known = |label: &str| {
            label.chars().count() >= LABEL_MIN && !HOST_LABELS.contains(&label) && password.contains(label)
        };
        if password.contains(&name) || parts.split('.').any(known) {
            return "domain";
        }
    }
    "other"
}

#[cfg(test)]
mod tests {
    use super::class_of;

    #[test]
    fn a_password_is_only_ever_one_of_three_classes() {
        let domains = ["example.org".to_owned(), "mail.nyu-post.example".to_owned(), "abc.test".to_owned()];
        let class = |password: &str| class_of(password, "Scans7@example.org", &domains);
        for common in [
            "",
            "admin",
            "Admin123!",
            "P@ssw0rd",
            "password2024",
            "123456",
            "0000000",
            "654321",
            "scans",
            "scans7",
            "Scans2026!",
            "scans7@example.org",
            "1q2w3e4r",
            "!!",
        ] {
            assert_eq!(class(common), "common", "{common}");
        }
        for domain in ["Example2024", "xEXAMPLE.orgx", "nyu-post!", "1abc.test1"] {
            assert_eq!(class(domain), "domain", "{domain}");
        }
        for other in ["Seifenblase-Wanderweg-17", "839201", "xabcx-klar", "ümlaut-weg"] {
            assert_eq!(class(other), "other", "{other}");
        }
        // An international name, and one behind a longer host name.
        let domains = [idna::domain_to_ascii("nyupöst.example").unwrap(), "newsletter.acme.example".to_owned()];
        for (password, expected) in
            [("NyuPÖst-2024", "domain"), ("Acme-2024", "domain"), ("Newsletter-Abo-7", "other"), ("nyupost-7", "other")]
        {
            assert_eq!(class_of(password, "scans@example.org", &domains), expected, "{password}");
        }
        assert_eq!(class_of("nyupöst-7", "scans@xn--nyupst-zxa.example", &[]), "domain");
        assert_eq!(class_of("admin1", "no-address", &[]), "common");
        assert_eq!(class_of("irgendwas", "no-address", &[]), "other");
    }
}
