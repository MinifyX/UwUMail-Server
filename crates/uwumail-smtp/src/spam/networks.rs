//! Which country and network operator an address belongs to, for the honeypot's log (docs/honeypot.md):
//! looked up in a downloaded list only, so no address ever leaves the server. The list stays packed on
//! disk and is read through once for the addresses asked about.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flate2::read::MultiGzDecoder;
use serde::Serialize;
use uwumail_store::{clean_foreign_text, is_outside_address};

use super::feeds::{Feed, feed};
use crate::{Context, Smtp};

pub(crate) const KEY: &str = "ip2asn";
/// In `cache/`, which backups leave out.
const FILE: &str = "ip2asn-combined.tsv.gz";
/// 55 MB in December 2026.
const UNPACKED_MAX: u64 = 256 * 1024 * 1024;
const LINE_MAX: u64 = 4096;
/// Answers are kept this long; the page asks for the same addresses every few seconds.
const KEPT: Duration = Duration::from_secs(3600);
const KEPT_MAX: usize = 10_000;

/// Where an address comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Origin {
    /// ISO 3166 code, or empty.
    pub country: String,
    pub asn: u32,
    pub operator: String,
}

/// Recent answers and since when they are kept; `None` for an address that is not on the list.
#[derive(Default)]
pub(crate) struct Origins {
    since: Option<Instant>,
    found: HashMap<IpAddr, Option<Origin>>,
}

fn path(ctx: &Context) -> PathBuf {
    ctx.store.data_dir().join("cache").join(FILE)
}

/// Whether the list is there; without it, an unchanged one has to be fetched all the same.
pub(crate) fn stored(ctx: &Context) -> bool {
    path(ctx).is_file()
}

/// Reads the packed list and calls `each` for every range somebody announces. Returns how many there are.
fn scan(packed: impl Read, mut each: impl FnMut(IpAddr, IpAddr, &mut dyn FnMut() -> Origin)) -> Result<usize, String> {
    let mut reader = BufReader::new(MultiGzDecoder::new(packed).take(UNPACKED_MAX));
    let (mut line, mut read, mut count) = (Vec::new(), 0, 0);
    loop {
        line.clear();
        let length = (&mut reader)
            .take(LINE_MAX)
            .read_until(b'\n', &mut line)
            .map_err(|err| format!("unpacking failed: {err}"))? as u64;
        read += length;
        if read >= UNPACKED_MAX || (length == LINE_MAX && line.last() != Some(&b'\n')) {
            return Err("the list or a line in it is too long".into());
        }
        if length == 0 {
            return Ok(count);
        }
        let text = String::from_utf8_lossy(&line);
        let mut fields = text.trim_end().splitn(5, '\t');
        let mut address = || fields.next()?.parse::<IpAddr>().ok();
        let (Some(start), Some(end)) = (address(), address()) else { continue };
        // Number 0 stands for "Not routed".
        let Some(asn) = fields.next().and_then(|asn| asn.parse::<u32>().ok()).filter(|asn| *asn != 0) else { continue };
        let country = fields.next().unwrap_or_default();
        let operator = fields.next().unwrap_or_default();
        count += 1;
        each(start, end, &mut || Origin {
            // "None" and "Unknown" are no codes.
            country: Some(country)
                .filter(|code| code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase()))
                .unwrap_or_default()
                .to_owned(),
            asn,
            operator: clean_foreign_text(operator),
        });
    }
}

/// Checks a freshly fetched list and puts it in place of the old one. Returns how many ranges it has.
pub(crate) async fn replace(ctx: &Context, packed: Vec<u8>) -> Result<usize, String> {
    let path = path(ctx);
    let count = tokio::task::spawn_blocking(move || {
        let count = scan(packed.as_slice(), |_, _, _| {})?;
        if count == 0 {
            return Err("the list has no usable entries; maybe its format changed".to_owned());
        }
        let save = || {
            std::fs::create_dir_all(path.parent().expect("a file in cache/"))?;
            let fresh = path.with_extension("new");
            std::fs::write(&fresh, &packed)?;
            std::fs::rename(&fresh, &path)
        };
        save().map_err(|err| format!("saving the list failed: {err}"))?;
        Ok(count)
    })
    .await
    .map_err(|err| err.to_string())??;
    *ctx.origins.lock().await = Origins::default();
    Ok(count)
}

fn look_up(path: &Path, mut wanted: Vec<IpAddr>) -> Result<Vec<(IpAddr, Origin)>, String> {
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    wanted.sort_unstable();
    let mut found = Vec::new();
    scan(file, |start, end, origin| {
        let first = wanted.partition_point(|ip| *ip < start);
        let count = wanted[first..].partition_point(|ip| *ip <= end);
        // Taken out once found, so a broken list that names an address over and over costs nothing.
        found.extend(wanted.drain(first..first + count).map(|ip| (ip, origin())));
    })?;
    Ok(found)
}

/// Whether the list waits for the first decoy or bait: only they need it.
pub(crate) async fn waits_for_trap(ctx: &Context, feed: &Feed) -> bool {
    feed.key == KEY && !ctx.store.has_honeypot_traps().await.unwrap_or(false)
}

impl Smtp {
    /// Whether a built-in list is only fetched once there is a honeypot decoy or bait, and there is none.
    pub async fn feed_waits_for_trap(&self, feed: &Feed) -> bool {
        waits_for_trap(&self.inner, feed).await
    }

