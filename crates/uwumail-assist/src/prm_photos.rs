//! Photo libraries for PRM (docs/plans/prm-channels.md §8): Immich, PhotoPrism and Synology Photos
//! behind one interface. Only the people a library knows and the days with photos of them are
//! asked for; no picture and no asset id is kept. Requests leave the way AI providers' do, through
//! the egress (and its proxy when `[egress] assist` says so); a library on the local network only
//! when the admin allows people private addresses (`mayUsePrivateAddresses`).

use std::collections::BTreeSet;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, NaiveDate};
use http_body_util::{BodyExt, Full, Limited};
use hyper::Request;
use serde_json::{Value, json};
use uwumail_smtp::egress::{AssistClient, Reach};
use uwumail_store::prm2::PhotoSourceDue;

use crate::{Assist, AssistError, Result, now};

/// One answer of a library, at most.
const MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// One request, at most.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Pages asked for one list, at most.
const MAX_PAGES: usize = 50;
const PAGE: usize = 1000;

/// A person a library knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhotoPerson {
    pub id: String,
    pub name: String,
}

/// What `test` found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInfo {
    pub people: usize,
}

/// One library, ready to be asked.
pub struct PhotoSource {
    kind: String,
    base: String,
    username: Option<String>,
    secret: String,
    http: AssistClient,
}

fn failed(description: impl Into<String>) -> AssistError {
    AssistError::ProviderFailed { description: description.into(), retry_after: None, transient: true }
}

