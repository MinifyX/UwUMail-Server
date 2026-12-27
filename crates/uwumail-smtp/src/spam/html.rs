//! Just enough HTML reading for the spam rules: the links with the text a reader sees on them, and
//! how much text is kept out of sight. HTML in mail is often broken, so this never fails; it reads
//! what it can, and only the first part of very long HTML. Every loop moves forward through the
//! HTML, so reading takes time in proportion to its length, whatever it holds.

use std::collections::HashMap;

/// HTML beyond this is not read. A trick needs to sit early enough to matter to a reader anyway.
const MAX_HTML: usize = 2 * 1024 * 1024;
const MAX_ANCHORS: usize = 200;

/// Elements that have no end tag, so they never hold text.
const VOID: &[&str] =
    &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

/// Elements that stand apart from the text around them. Any other tag leaves a word in one piece, so
/// `bank.<b>example</b>` on a link still names a site.
const APART: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "br",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Anchor {
    pub href: String,
    /// The text a reader sees on the link, with whitespace collapsed.
    pub text: String,
}

#[derive(Debug, Default)]
pub(crate) struct Html {
    pub anchors: Vec<Anchor>,
    /// Letters, digits and other visible characters inside elements a reader cannot see.
    pub hidden_chars: usize,
}

struct Open {
    name: String,
    hidden: bool,
}

pub(crate) fn read(html: &str) -> Html {
    let mut end = html.len().min(MAX_HTML);
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let html = &html[..end];
    let bytes = html.as_bytes();

    let mut out = Html::default();
    let mut stack: Vec<Open> = Vec::new();
    // How many elements of each name are open, so a closing tag with nothing to close does not
    // search the whole stack (security-audit-0.16.0 SMTP-2).
    let mut open_names: HashMap<String, usize> = HashMap::new();
    let mut hidden_open = 0usize;
    let mut anchor: Option<usize> = None;
    let mut pos = 0;

    while pos < bytes.len() {
        let Some(offset) = html[pos..].find('<') else {
            text(&html[pos..], hidden_open > 0, anchor, &mut out);
            break;
        };
        text(&html[pos..pos + offset], hidden_open > 0, anchor, &mut out);
        pos += offset;
        let rest = &html[pos..];

        if rest.starts_with("<!--") {
            pos += rest.find("-->").map_or(rest.len(), |at| at + 3);
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            pos += rest.find('>').map_or(rest.len(), |at| at + 1);
            continue;
        }
        let closing = rest.starts_with("</");
        let name_start = if closing { 2 } else { 1 };
        let name_len = rest[name_start..].bytes().take_while(u8::is_ascii_alphanumeric).count();
        if name_len == 0 {
            // A lone "<" in text.
            text("<", hidden_open > 0, anchor, &mut out);
            pos += 1;
            continue;
        }
        let name = rest[name_start..name_start + name_len].to_ascii_lowercase();
        let (attributes, tag_len, self_closing) = attributes(&rest[name_start + name_len..]);
        pos += name_start + name_len + tag_len;
        if APART.contains(&name.as_str()) {
            text(" ", false, anchor, &mut out);
        }

        if closing {
            if open_names.get(&name).is_some_and(|count| *count > 0)
                && let Some(at) = stack.iter().rposition(|open| open.name == name)
            {
                for open in stack.drain(at..) {
                    if open.hidden {
                        hidden_open -= 1;
                    }
                    if open.name == "a" {
                        anchor = None;
                    }
                    if let Some(count) = open_names.get_mut(&open.name) {
                        *count -= 1;
                    }
                }
            }
            continue;
        }

        if name == "script" || name == "style" {
            // Their content is not text anyone reads.
            let close = format!("</{name}");
            pos += find_ignoring_case(&bytes[pos..], close.as_bytes()).unwrap_or(html.len() - pos);
            continue;
        }
        if name == "a"
            && let Some((_, href)) = attributes.iter().find(|(key, _)| key == "href")
            && out.anchors.len() < MAX_ANCHORS
        {
            out.anchors.push(Anchor { href: decode_entities(href.trim()), text: String::new() });
            anchor = Some(out.anchors.len() - 1);
        }
        if self_closing || VOID.contains(&name.as_str()) {
            continue;
        }
        let hidden = is_hidden(&attributes);
        if hidden {
            hidden_open += 1;
        }
        *open_names.entry(name.clone()).or_default() += 1;
        stack.push(Open { name, hidden });
    }

    for anchor in &mut out.anchors {
        anchor.text = anchor.text.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    out
}

/// Where `needle` (ASCII, lower case) first appears in `haystack`, in any case, without copying
/// the rest of the part for every `<style>` or `<script>` (security-audit-0.16.0 SMTP-2).
fn find_ignoring_case(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let first = *needle.first()?;
    memchr::memchr_iter(first, haystack)
        .find(|&at| haystack[at..].get(..needle.len()).is_some_and(|head| head.eq_ignore_ascii_case(needle)))
}

fn text(raw: &str, hidden: bool, anchor: Option<usize>, out: &mut Html) {
    // Text that is neither hidden nor on a link counts for nothing here.
    if raw.is_empty() || (!hidden && anchor.is_none()) {
        return;
    }
    let decoded = decode_entities(raw);
    if hidden {
        out.hidden_chars += decoded.chars().filter(|c| !c.is_whitespace()).count();
    } else if let Some(index) = anchor {
        let text = &mut out.anchors[index].text;
        if text.len() < 1000 {
            text.push_str(&decoded);
        }
    }
}

/// The attributes of a tag after its name, how many bytes the rest of the tag takes up to and
/// including the `>`, and whether it ends with `/>`.
fn attributes(rest: &str) -> (Vec<(String, String)>, usize, bool) {
    let bytes = rest.as_bytes();
    let mut found = Vec::new();
    let mut pos = 0;
    let mut self_closing = false;
    loop {
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/') {
            self_closing = bytes[pos] == b'/';
            pos += 1;
        }
        if pos >= bytes.len() {
            return (found, pos, self_closing);
        }
        if bytes[pos] == b'>' {
            return (found, pos + 1, self_closing);
        }
        self_closing = false;
        let name_start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && !matches!(bytes[pos], b'=' | b'>' | b'/') {
            pos += 1;
        }
        let name = rest[name_start..pos].to_ascii_lowercase();
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let mut value = String::new();
        if pos < bytes.len() && bytes[pos] == b'=' {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && matches!(bytes[pos], b'"' | b'\'') {
                let quote = bytes[pos];
                let start = pos + 1;
                let end = rest[start..].bytes().position(|b| b == quote).map_or(bytes.len(), |at| start + at);
                value = rest[start..end].to_owned();
                pos = (end + 1).min(bytes.len());
            } else {
                let start = pos;
                while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() && bytes[pos] != b'>' {
                    pos += 1;
                }
                value = rest[start..pos].to_owned();
            }
        }
        if !name.is_empty() {
            found.push((name, value));
        }
    }
}

