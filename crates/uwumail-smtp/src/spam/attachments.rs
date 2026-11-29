//! Attachments that are a common way in for malware and fake login pages: programs, Office files with
//! macros and web pages, also inside zip archives, and names dressed up as something harmless. The
//! endings are the ones the UwUMail apps ask about before opening a file.

use std::io::Cursor;

use mail_parser::{Message, MimeHeaders};

use super::Hit;

/// Files that run code when opened: programs, scripts, installers, shortcuts, disk images and app
/// packages.
const PROGRAMS: &[&str] = &[
    "exe",
    "com",
    "bat",
    "cmd",
    "msi",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appref-ms",
    "application",
    "msp",
    "mst",
    "scr",
    "pif",
    "cpl",
    "lnk",
    "url",
    "reg",
    "inf",
    "ins",
    "isp",
    "hta",
    "chm",
    "hlp",
    "msc",
    "scf",
    "settingcontent-ms",
    "library-ms",
    "diagcab",
    "gadget",
    "js",
    "jse",
    "vbs",
    "vbe",
    "wsf",
    "wsh",
    "wsc",
    "sct",
    "ps1",
    "ps1xml",
    "ps2",
    "psc1",
    "psd1",
    "psm1",
    "jar",
    "jnlp",
    "app",
    "dmg",
    "pkg",
    "command",
    "sh",
    "run",
    "appimage",
    "deb",
    "rpm",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "apk",
    "apks",
    "apkm",
    "xapk",
    "aab",
];

/// Office files that can carry macros or pull in outside data.
const MACROS: &[&str] =
    &["docm", "dotm", "xlsm", "xltm", "xlam", "xll", "pptm", "potm", "ppam", "sldm", "one", "iqy", "slk"];

/// Web pages as attachments, a favourite way to bring a fake login page past link checks. XHTML
/// and XSLT render (and script) like one in a browser; plain xml is left out, since e-invoices
/// (XRechnung, ZUGFeRD) come as .xml every day.
const WEB_PAGES: &[&str] = &["html", "htm", "xhtml", "xht", "xsl", "xslt", "shtml", "mht", "mhtml"];

/// Documents an advertiser attaches as a "catalogue".
const DOCUMENTS: &[&str] = &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "odp", "rtf"];

/// Endings a disguised program pretends to have.
const HARMLESS_LOOKING: &[&str] = &[
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "txt", "rtf", "jpg", "jpeg", "png", "gif", "mp3", "mp4",
];

/// Zip archives larger than this are not opened, and neither are ones with more entries.
const MAX_ZIP: usize = 25 * 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 10_000;
/// How each entry of a zip archive's central directory begins.
const CENTRAL_DIRECTORY_ENTRY: &[u8] = b"PK\x01\x02";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Program,
    Macro,
    WebPage,
    Other,
}

// Characters that reverse how text is shown, e.g. to show `rechnung\u{202E}fdp.exe` as "rechnungexe.pdf".
use crate::headers::is_bidi_control;

/// A file name as it can be shown in a log: no direction tricks, no control characters, not too long.
fn shown(name: &str) -> String {
    name.chars().filter(|c| !is_bidi_control(*c)).map(|c| if c.is_control() { ' ' } else { c }).take(100).collect()
}

/// The ending Windows would go by: it ignores trailing dots and spaces, so "tool.exe. " is tool.exe.
fn ending(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !is_bidi_control(*c)).collect();
    let name = name.rsplit(['/', '\u{5c}']).next().unwrap_or_default().trim_end_matches(['.', ' ']);
    name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase())
}

fn kind(name: &str) -> Kind {
    match ending(name) {
        Some(ending) if PROGRAMS.contains(&ending.as_str()) => Kind::Program,
        Some(ending) if MACROS.contains(&ending.as_str()) => Kind::Macro,
        Some(ending) if WEB_PAGES.contains(&ending.as_str()) => Kind::WebPage,
        _ => Kind::Other,
    }
}

/// A name dressed up as something else: direction marks that turn the ending around, a harmless-looking
/// ending right before the real one ("rechnung.pdf.exe"), or a long gap of spaces that pushes the real
/// ending out of view ("rechnung.pdf          .exe").
fn is_disguised(name: &str) -> bool {
    if name.chars().any(is_bidi_control) {
        return true;
    }
    let trimmed = name.trim_end_matches(['.', ' ']);
    let Some((stem, _)) = trimmed.rsplit_once('.') else { return false };
    if stem.ends_with("   ") {
        return true;
    }
    stem.trim_end()
        .rsplit_once('.')
        .is_some_and(|(_, inner)| HARMLESS_LOOKING.contains(&inner.to_ascii_lowercase().as_str()))
}

/// What [`program_in_zip`] answers for an archive too crowded to look into.
const TOO_MANY_ENTRIES: &str = "too many entries";

