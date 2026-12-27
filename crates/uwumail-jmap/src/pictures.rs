//! Pictures of senders, per address (docs/jmap-remote.md), and the Libravatar provider for this
//! server's own addresses (docs/profile-pictures.md).
//!
//! `pictureUrl` looks, in this order, for the reader's own contact photo, the picture of a person
//! here, a Face that came with DMARC-aligned mail, the sender's Libravatar picture, the logo of one of
//! our domains, and a company's logo. Masked addresses never get a picture from anyone but the
//! reader's own address book. Asked for one mail, a company's logo and a Libravatar picture show
//! only as far as that mail authenticated (docs/sender-logos.md).

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Extension;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uwumail_assist::{LOGO_GATE_BYTES, LogoGate, logo_gate};
use uwumail_smtp::avatars::libravatar_hashes;
use uwumail_smtp::pictures::{PictureSource, picture_domain};
use uwumail_smtp::profile_pictures::{self, contact_photo_type};
use uwumail_store::{AddressPicture, ContactPhoto, PictureOwner, Store, contact_photo};

use crate::auth::ClientInfo;
use crate::{Inner, Jmap};

/// What was found for an address.
pub(crate) enum Found {
    /// A person's picture (steps a to d): fills the circle, and changes whenever they change it.
    Person { media_type: String, bytes: Vec<u8> },
    /// A logo (steps e and f), with its kind, the domain it stands for and, for a company's, where
    /// it came from (`bimi` or `website`).
    Logo {
        media_type: String,
        bytes: Vec<u8>,
        kind: &'static str,
        domain: Option<String>,
        source: Option<&'static str>,
    },
}

/// What one mail lets its sender's picture be: which company logos, and whether a picture from
/// outside (Libravatar) may stand for the person (security-audit-0.51.0 SL-5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MailGate {
    pub logo: LogoGate,
    pub person: bool,
}

/// The picture for `email` as `account_id` sees it. `logo_only` looks only for logos; `offline`
/// asks nobody outside and takes only what is known already. `gate`, for a sender asked about for one
/// mail, says what that mail may show; `None` asks for none in particular.
pub(crate) async fn resolve(
    inner: &Inner,
    account_id: i64,
    email: &str,
    logo_only: bool,
    offline: bool,
    gate: Option<MailGate>,
) -> Option<Found> {
    let store = &inner.store;
    // a. The reader's own contact photo, even for a masked address: it is their own card.
    if !logo_only && let Some(card) = store.contact_card_with_photo(account_id, email).await.ok().flatten() {
        let (photo, media_type, crop) = match contact_photo(&card) {
            Some((ContactPhoto::Inline(bytes), crop)) => {
                let media_type = contact_photo_type(&bytes);
                (Some(bytes), media_type, crop)
            }
            Some((ContactPhoto::Remote(url), crop)) => {
                match inner.avatars.linked_photo(account_id, &url, offline).await {
                    Some(avatar) => (Some(avatar.bytes), Some(avatar.media_type), crop),
                    None => (None, None, None),
                }
            }
            None => (None, None, None),
        };
        if let (Some(bytes), Some(media_type)) = (photo, media_type) {
            // Apple's Contacts keep the whole photo and say which part to show.
            if let Some(crop) = crop
                && let Some((bytes, media_type)) = profile_pictures::crop_contact_photo(bytes.clone(), crop).await
            {
                return Some(Found::Person { media_type: media_type.to_owned(), bytes });
            }
            return Some(Found::Person { media_type: media_type.to_owned(), bytes });
        }
    }
    // b. Someone here, when they let people here see their picture.
    let local = match store.address_picture(email, logo_only).await {
        Ok(local) => local,
        Err(err) => {
            tracing::warn!(%err, "looking up a picture of this server failed");
            AddressPicture::Nothing
        }
    };
    let local = match local {
        AddressPicture::Masked => return None,
        AddressPicture::Person(picture) => {
            return Some(Found::Person { media_type: picture.media_type, bytes: picture.bytes });
        }
        other => other,
    };
    if !logo_only {
        // c. The newest Face from mail that passed DMARC for its From domain. Not for our own
        //    addresses: whether people here see their picture is step b's to decide, and a Face
        //    kept from their mail must not outlast turning it off.
        if local == AddressPicture::NotLocal
            && let Some((png, _)) = store.received_face(email).await.ok().flatten()
        {
            return Some(Found::Person { media_type: "image/png".into(), bytes: png });
        }
        // d. Libravatar, only where the sender's domain publishes it and never for our own domains;
        //    for one mail only when it authenticated as its From (security-audit-0.51.0 SL-5).
        if local == AddressPicture::NotLocal
            && gate.is_none_or(|gate| gate.person)
            && let Some(avatar) = inner.avatars.libravatar(email, offline).await
        {
            return Some(Found::Person { media_type: avatar.media_type.to_owned(), bytes: avatar.bytes });
        }
    }
    // e. The logo of one of our domains.
    if let AddressPicture::Logo(logo) = local {
        let domain = email.rsplit_once('@').map(|(_, domain)| domain.trim().to_ascii_lowercase());
        return Some(Found::Logo {
            media_type: logo.media_type,
            bytes: logo.bytes,
            kind: "logo",
            domain,
            source: None,
        });
    }
    // f. A company's logo or website icon, for one mail only as far as it authenticated; a mail
    //    that allows neither asks nobody.
    let gate = gate.map(|gate| gate.logo);
    if gate.is_some_and(|gate| !gate.bimi && !gate.website) {
        return None;
    }
    // A sending service's own logo never stands for the shops it sends for.
    if host(email).is_some_and(|host| sending_service(&host)) {
        return None;
    }
    let found = if offline { inner.pictures.cached(email) } else { inner.pictures.get(email).await };
    found
        .filter(|picture| {
            gate.is_none_or(|gate| match picture.source {
                PictureSource::Bimi => gate.bimi,
                PictureSource::Website => gate.website,
            })
        })
        .map(|picture| Found::Logo {
            media_type: picture.media_type.to_owned(),
            bytes: picture.bytes.to_vec(),
            kind: picture.kind.as_str(),
            domain: Some(picture.domain),
            source: Some(picture.source.as_str()),
        })
}