fn date_of(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                url::form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>(),
                url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

impl PhotoSource {
    pub fn new(kind: &str, base: &str, username: Option<&str>, secret: &str, http: AssistClient) -> PhotoSource {
        PhotoSource {
            kind: kind.to_owned(),
            base: base.trim_end_matches('/').to_owned(),
            username: username.map(str::to_owned),
            secret: secret.to_owned(),
            http,
        }
    }

    async fn call(&self, request: Request<Full<Bytes>>) -> Result<Value> {
        let work = async {
            let response = self.http.send(request).await.map_err(|err| failed(format!("the library: {err}")))?;
            let status = response.status().as_u16();
            if status == 401 || status == 403 {
                return Err(AssistError::ProviderFailed {
                    description: "the library refused the key or password".into(),
                    retry_after: None,
                    transient: false,
                });
            }
            if !(200..300).contains(&status) {
                return Err(failed(format!("the library answered {status}")));
            }
            let body = Limited::new(response.into_body(), MAX_ANSWER_BYTES)
                .collect()
                .await
                .map_err(|_| failed("the library's answer is too large"))?
                .to_bytes();
            serde_json::from_slice::<Value>(&body).map_err(|_| failed("the library's answer is not JSON"))
        };
        tokio::time::timeout(TIMEOUT, work).await.map_err(|_| failed("the library did not answer in time"))?
    }

    fn get(&self, path: &str) -> Result<Request<Full<Bytes>>> {
        let mut request = Request::get(format!("{}{path}", self.base)).header("accept", "application/json");
        request = match self.kind.as_str() {
            "immich" => request.header("x-api-key", &self.secret),
            _ => request.header("authorization", format!("Bearer {}", self.secret)),
        };
        request.body(Full::new(Bytes::new())).map_err(|_| failed("the address of the library is not valid"))
    }

    fn post(&self, path: &str, content_type: &str, body: String) -> Result<Request<Full<Bytes>>> {
        let mut request = Request::post(format!("{}{path}", self.base))
            .header("accept", "application/json")
            .header("content-type", content_type);
        if self.kind == "immich" {
            request = request.header("x-api-key", &self.secret);
        }
        request.body(Full::new(Bytes::from(body))).map_err(|_| failed("the address of the library is not valid"))
    }

    /// Synology: a session id for the person's own space.
    async fn synology_sid(&self) -> Result<String> {
        let user = self.username.as_deref().unwrap_or_default();
        let form = form_encode(&[
            ("api", "SYNO.API.Auth"),
            ("version", "7"),
            ("method", "login"),
            ("account", user),
            ("passwd", &self.secret),
            ("session", "SynologyPhotos"),
            ("format", "sid"),
        ]);
        let answer = self.call(self.post("/webapi/entry.cgi", "application/x-www-form-urlencoded", form)?).await?;
        answer["data"]["sid"].as_str().filter(|_| answer["success"] == true).map(str::to_owned).ok_or_else(|| {
            AssistError::ProviderFailed {
                description: "the library refused the login".into(),
                retry_after: None,
                transient: false,
            }
        })
    }

    async fn synology(&self, sid: &str, pairs: &[(&str, &str)]) -> Result<Vec<Value>> {
        let mut all = pairs.to_vec();
        all.push(("_sid", sid));
        let answer =
            self.call(self.post("/webapi/entry.cgi", "application/x-www-form-urlencoded", form_encode(&all))?).await?;
        if answer["success"] != true {
            return Err(failed("the library refused the request"));
        }
        Ok(answer["data"]["list"].as_array().cloned().unwrap_or_default())
    }

    pub async fn test(&self) -> Result<SourceInfo> {
        Ok(SourceInfo { people: self.people().await?.len() })
    }

    /// The people the library knows, with a name or without.
    pub async fn people(&self) -> Result<Vec<PhotoPerson>> {
        let mut out = Vec::new();
        match self.kind.as_str() {
            "immich" => {
                for page in 1..=MAX_PAGES {
                    let answer =
                        self.call(self.get(&format!("/api/people?withHidden=false&page={page}&size={PAGE}"))?).await?;
                    let people = answer["people"].as_array().cloned().unwrap_or_default();
                    out.extend(people.iter().filter_map(|p| {
                        Some(PhotoPerson {
                            id: p["id"].as_str()?.to_owned(),
                            name: p["name"].as_str().unwrap_or("").to_owned(),
                        })
                    }));
                    if answer["hasNextPage"] != true || people.is_empty() {
                        break;
                    }
                }
            }
            "photoprism" => {
                for page in 0..MAX_PAGES {
                    let path = format!("/api/v1/subjects?type=person&count={PAGE}&offset={}", page * PAGE);
                    let answer = self.call(self.get(&path)?).await?;
                    let people = answer.as_array().cloned().unwrap_or_default();
                    out.extend(people.iter().filter_map(|p| {
                        Some(PhotoPerson {
                            id: p["UID"].as_str()?.to_owned(),
                            name: p["Name"].as_str().unwrap_or("").to_owned(),
                        })
                    }));
                    if people.len() < PAGE {
                        break;
                    }
                }
            }
            "synology" => {
                let sid = self.synology_sid().await?;
                for page in 0..MAX_PAGES {
                    let offset = (page * PAGE).to_string();
                    let limit = PAGE.to_string();
                    let pairs = [
                        ("api", "SYNO.Foto.Browse.Person"),
                        ("version", "1"),
                        ("method", "list"),
                        ("offset", offset.as_str()),
                        ("limit", limit.as_str()),
                    ];
                    let people = self.synology(&sid, &pairs).await?;
                    out.extend(people.iter().filter_map(|p| {
                        let id = p["id"]
                            .as_i64()
                            .map(|id| id.to_string())
                            .or_else(|| p["id"].as_str().map(str::to_owned))?;
                        Some(PhotoPerson { id, name: p["name"].as_str().unwrap_or("").to_owned() })
                    }));
                    if people.len() < PAGE {
                        break;
                    }
                }
            }
            other => return Err(failed(format!("{other} is no photo library"))),
        }
        Ok(out)
    }

    /// The days with photos of `person`, from `since` on (all with `None`).
    pub async fn days_with(&self, person: &str, since: Option<NaiveDate>) -> Result<Vec<NaiveDate>> {
        let mut days = BTreeSet::new();
        match self.kind.as_str() {
            "immich" => {
                for page in 1..=MAX_PAGES {
                    let mut body = json!({ "personIds": [person], "page": page, "size": PAGE, "withExif": false });
                    if let Some(since) = since {
                        body["takenAfter"] = json!(format!("{since}T00:00:00.000Z"));
                    }
                    let answer =
                        self.call(self.post("/api/search/metadata", "application/json", body.to_string())?).await?;
                    let items = answer["assets"]["items"].as_array().cloned().unwrap_or_default();
                    days.extend(items.iter().filter_map(|a| {
                        a["localDateTime"].as_str().or_else(|| a["fileCreatedAt"].as_str()).and_then(date_of)
                    }));
                    if answer["assets"]["nextPage"].is_null() || items.is_empty() {
                        break;
                    }
                }
            }
            "photoprism" => {
                let query: String =
                    url::form_urlencoded::byte_serialize(format!("subject:{person}").as_bytes()).collect();
                let after = since.map(|d| format!("&after={d}")).unwrap_or_default();
                for page in 0..MAX_PAGES {
                    let path = format!("/api/v1/photos?count={PAGE}&offset={}&q={query}{after}", page * PAGE);
                    let answer = self.call(self.get(&path)?).await?;
                    let photos = answer.as_array().cloned().unwrap_or_default();
                    days.extend(photos.iter().filter_map(|p| {
                        p["TakenAtLocal"].as_str().or_else(|| p["TakenAt"].as_str()).and_then(date_of)
                    }));
                    if photos.len() < PAGE {
                        break;
                    }
                }
            }
            "synology" => {
                let sid = self.synology_sid().await?;
                'pages: for page in 0..MAX_PAGES {
                    let offset = (page * PAGE).to_string();
                    let limit = PAGE.to_string();
                    let pairs = [
                        ("api", "SYNO.Foto.Browse.Item"),
                        ("version", "1"),
                        ("method", "list"),
                        ("person_id", person),
                        ("offset", offset.as_str()),
                        ("limit", limit.as_str()),
                        ("sort_by", "takentime"),
                        ("sort_direction", "desc"),
                    ];
                    let items = self.synology(&sid, &pairs).await?;
                    for item in &items {
                        let Some(day) = item["time"].as_i64().and_then(|t| DateTime::from_timestamp(t, 0)) else {
                            continue;
                        };
                        let day = day.date_naive();
                        if since.is_some_and(|since| day < since) {
                            break 'pages;
                        }
                        days.insert(day);
                    }
                    if items.len() < PAGE {
                        break;
                    }
                }
            }
            other => return Err(failed(format!("{other} is no photo library"))),
        }
        Ok(days.into_iter().filter(|d| since.is_none_or(|since| *d >= since)).collect())
    }
}