/// The first program or macro file inside a zip archive, read from its directory without unpacking.
/// Encrypted archives still show their file names, so they are covered too.
fn program_in_zip(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_ZIP {
        return None;
    }
    // Opening the archive reads its whole directory into memory, so the entries are counted
    // first: every one starts with this signature, and an archive can hold no more of them than
    // that (security audit 2026-11 N-09). So many entries are suspect in themselves: they could
    // hide a program from this check.
    if memchr::memmem::find_iter(bytes, CENTRAL_DIRECTORY_ENTRY).take(MAX_ZIP_ENTRIES + 1).count() > MAX_ZIP_ENTRIES {
        return Some(TOO_MANY_ENTRIES.into());
    }
    let archive = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Some(TOO_MANY_ENTRIES.into());
    }
    // A name zip cannot decode is skipped; the extension check needs readable text anyway.
    let found = archive.file_names().flatten().find(|name| matches!(kind(name), Kind::Program | Kind::Macro))?;
    Some(shown(&found))
}

fn once(hits: &mut Vec<Hit>, rule: &'static str, points: f32, detail: String) {
    if !hits.iter().any(|hit| hit.rule == rule) {
        hits.push(Hit { rule, points, detail: Some(detail) });
    }
}

pub(crate) fn judge(message: &Message<'_>) -> Vec<Hit> {
    let mut hits = Vec::new();
    // Newsletters link to what they offer; a mailing that says of itself it is one and still carries a
    // document is how cold advertising brings its "catalogue". An invoice sent that way gets the
    // points too and stays under the junk score on them alone.
    let mailing = message.header_raw("List-Unsubscribe").is_some()
        || message.header_raw("Precedence").is_some_and(|value| value.trim().eq_ignore_ascii_case("bulk"));
    for part in message.attachments() {
        let Some(name) = part.attachment_name() else { continue };
        if mailing && ending(name).is_some_and(|ending| DOCUMENTS.contains(&ending.as_str())) {
            once(&mut hits, "MAILING_WITH_DOCUMENT", 3.5, shown(name));
        }
        let zipped = ending(name).as_deref() == Some("zip")
            || part.content_type().is_some_and(|ct| ct.subtype().is_some_and(|sub| sub.contains("zip")));
        judge_one(&mut hits, name, zipped, part.contents());
    }
    // What winmail.dat carries is as much an attachment as the rest.
    if message.attachments().any(|part| uwumail_store::tnef::stream(part).is_some()) {
        for decoded in uwumail_store::tnef::decode(message) {
            // And so is what the messages attached in it carry (as `Decoded::names` walks them).
            let mut work = vec![&decoded.message];
            while let Some(inner) = work.pop() {
                for attachment in &inner.attachments {
                    if let Some(embedded) = &attachment.embedded {
                        work.push(embedded);
                    }
                    let Some(name) = &attachment.name else { continue };
                    let zipped = ending(name).as_deref() == Some("zip") || attachment.mime_type.contains("zip");
                    judge_one(&mut hits, name, zipped, &attachment.data);
                }
            }
        }
    }
    hits
}