/// Which company logos mail `id` (a JMAP email id) of the account lets `email` have, and whether its
/// Libravatar picture may show (docs/sender-logos.md), with the address to look up instead when
/// `email` is a sending service's From: its shop ([`mail_brand`]), or none at all, so the service's
/// own logo never stands for the shop. Nothing for a mail the account doesn't have, or for an address
/// that is neither the mail's From nor its shop. A shop's address gets its website icon (never
/// BIMI) only when the service's own DKIM signature held: nothing else speaks for the mail. The
/// person's picture needs the mail to pass DMARC or carry a DKIM signature aligned with its From, so
/// never the shop's.
pub(crate) async fn message_gate(inner: &Inner, account_id: i64, id: &str, email: &str) -> (MailGate, Option<String>) {
    let none = (MailGate::default(), None);
    let Some(id) = id.strip_prefix('e').and_then(|number| number.parse::<i64>().ok()) else {
        return none;
    };
    let Ok(record) = inner.store.email(account_id, id).await else { return none };
    let Some(from) = record.from.first() else { return none };
    let mut email = email.trim().to_ascii_lowercase();
    let mut instead = None;
    if from.email.trim().eq_ignore_ascii_case(&email) && host(&from.email).is_some_and(|host| sending_service(&host)) {
        let Some(shop) = mail_brand(inner, account_id, &record).await else { return none };
        email = shop.clone();
        instead = Some(shop);
    }
    let wanted = picture_domain(&email);
    if wanted.is_none() {
        return none;
    }
    let brand = picture_domain(&from.email) != wanted;
    // A shop only by the server's own rule, never the client's (security-audit-0.51.0 SL-1).
    if brand && instead.is_none() && brand_address(from, &record.reply_to) != Some(email.clone()) {
        return none;
    }
    // Only this server's own verdict counts, which mail it did not deliver lacks; and only the
    // header block is read (security-audit-0.51.0 SL-3).
    if !record.smtp_delivered {
        return none;
    }
    let Ok(raw) = inner.store.blob_prefix(&record.blob, LOGO_GATE_BYTES).await else { return none };
    let hostname = inner.smtp.hostname().to_owned();
    // The headers are the sender's text, read off the async runtime (security review SPAM-4).
    let gate = tokio::task::spawn_blocking(move || logo_gate(&record, &raw, &hostname)).await.unwrap_or_default();
    // The brand's BIMI logo stands for a verified trademark; the sending service's signature
    // doesn't vouch for the brand, so a shop gets the website icon at most
    // (security-audit-0.51.0 SL-1).
    if brand {
        (MailGate { logo: LogoGate { bimi: false, website: gate.website }, person: false }, instead)
    } else {
        (MailGate { logo: gate, person: gate.bimi || gate.website }, instead)
    }
}