impl Assist {
    /// How a person's library may be reached: like a provider they set up themselves.
    async fn photo_client(&self) -> Result<AssistClient> {
        let policy = self.store().assist_policy().await?;
        let reach = if self.inner.reach_anything {
            Reach::Any
        } else if policy.allow_personal_private {
            Reach::Lan
        } else {
            Reach::Public
        };
        Ok(self.inner.egress.assist_client(reach))
    }

    fn photo_source(&self, due: &PhotoSourceDue, http: AssistClient) -> PhotoSource {
        PhotoSource::new(&due.kind, &due.base_url, due.username.as_deref(), &due.secret, http)
    }

    /// `PrmPhotoSource/test`: asks the library for its people now and keeps them for mapping.
    pub async fn prm_photo_test(&self, account_id: i64, source: i64) -> Result<SourceInfo> {
        let due = self.store().prm_photo_due(now(), Some((source, account_id))).await?;
        let due = due.into_iter().next().ok_or_else(|| AssistError::NotFound(format!("photo source {source}")))?;
        let library = self.photo_source(&due, self.photo_client().await?);
        match library.people().await {
            Ok(people) => {
                let count = people.len();
                let pairs = people.into_iter().map(|p| (p.id, p.name)).collect();
                self.store().prm_photo_people_seen(account_id, source, pairs).await?;
                Ok(SourceInfo { people: count })
            }
            Err(err) => {
                self.store().prm_photo_status(account_id, source, Some(err.to_string())).await?;
                Err(err)
            }
        }
    }

    /// The daily job (§8): each due library's people, then the days of every mapped person since
    /// two days before the last sync (all days for a person mapped since).
    pub async fn prm_photo_sync(&self) -> Result<()> {
        let due = self.store().prm_photo_due(now(), None).await?;
        if due.is_empty() {
            return Ok(());
        }
        let http = self.photo_client().await?;
        for source in due {
            let library = self.photo_source(&source, http.clone());
            let result = self.sync_one(&source, &library).await;
            let error = result.err().map(|err| err.to_string());
            if let Some(error) = &error {
                tracing::info!(account = source.account_id, source = source.id, %error, "a photo library could not be read");
            }
            self.store().prm_photo_status(source.account_id, source.id, error).await?;
        }
        Ok(())
    }

    async fn sync_one(&self, source: &PhotoSourceDue, library: &PhotoSource) -> Result<()> {
        let people = library.people().await?;
        let pairs = people.into_iter().map(|p| (p.id, p.name)).collect();
        self.store().prm_photo_people_seen(source.account_id, source.id, pairs).await?;
        let synced =
            source.synced_at.and_then(|at| DateTime::from_timestamp(at - 2 * 86_400, 0)).map(|d| d.date_naive());
        for (person, reference, _card, counted) in self.store().prm_photo_mapped(source.id).await? {
            let since = counted.and(synced);
            let days = library.days_with(&reference, since).await?;
            self.store().prm_photo_person_days(source.account_id, source.id, person, days).await?;
        }
        Ok(())
    }
}