fn judge_one(hits: &mut Vec<Hit>, name: &str, zipped: bool, contents: &[u8]) {
    let kind = kind(name);
    match kind {
        Kind::Program => once(hits, "EXECUTABLE_ATTACHMENT", 3.0, shown(name)),
        Kind::Macro => once(hits, "MACRO_ATTACHMENT", 2.0, shown(name)),
        Kind::WebPage => once(hits, "HTML_ATTACHMENT", 1.5, shown(name)),
        Kind::Other => {}
    }
    if matches!(kind, Kind::Program | Kind::Macro) && is_disguised(name) {
        once(hits, "DISGUISED_ATTACHMENT", 2.0, shown(name));
    }
    match program_in_zip(contents) {
        // Big archives are mostly harmless, so not having looked is worth far less than a find (R29-07).
        Some(inside) if zipped && inside == TOO_MANY_ENTRIES => {
            once(hits, "ARCHIVE_UNCHECKED", 0.5, format!("{}: {inside}", shown(name)));
        }
        Some(inside) if zipped => once(hits, "ARCHIVE_WITH_PROGRAM", 3.0, format!("{}: {inside}", shown(name))),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use base64::Engine;
    use mail_parser::MessageParser;

    use super::*;

    /// A message with these attachments, each given as (file name, content).
    fn message_with(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut raw = String::from(
            "From: a@example.com\r\nSubject: Rechnung\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nAnbei.\r\n",
        );
        for (name, content) in files {
            let encoded = base64::engine::general_purpose::STANDARD.encode(content);
            raw.push_str(&format!(
                "--b\r\nContent-Type: application/octet-stream\r\n\
                 Content-Disposition: attachment; filename=\"{name}\"\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n"
            ));
        }
        raw.push_str("--b--\r\n");
        raw.into_bytes()
    }

    fn rules(raw: &[u8]) -> Vec<&'static str> {
        let message = MessageParser::default().parse(raw).unwrap();
        judge(&message).into_iter().map(|hit| hit.rule).collect()
    }

    #[test]
    fn a_mailing_that_carries_a_document_is_noticed() {
        let plain = message_with(&[("Katalog.pdf", b"%PDF")]);
        assert!(rules(&plain).is_empty(), "a document in ordinary mail is nothing");
        let as_mailing = |header: &str, file: &str| {
            let raw = String::from_utf8(message_with(&[(file, b"%PDF")])).unwrap();
            rules(format!("{header}\r\n{raw}").as_bytes())
        };
        assert_eq!(
            as_mailing("List-Unsubscribe: <https://shop.example/out>", "Katalog.PDF"),
            ["MAILING_WITH_DOCUMENT"]
        );
        assert_eq!(as_mailing("Precedence: bulk", "Angebot.docx"), ["MAILING_WITH_DOCUMENT"]);
        assert!(as_mailing("Precedence: bulk", "bild.png").is_empty());
        assert!(as_mailing("Precedence: first-class", "Katalog.pdf").is_empty());
    }

    #[test]
    fn programs_macros_and_web_pages_count_once_each() {
        let raw = message_with(&[
            ("setup.exe", b"MZ"),
            ("tool.EXE. ", b"MZ"),
            ("umsatz.xlsm", b"PK"),
            ("login.html", b"<form>"),
        ]);
        assert_eq!(rules(&raw), ["EXECUTABLE_ATTACHMENT", "MACRO_ATTACHMENT", "HTML_ATTACHMENT"]);
        for name in ["login.xht", "rechnung.xsl", "rechnung.XSLT"] {
            assert_eq!(rules(&message_with(&[(name, b"<x/>")])), ["HTML_ATTACHMENT"], "{name}");
        }
        assert!(rules(&message_with(&[("xrechnung.xml", b"<x/>")])).is_empty(), "e-invoices are no web pages");
        assert!(rules(&message_with(&[("rechnung.pdf", b"%PDF"), ("foto.jpg", b"jpg")])).is_empty());
    }

    #[test]
    fn what_winmail_dat_carries_counts() {
        use uwumail_tnef::builder::{Props, Tnef, mime_with_winmail};
        let mut tnef = Tnef::new();
        tnef.attachment("setup.exe", b"MZ", &Props::new());
        let raw = mime_with_winmail("From: a@example.com\r\n", Some("Anbei."), &tnef.build());
        assert_eq!(rules(&raw), ["EXECUTABLE_ATTACHMENT"]);
    }

    #[test]
    fn what_messages_attached_in_winmail_dat_carry_counts() {
        use uwumail_tnef::builder::{Props, Tnef, mime_with_winmail};
        use uwumail_tnef::mapi::{self, IID_IMESSAGE};
        let mut inner = Tnef::new();
        inner.attachment("setup.exe", b"MZ", &Props::new());
        let mut middle = Tnef::new();
        middle.attachment(
            "Weitergeleitet",
            &[],
            &Props::new().long(mapi::PR_ATTACH_METHOD, 5).object(mapi::PR_ATTACH_DATA, &IID_IMESSAGE, &inner.build()),
        );
        let mut outer = Tnef::new();
        outer.attachment(
            "Weitergeleitet",
            &[],
            &Props::new().long(mapi::PR_ATTACH_METHOD, 5).object(mapi::PR_ATTACH_DATA, &IID_IMESSAGE, &middle.build()),
        );
        let raw = mime_with_winmail("From: a@example.com\r\n", Some("Anbei."), &outer.build());
        assert_eq!(rules(&raw), ["EXECUTABLE_ATTACHMENT"]);
    }

    #[test]
    fn dressed_up_names_are_noticed() {
        for name in ["rechnung.pdf.exe", "rechnung.pdf          .exe", "rechnung\u{202E}fdp.exe"] {
            assert_eq!(
                rules(&message_with(&[(name, b"MZ")])),
                ["EXECUTABLE_ATTACHMENT", "DISGUISED_ATTACHMENT"],
                "{name}"
            );
        }
        assert!(!is_disguised("version.2.exe"));
    }

    #[test]
    fn programs_inside_zip_archives_are_found_without_unpacking() {
        let zipped = |names: &[&str]| {
            let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for name in names {
                writer.start_file(*name, options).unwrap();
                writer.write_all(b"data").unwrap();
            }
            writer.finish().unwrap().into_inner()
        };
        let evil = zipped(&["liesmich.txt", "ordner/rechnung.js"]);
        assert_eq!(rules(&message_with(&[("rechnung.zip", &evil)])), ["ARCHIVE_WITH_PROGRAM"]);
        let fine = zipped(&["fotos/urlaub.jpg", "liste.xlsx"]);
        assert!(rules(&message_with(&[("fotos.zip", &fine)])).is_empty());
        // Not a zip at all: nothing to find, nothing to fail.
        assert!(rules(&message_with(&[("kaputt.zip", b"PK not really")])).is_empty());
        // Too many entries: refused before the directory is read, and suspect for that alone.
        let names: Vec<String> = (0..=MAX_ZIP_ENTRIES).map(|n| format!("{n}.txt")).collect();
        let crowded = zipped(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(program_in_zip(&crowded).as_deref(), Some(TOO_MANY_ENTRIES));
        assert_eq!(rules(&message_with(&[("gross.zip", &crowded)])), ["ARCHIVE_UNCHECKED"]);
        let few = zipped(&["a.txt", "b.js"]);
        assert_eq!(program_in_zip(&few).as_deref(), Some("b.js"));
    }
}