/// How much of a mail is read for its links.
const BRAND_LINK_BYTES: usize = 256 * 1024;

/// The shop behind a mail a sending service sent, as an address at its domain: its Reply-To
/// ([`brand_address`]), else a link to a domain the sender's name carries, else the Reply-To of
/// another mail of the same parcel (the shop's own order confirmation). None when nothing names it.
async fn mail_brand(inner: &Inner, account_id: i64, record: &uwumail_store::EmailRecord) -> Option<String> {
    let from = record.from.first()?;
    if let Some(shop) = brand_address(from, &record.reply_to) {
        return Some(shop);
    }
    let name = name_key(from);
    if let Ok(raw) = inner.store.blob_prefix(&record.blob, BRAND_LINK_BYTES).await {
        // The body is the sender's text, read off the async runtime.
        let links =
            tokio::task::spawn_blocking(move || uwumail_store::mime_limits::label_mail(&raw, BRAND_LINK_BYTES).links)
                .await
                .unwrap_or_default();
        if let Some(shop) = link_shop(&links, &name) {
            return Some(format!("shop@{shop}"));
        }
    }
    for id in inner.store.shipment_sibling_mails(account_id, record.id).await.unwrap_or_default() {
        let Ok(other) = inner.store.email(account_id, id).await else { continue };
        if let Some(shop) = other.from.first().and_then(|from| brand_address(from, &other.reply_to)) {
            return Some(shop);
        }
    }
    None
}

/// The first link to a domain the sender's `name` (from [`name_key`]) carries.
fn link_shop(links: &[String], name: &str) -> Option<String> {
    links.iter().find_map(|link| shop_domain(link_host(link)?, name))
}

/// The host of an `http(s)` link, without user info or port.
fn link_host(link: &str) -> Option<String> {
    let rest = link.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?;
    Some(host.trim_end_matches('.').to_ascii_lowercase())
}

/// The registrable domain of `host` when it is no sending service and its name is in the sender's
/// `name` (from [`name_key`]): `fainz.de` for "fainz®".
fn shop_domain(host: String, name: &str) -> Option<String> {
    if sending_service(&host) {
        return None;
    }
    let registrable = picture_domain(&format!("x@{host}")).filter(|domain| !sending_service(domain))?;
    let label = registrable.split('.').next()?.replace('-', "");
    (label.len() >= 3 && name.contains(&label)).then_some(registrable)
}

/// The sender's name in lower case letters and digits only, to find a shop's domain name in.
fn name_key(from: &uwumail_store::EmailAddress) -> String {
    from.name
        .as_deref()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn host(email: &str) -> Option<String> {
    email.trim().rsplit_once('@').map(|(_, host)| host.trim_end_matches('.').to_ascii_lowercase())
}

/// Services shops send through (`sending-services.txt`, the same list as the webmail's and the app's).
const SENDING_SERVICES: &str = include_str!("sending-services.txt");

fn sending_service(host: &str) -> bool {
    SENDING_SERVICES
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .any(|service| host == service || host.ends_with(&format!(".{service}")))
}

/// The address whose logo stands for a mail from a sending service: its Reply-To at the shop's
/// own domain, when From is at a listed service and the sender's name carries the shop's domain
/// name (`call@shop.example` for "Shop Store" <store+1@g.shopifyemail.com>). The webmail's
/// `brandAddress` and the app's `brand_address`, here so that a client can't widen it.
pub(crate) fn brand_address(
    from: &uwumail_store::EmailAddress,
    reply_to: &[uwumail_store::EmailAddress],
) -> Option<String> {
    if !sending_service(&host(&from.email)?) {
        return None;
    }
    let name = name_key(from);
    reply_to.iter().find_map(|address| {
        let domain = host(&address.email)?;
        // `picture_domain` leaves out mail providers and names that are not public domains.
        let registrable = picture_domain(&address.email).filter(|_| !sending_service(&domain))?;
        let label = registrable.split('.').next()?.replace('-', "");
        (label.len() >= 3 && name.contains(&label)).then(|| address.email.trim().to_ascii_lowercase())
    })
}

/// The ETag of a person's picture: it changes with the picture.
pub(crate) fn etag(bytes: &[u8]) -> String {
    format!("\"{}\"", &hex::encode(Sha256::digest(bytes))[..32])
}

/// Headers every picture answer carries, so that opening one on its own runs nothing on this origin.
pub(crate) fn sandbox(headers: &mut HeaderMap) {
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
    );
}