    /// The country and network operator of each of `addresses` on the local list. Addresses in the house,
    /// unknown ones and those of a server without the list are left out.
    pub async fn origins(&self, addresses: impl IntoIterator<Item = IpAddr>) -> HashMap<IpAddr, Origin> {
        let ctx = &self.inner;
        let on = feed(KEY).is_some_and(|feed| feed.active(&ctx.live().spam.feeds));
        if !on || !stored(ctx) {
            return HashMap::new();
        }
        let addresses: Vec<IpAddr> = addresses.into_iter().filter(|ip| is_outside_address(*ip)).collect();
        // Held while reading, so two open pages do not both read the list.
        let mut origins = ctx.origins.lock().await;
        if origins.since.is_none_or(|since| since.elapsed() > KEPT) || origins.found.len() > KEPT_MAX {
            *origins = Origins { since: Some(Instant::now()), found: HashMap::new() };
        }
        let mut missing: Vec<IpAddr> = addresses.iter().filter(|ip| !origins.found.contains_key(ip)).copied().collect();
        missing.sort_unstable();
        missing.dedup();
        if !missing.is_empty() {
            let (path, wanted) = (path(ctx), missing.clone());
            let found = tokio::task::spawn_blocking(move || look_up(&path, wanted)).await;
            let found = found.unwrap_or_else(|err| Err(err.to_string())).unwrap_or_else(|error| {
                tracing::warn!(%error, "reading the list of networks failed");
                Vec::new()
            });
            origins.found.extend(missing.into_iter().map(|ip| (ip, None)));
            origins.found.extend(found.into_iter().map(|(ip, origin)| (ip, Some(origin))));
        }
        addresses.into_iter().filter_map(|ip| Some((ip, origins.found.get(&ip)?.clone()?))).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn pack(text: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(text).unwrap();
        gz.finish().unwrap()
    }

    /// Fetches the real list: `cargo test -p uwumail-smtp --lib real_network -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "reaches the internet"]
    async fn the_real_network_list_can_be_fetched_and_read() {
        let dir = tempfile::tempdir().unwrap();
        let store = uwumail_store::Store::open(dir.path()).await.unwrap();
        let settings = crate::SmtpSettings {
            hostname: "mail.example.org".into(),
            smtp: Default::default(),
            spam: Default::default(),
            delivery: Default::default(),
            tone: Default::default(),
            server_tls: None,
        };
        let smtp = Smtp::without_dns(store.clone(), settings).unwrap();
        let count = smtp.refresh_feed(feed(KEY).unwrap()).await.unwrap();
        assert!(count > 100_000, "only {count} ranges");
        let state = store.feed_states().await.unwrap().remove(0);
        assert_eq!((state.entries as usize, state.error), (count, None));
        assert_eq!(smtp.refresh_feed(feed(KEY).unwrap()).await, Ok(0), "unchanged the second time");
        let started = Instant::now();
        assert!(smtp.origins(["203.0.113.9".parse().unwrap()]).await.is_empty());
        eprintln!("{count} ranges, looked up in {:?}, validator {:?}", started.elapsed(), state.validator);
    }

    #[test]
    fn addresses_are_found_in_their_range_and_broken_lists_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.gz");
        let list = "192.0.2.0\t192.0.2.255\t0\tNone\tNot routed\n\
            198.51.100.0\t198.51.100.127\t64496\tDE\tNYU-NET - Nyu\u{202E} Hosting\n\
            198.51.100.128\t198.51.100.255\t64497\tNone\t\n\
            198.51.100.0\t198.51.100.255\t64499\tFR\tOverlapping\n\
            198.51.100.255\t198.51.100.0\t64500\tFR\tBackwards\n\
            garbage\n\
            2001:db8::\t2001:db8:0:ffff:ffff:ffff:ffff:ffff\t64498\tNL\tV6 Net\n";
        std::fs::write(&path, pack(list.as_bytes())).unwrap();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let asked = ["2001:db8::9", "198.51.100.127", "203.0.113.9", "198.51.100.128", "192.0.2.1", "2001:db8:1::1"];
        let mut found = look_up(&path, asked.map(ip).to_vec()).unwrap();
        found.sort_by_key(|(ip, _)| *ip);
        let origin =
            |country: &str, asn, operator: &str| Origin { country: country.into(), asn, operator: operator.into() };
        assert_eq!(
            found,
            [
                (ip("198.51.100.127"), origin("DE", 64496, "NYU-NET - Nyu Hosting")),
                (ip("198.51.100.128"), origin("", 64497, "")),
                (ip("2001:db8::9"), origin("NL", 64498, "V6 Net")),
            ]
        );

        let packed = pack(list.as_bytes());
        assert_eq!(scan(packed.as_slice(), |_, _, _| {}), Ok(5));
        assert!(scan(&packed[..packed.len() - 12], |_, _, _| {}).is_err(), "cut off");
        assert!(scan(&b"<html>error</html>"[..], |_, _, _| {}).is_err(), "not packed");
        assert!(scan(pack(&vec![b'x'; 10_000]).as_slice(), |_, _, _| {}).is_err(), "an endless line");
        assert!(look_up(&dir.path().join("none.gz"), vec![]).is_err());
    }
}
