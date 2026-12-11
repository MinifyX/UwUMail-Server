use uwumail_news::fulltext;

use crate::fake::{ok, serve};

const PAGE: &str = r#"<!doctype html><html><head><title>Ein Artikel</title></head><body>
<nav><a href="/">Start</a> <a href="/archiv">Archiv</a></nav>
<article><h1>Ein Artikel</h1>
<p>Der erste Absatz erzählt, worum es geht, und ist lang genug, dass Readability ihn für Inhalt hält. Er hat
mehrere Sätze, Kommas, und noch mehr Text, damit die Bewertung stimmt.</p>
<p>Der zweite Absatz geht weiter, mit einem <a href="/mehr">Link</a> und einem Bild <img src="/bild.jpg">,
und wieder genug Text, Kommas, Sätze und Wörter, damit er dazugehört.</p>
<p>Der dritte Absatz schließt ab, ebenfalls lang, mit Kommas, Sätzen und allem, was ein Absatz so braucht.</p>
</article>
<footer>Impressum, Datenschutz, Cookies</footer></body></html>"#;

#[tokio::test]
async fn keeps_the_main_content_with_absolute_links() {
    let fake = serve(|_| ok("text/html; charset=utf-8", "", PAGE.as_bytes())).await;
    let base = format!("http://news.example.com:{}", fake.address.port());
    let fetcher = crate::fetch::named(&fake, "news.example.com");
    let html = fulltext::fetch(&fetcher, &format!("{base}/artikel")).await.unwrap();
    assert!(html.contains("erste Absatz erzählt"), "{html}");
    assert!(html.contains(&format!("{base}/bild.jpg")), "{html}");
    assert!(!html.contains("Impressum"), "{html}");
}

#[test]
fn reads_the_charset_the_server_names() {
    let latin1: Vec<u8> = PAGE.chars().map(|c| c as u32 as u8).collect();
    let html = fulltext::extract(&latin1, "text/html; charset=ISO-8859-1", "https://news.example.com/a").unwrap();
    assert!(html.contains("erzählt"), "{html}");
}