/// Requests one network may make to `/avatar/` per minute.
const LIBRAVATAR_PER_MINUTE: u32 = 120;
/// Networks remembered at once; past it the ones whose minute is over are forgotten.
const LIBRAVATAR_NETWORKS: usize = 10_000;
/// Sizes Libravatar clients may ask for (`s=`), and the one they get without asking.
const MAX_AVATAR_SIZE: u32 = 512;
const DEFAULT_AVATAR_SIZE: u32 = 80;

/// The network a request counts for: a /24 for IPv4, a /48 for IPv6.
fn network(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            IpAddr::V4([a, b, c, 0].into())
        }
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[3..].fill(0);
            IpAddr::V6(segments.into())
        }
    }
}

struct Table {
    version: i64,
    owners: HashMap<String, PictureOwner>,
}

/// The Libravatar side of the server: which hash stands for which public picture, made anew only when
/// the addresses or who may see what changed, and how often each network asked lately.
pub(crate) struct Provider {
    store: Store,
    table: tokio::sync::Mutex<Table>,
    asked: Mutex<HashMap<IpAddr, (Instant, u32)>>,
}

impl Provider {
    pub fn new(store: Store) -> Provider {
        Provider {
            store,
            table: tokio::sync::Mutex::new(Table { version: -1, owners: HashMap::new() }),
            asked: Mutex::new(HashMap::new()),
        }
    }

    /// Whose public picture a hash stands for.
    async fn owner(&self, hash: &str) -> Option<PictureOwner> {
        let version = self.store.avatar_version().await.ok()?;
        let mut table = self.table.lock().await;
        if table.version != version {
            let mut owners = HashMap::new();
            match self.store.public_avatars().await {
                Ok(addresses) => {
                    for (address, owner) in addresses {
                        for hash in libravatar_hashes(&address) {
                            owners.insert(hash, owner);
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(%err, "reading the public pictures failed");
                    return None;
                }
            }
            *table = Table { version, owners };
        }
        table.owners.get(hash).copied()
    }

    /// Whether a network may ask once more this minute.
    fn allow(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        if asked.len() >= LIBRAVATAR_NETWORKS {
            asked.retain(|_, (since, _)| now.duration_since(*since) < Duration::from_secs(60));
        }
        // Still full: networks not yet known share one count, so the map stays bounded however
        // many networks ask at once.
        let mut key = network(ip);
        if asked.len() >= LIBRAVATAR_NETWORKS && !asked.contains_key(&key) {
            key = IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED);
        }
        let entry = asked.entry(key).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(60) {
            *entry = (now, 0);
        }
        entry.1 += 1;
        entry.1 <= LIBRAVATAR_PER_MINUTE
    }
}

#[derive(Deserialize, Default)]
pub struct AvatarQuery {
    s: Option<String>,
    size: Option<String>,
    d: Option<String>,
    default: Option<String>,
}

fn image_response(bytes: Vec<u8>, media_type: &str, cache: &'static str) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(media_type).unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; sandbox"));
    response
}

/// What to answer when there is no public picture for the hash, as `d=` asks: `404`, the silhouette
/// (`mm`, `mp`, and anything this server does not draw), a transparent picture (`blank`), or a
/// redirect to an `https:` address.
async fn fallback(default: Option<&str>, size: u32) -> Response {
    let default = default.unwrap_or("mm").trim();
    if default == "404" {
        return (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "public, max-age=3600")]).into_response();
    }
    if default.len() <= 2048
        && default.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
        && let Ok(location) = HeaderValue::from_str(default)
    {
        let mut response = StatusCode::FOUND.into_response();
        response.headers_mut().insert(header::LOCATION, location);
        response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=3600"));
        return response;
    }
    let blank = default == "blank";
    let picture = tokio::task::spawn_blocking(move || {
        if blank { profile_pictures::blank(size) } else { profile_pictures::silhouette(size) }
    })
    .await
    .unwrap_or_default();
    image_response(picture, "image/png", "public, max-age=3600")
}

