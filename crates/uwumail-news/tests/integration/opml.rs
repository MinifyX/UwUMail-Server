use uwumail_news::opml;

use crate::fixture;

#[test]
fn reads_folders_flattened() {
    let o = opml::read(&fixture("subs.opml")).unwrap();
    assert_eq!(o.feeds.len(), 1);
    assert_eq!(o.feeds[0].html_url.as_deref(), Some("https://a.example.com/"));
    assert_eq!(o.folders.len(), 1, "empty folders are dropped");
    let (name, feeds) = &o.folders[0];
    assert_eq!(name, "Tech");
    assert_eq!(feeds.len(), 2);
    assert_eq!(feeds[1].title, "C & D");
    assert_eq!(o.all_feeds().len(), 3);
}

#[test]
fn round_trips() {
    let o = opml::read(&fixture("subs.opml")).unwrap();
    let again = opml::read(opml::write(&o).as_bytes()).unwrap();
    assert_eq!(o, again);
}

#[test]
fn rejects_other_xml() {
    assert!(opml::read(b"<rss></rss>").is_err());
}

#[test]
fn deep_nesting_keeps_the_outermost_folder_and_stays_linear() {
    let depth = 20_000;
    let mut xml = String::from(r#"<opml><body><outline text="Outer">"#);
    for i in 0..depth {
        xml.push_str(&format!(r#"<outline xmlUrl="https://example.com/{i}">"#));
    }
    xml.push_str(&"</outline>".repeat(depth + 1));
    xml.push_str("</body></opml>");
    let started = std::time::Instant::now();
    let o = opml::read(xml.as_bytes()).unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(o.folders.len(), 1);
    assert_eq!(o.folders[0].1.len(), depth);
}
