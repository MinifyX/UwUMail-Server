//! Parsing and OPML against fixtures; fetching and full text against a fake server on 127.0.0.1. No
//! internet.

mod discover;
mod fake;
mod fetch;
mod fulltext;
mod opml;
mod parse;
mod schedule;

pub fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}