/// `GET /avatar/<md5 or sha256>`: the public picture of one of this server's addresses, for
/// Libravatar clients that found the server through `_avatars-sec._tcp`. No login; asked often from
/// one network, it answers `429`.
pub async fn libravatar(
    State(jmap): State<Jmap>,
    Path(hash): Path<String>,
    Query(query): Query<AvatarQuery>,
    client: Option<Extension<ClientInfo>>,
) -> Response {
    let client = client.map(|Extension(c)| c).unwrap_or_default();
    let provider = &jmap.inner.libravatar;
    if !provider.allow(client.ip) {
        return (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, "60")]).into_response();
    }
    let hash = hash.trim().to_ascii_lowercase();
    if !matches!(hash.len(), 32 | 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let size = query
        .s
        .as_deref()
        .or(query.size.as_deref())
        .and_then(|size| size.trim().parse::<u32>().ok())
        .map_or(DEFAULT_AVATAR_SIZE, |size| size.clamp(1, MAX_AVATAR_SIZE));
    let default = query.d.as_deref().or(query.default.as_deref());
    let Some(owner) = provider.owner(&hash).await else {
        return fallback(default, size).await;
    };
    let Some(picture) = jmap.inner.store.picture(owner).await.ok().flatten() else {
        return fallback(default, size).await;
    };
    let scaled = tokio::task::spawn_blocking(move || profile_pictures::scaled(&picture.bytes, size)).await;
    match scaled {
        Ok(Some((bytes, media_type))) => image_response(bytes, media_type, "public, max-age=3600"),
        _ => fallback(default, size).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_names_the_shop_when_the_senders_name_carries_its_domain() {
        let links = |list: &[&str]| list.iter().map(|link| link.to_string()).collect::<Vec<_>>();
        let name =
            name_key(&uwumail_store::EmailAddress { name: Some("Example®".into()), email: "x@sendcloud.com".into() });
        let shop = links(&[
            "https://example.shipping-portal.test/t",
            "https://cdn.sendcloud.com/a.png",
            "https://user@www.example.com:443/shop?a=1",
        ]);
        assert_eq!(link_shop(&shop, &name).as_deref(), Some("example.com"));
        assert_eq!(link_shop(&links(&["https://www.brand.example/"]), &name), None);
        assert_eq!(link_shop(&links(&["https://example.sendcloud.com/"]), &name), None, "never the service");
        assert_eq!(link_shop(&shop, ""), None, "no name, no shop");
    }

    #[test]
    fn networks_are_counted_whole() {
        assert_eq!(network("192.0.2.77".parse().unwrap()), "192.0.2.0".parse::<IpAddr>().unwrap());
        assert_eq!(network("2001:db8:1:2:3::4".parse().unwrap()), "2001:db8:1::".parse::<IpAddr>().unwrap());
        assert_eq!(network("::ffff:192.0.2.9".parse().unwrap()), "192.0.2.0".parse::<IpAddr>().unwrap());
    }
}

#[cfg(test)]
mod brand_tests {
    use uwumail_store::EmailAddress;

    use super::brand_address;

    fn address(name: &str, email: &str) -> EmailAddress {
        EmailAddress { name: (!name.is_empty()).then(|| name.to_owned()), email: email.to_owned() }
    }

    /// security-audit-0.51.0 SL-1: the server picks the shop address by the clients' rule.
    #[test]
    fn a_shop_logo_needs_a_sending_service_and_the_shops_name() {
        let shop = [address("", "Call@Example.com")];
        let via = |name: &str, from: &str| brand_address(&address(name, from), &shop);
        assert_eq!(via("Example® Store", "store+1@g.shopifyemail.com").as_deref(), Some("call@example.com"));
        // Not a listed service, a freemail sender, or a name without the shop's.
        assert_eq!(via("Example", "news@mailer.example"), None);
        assert_eq!(via("Example", "someone@gmail.com"), None);
        assert_eq!(via("PayPal Service", "store+1@g.shopifyemail.com"), None);
        // A Reply-To at a mail provider or another service is nobody's brand.
        let from = address("Gmail Shop", "store@shopifyemail.com");
        assert_eq!(brand_address(&from, &[address("", "x@gmail.com")]), None);
        assert_eq!(brand_address(&from, &[address("", "x@shopifyemail.com")]), None);
    }
}