/// Whether an element keeps its content out of sight: the `hidden` attribute, or a style that
/// shows nothing (`display: none`, `visibility: hidden`, a zero font size or opacity, or a zero
/// height with the overflow cut off, the usual way to hide a preview line).
fn is_hidden(attributes: &[(String, String)]) -> bool {
    if attributes.iter().any(|(key, _)| key == "hidden") {
        return true;
    }
    let Some((_, style)) = attributes.iter().find(|(key, _)| key == "style") else { return false };
    let style: String = style.to_ascii_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    let value =
        |property: &str| style.split(';').find_map(|declaration| declaration.strip_prefix(property)?.strip_prefix(':'));
    let zero = |property: &str| {
        value(property).is_some_and(|value| {
            let number: String = value.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            number.parse::<f32>().is_ok_and(|n| n == 0.0)
        })
    };
    value("display").is_some_and(|v| v.starts_with("none"))
        || value("visibility").is_some_and(|v| v.starts_with("hidden"))
        || zero("font-size")
        || zero("opacity")
        || (zero("max-height") && value("overflow").is_some_and(|v| v.starts_with("hidden")))
}

/// Decodes the character references mail HTML uses; anything unknown stays as it is.
pub(crate) fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // A reference is short: the `;` is looked for only that far, not to the end of the text for
        // every `&` (security-audit-0.16.0 SMTP-2).
        let decoded = rest.bytes().skip(1).take(11).position(|byte| byte == b';').and_then(|end| {
            let name = &rest[1..1 + end];
            let character = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => number.parse().ok()?,
                    };
                    char::from_u32(code)
                }
            }?;
            Some((character, end + 2))
        });
        match decoded {
            Some((character, len)) => {
                out.push(character);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `read` on HTML built to make it slow, and checks it stays fast
    /// (security-audit-0.16.0 SMTP-2).
    fn quick(html: &str) -> Html {
        let started = std::time::Instant::now();
        let read = read(html);
        // Generous for slow, busy test machines: a quadratic scan takes minutes.
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "took {:?}", started.elapsed());
        read
    }

    #[test]
    fn many_style_elements_are_skipped_without_copying() {
        // Each <style> used to copy the rest of the part to find its end.
        let html = format!("{}<a href=\"https://shop.example/\">Shop</a>", "<STYLE>p{}</Style>".repeat(100_000));
        assert!(html.len() < MAX_HTML);
        assert_eq!(quick(&html).anchors.len(), 1);
        assert_eq!(quick(&"<style>".repeat(200_000)).anchors.len(), 0);
    }

    #[test]
    fn closing_tags_without_an_open_element_are_cheap() {
        // Each </i> used to search the whole stack of unclosed <b>.
        let html = format!("<i>{}{}</i><p hidden>versteckt</p>", "<b>".repeat(100_000), "</u>".repeat(100_000));
        let read = quick(&html);
        assert_eq!(read.hidden_chars, "versteckt".len());
    }

    #[test]
    fn ampersands_without_a_semicolon_are_cheap() {
        // Each & used to look for a ; to the end of the text.
        let html = format!("<a href=\"https://shop.example/?a&amp;b\">{}&amp;</a>", "&".repeat(1_000_000));
        let read = quick(&html);
        assert_eq!(read.anchors[0].href, "https://shop.example/?a&b");
        assert!(read.anchors[0].text.starts_with("&&&"));
        let hidden = quick(&format!("<div hidden>{}</div>", "&".repeat(1_000_000)));
        assert_eq!(hidden.hidden_chars, 1_000_000);
    }

    fn anchors(html: &str) -> Vec<(String, String)> {
        read(html).anchors.into_iter().map(|anchor| (anchor.href, anchor.text)).collect()
    }

    #[test]
    fn links_come_with_the_text_a_reader_sees() {
        let html = r#"<p>Hallo <A HREF="https://evil.example/login?a=1&amp;b=2"><b>www.bank.example</b></A> und
            <a href=https://shop.example/>Zum&nbsp;Shop</a></p>"#;
        assert_eq!(
            anchors(html),
            vec![
                ("https://evil.example/login?a=1&b=2".into(), "www.bank.example".into()),
                ("https://shop.example/".into(), "Zum Shop".into()),
            ]
        );
    }

    #[test]
    fn a_link_text_stays_in_one_piece_across_inline_tags() {
        for inner in [
            "bank.<b>example</b>",
            "bank<!-- x -->.example",
            "<span>b</span>ank<i>.</i>example",
            "bank<span hidden>x</span>.example",
        ] {
            let html = format!(r#"<a href="https://a.example">{inner}</a>"#);
            assert_eq!(anchors(&html)[0].1, "bank.example", "{inner}");
        }
        let cells = r#"<a href="https://a.example"><div>Zum</div><div>Shop</div>jetzt<br>los</a>"#;
        assert_eq!(anchors(cells)[0].1, "Zum Shop jetzt los");
    }

    #[test]
    fn broken_html_is_read_as_far_as_it_goes() {
        let found = anchors(r#"</div><a href="https://a.example">eins <a href='https://b.example'>zwei</div> drei"#);
        assert_eq!(found[0], ("https://a.example".into(), "eins".into()));
        assert_eq!(found[1].0, "https://b.example");
        assert!(found[1].1.starts_with("zwei"), "{found:?}");
        // Cut off in the middle of a tag, or angle brackets that are no tags: no panic, no link.
        assert!(read("<a href=\"https://c.example").anchors.len() <= 1);
        assert!(read("1 < 2 > 0 & plain & text <").anchors.is_empty());
    }

    #[test]
    fn scripts_styles_and_comments_are_not_text() {
        let html = r#"<style>a { color: red }</style><script>document.write('<a href="https://x.example">x</a>')</script>
            <!-- <a href="https://y.example">y</a> --><a href="https://z.example">z</a>"#;
        assert_eq!(anchors(html), vec![("https://z.example".into(), "z".into())]);
    }

    #[test]
    fn hidden_text_is_counted() {
        let visible = read(r#"<div style="font-size: 0.8em">sichtbar</div><p>auch</p>"#);
        assert_eq!(visible.hidden_chars, 0);
        let hidden = read(concat!(
            r#"<div style="display:none">zehn Zeichen</div>"#,
            r#"<span style="FONT-SIZE: 0px">abc</span>"#,
            r#"<p hidden>de</p>"#,
            r#"<div style="max-height:0; overflow: hidden"><b>fg</b></div>"#,
            r#"<div style="opacity:0">h</div><br><div>sichtbar</div>"#,
        ));
        assert_eq!(hidden.hidden_chars, "zehnZeichen".len() + 3 + 2 + 2 + 1);
    }

    #[test]
    fn entities_decode_and_unknown_ones_stay() {
        assert_eq!(decode_entities("a &amp; b &#x41;&#66; &unknown; &"), "a & b AB &unknown; &");
    }
}
