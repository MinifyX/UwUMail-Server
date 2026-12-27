//! The server's side of the directory it shares with the helper on the machine (`deploy/host/`).
//!
//! The container can do nothing to the machine itself, and should not be able to: it is distroless,
//! read-only, unprivileged and has every capability dropped but the one it needs for the low ports.
//! So it writes what it would like done into a file, and a small root helper beside it does the
//! deed and writes back what came of it.
//!
//! Files, not a socket, for one reason that decides it: installing the system's updates can renew
//! docker itself, and recreating the container is the whole point of an update. Either one takes
//! down whoever is holding a connection. A file that a systemd unit finishes writing survives both,
//! so the answer is still there when the new container comes up and looks.
//!
//! Without a helper the directory is simply not there, and the portal goes on showing the commands
//! to copy, exactly as before.

use std::path::PathBuf;
use std::sync::Mutex;

use uwumail_web::host::{HostBackend, HostFuture, HostJob, HostMachine, HostView};

/// Where the shared directory is mounted in the container.
const DEFAULT_DIR: &str = "/host";
/// The most of a job's output the portal is handed at once.
const LOG_MAX: usize = 64 * 1024;
/// A machine report older than this means the helper stopped writing, and saying nothing is better
/// than saying something a week old as if it were now.
const STALE_SECS: i64 = 6 * 3600;
/// A job the helper has not picked up within this long is not going to be; the helper drops it too.
const WAITING_SECS: i64 = 1800;
/// Longer than uwumail-host-task.service lets one run (`TimeoutStartSec`).
const JOB_SECS: i64 = 50 * 60;

pub struct HostBridge {
    dir: PathBuf,
    /// The job asked for last, so the portal can follow it. Picked up again after a restart, which
    /// is the case this whole arrangement exists for.
    current: Mutex<Option<String>>,
}

impl HostBridge {
    /// The bridge, if a helper made one. `UWUMAIL_HOST_DIR` moves it, for testing.
    pub fn find() -> Option<HostBridge> {
        let dir = std::env::var("UWUMAIL_HOST_DIR").unwrap_or_else(|_| DEFAULT_DIR.into());
        let dir = PathBuf::from(dir);
        if !dir.is_dir() {
            return None;
        }
        let bridge = HostBridge { dir, current: Mutex::new(None) };
        *bridge.current.lock().expect("host job poisoned") = bridge.newest_job();
        tracing::info!(dir = %bridge.dir.display(), "the machine's helper is there");
        Some(bridge)
    }

    /// The job whose answer was written last. After a restart this is how the portal learns how the
    /// update that replaced it ended.
    fn newest_job(&self) -> Option<String> {
        let mut newest: Option<(std::time::SystemTime, String)> = None;
        for entry in std::fs::read_dir(&self.dir).ok()?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_prefix("job-").and_then(|rest| rest.strip_suffix(".json")) else { continue };
            let Ok(at) = entry.metadata().and_then(|data| data.modified()) else { continue };
            if newest.as_ref().is_none_or(|(seen, _)| at > *seen) {
                newest = Some((at, id.to_owned()));
            }
        }
        newest.map(|(_, id)| id)
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.join(name)).ok()
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

/// When a job was asked for, read back from its id.
fn asked_at(id: &str) -> Option<i64> {
    let nanos = u64::from_str_radix(id.get(..16)?, 16).ok()?;
    Some((nanos / 1_000_000_000) as i64)
}

/// An id that names a file, so nothing but letters and digits. It only has to be one of a kind, not
/// hard to guess: the shared directory belongs to root and this container, and whoever can write
/// there already has everything this could protect. The helper checks the shape again anyway,
/// because it is the side with the rights. The gateway's jobs use the same ids.
pub(crate) fn job_id() -> String {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_nanos() as u64);
    format!("{nanos:016x}{:04x}", std::process::id() & 0xffff)
}

impl HostBackend for HostBridge {
    fn view(&self) -> HostView {
        let machine: Option<HostMachine> = self
            .read("machine.json")
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .filter(|machine: &HostMachine| {
                // A report nobody refreshed is not news. Better to show nothing than something old
                // dressed up as current.
                machine.checked_at > 0 && unix_now() - machine.checked_at < STALE_SECS
            });
        let id = self.current.lock().expect("host job poisoned").clone();
        let job: Option<HostJob> = id.as_ref().and_then(|id| {
            match self.read(&format!("job-{id}.json")).and_then(|raw| serde_json::from_str(&raw).ok()) {
                // Cut off by a restart or by systemd: nobody writes its end any more, and it would hold
                // up every later one.
                Some(HostJob { id, state, at, .. }) if state == "running" && unix_now() - at > JOB_SECS => {
                    Some(HostJob { id, state: "failed".into(), error: "it was cut off before it finished".into(), at })
                }
                Some(job) => Some(job),
                // Asked for, but the helper has not started it yet: say so, so the portal keeps
                // following it instead of showing the state from before.
                None => asked_at(id).filter(|at| unix_now() - at < WAITING_SECS).map(|at| HostJob {
                    id: id.clone(),
                    state: "waiting".into(),
                    error: String::new(),
                    at,
                }),
            }
        });
        let log = id
            .as_ref()
            .and_then(|id| self.read(&format!("job-{id}.log")))
            .map(|text| match text.char_indices().nth_back(LOG_MAX) {
                Some((at, _)) => text[at..].to_owned(),
                None => text,
            })
            .unwrap_or_default();
        // Written by the helper when it scheduled a restart, gone when it called it off. One from
        // the past is a restart that happened (or never did): nothing to count down to. Nothing
        // further than a day either: the portal would have no sensible time to show.
        let reboot_at = self
            .read("reboot.json")
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|due| due["at"].as_i64())
            .filter(|at| (unix_now() + 1..=unix_now() + 86_400).contains(at));
        HostView { available: true, machine, job, log, command: String::new(), reboot_at }
    }

    fn ask<'a>(&'a self, verb: &'a str, options: &'a [(&'static str, &'a str)]) -> HostFuture<'a> {
        Box::pin(async move {
            if !matches!(
                verb,
                "os-update"
                    | "reboot"
                    | "reboot-cancel"
                    | "uwumail-update"
                    | "helper-update"
                    | "vpn-apply"
                    | "vpn-stop"
                    | "vpn-remove"
            ) {
                return Err(format!("this server does not ask for {verb}"));
            }
            // One at a time, also while one still waits to be started. Two updates at once is never what
            // anyone meant. Only calling a restart off does not wait its turn.
            match self.view().job.map(|job| job.state).as_deref() {
                Some("running") => return Err("something is already running on this machine".into()),
                Some("waiting") if verb != "reboot-cancel" => {
                    return Err("something is already waiting to run on this machine".into());
                }
                _ => {}
            }
            // The helper checks these again; nothing but a word from its own list gets through.
            if let Some((key, value)) = options.iter().find(|option| {
                verb != "uwumail-update"
                    || !matches!(option, ("channel", "latest" | "beta" | "edge") | ("compose", "keep" | "replace"))
            }) {
                return Err(format!("this server does not ask for {key} {value}"));
            }
            let id = job_id();
            let mut line = serde_json::json!({ "id": id, "verb": verb, "at": unix_now() });
            for (key, value) in options {
                line[*key] = (*value).into();
            }
            let path = self.dir.join("jobs.jsonl");
            let mut text = format!("{line}\n");
            if let Ok(waiting) = std::fs::read_to_string(&path) {
                text = format!("{waiting}{text}");
            }
            // Written whole and then moved into place: the helper watches this file, and half a
            // line would be a job nobody can read.
            let tmp = path.with_extension("jsonl.tmp");
            std::fs::write(&tmp, &text).map_err(|err| format!("the job could not be written: {err}"))?;
            std::fs::rename(&tmp, &path).map_err(|err| format!("the job could not be handed over: {err}"))?;
            // No answer file yet means "asked for, not started"; the portal shows that as waiting.
            let _ = std::fs::remove_file(self.dir.join(format!("job-{id}.log")));
            *self.current.lock().expect("host job poisoned") = Some(id.clone());
            tracing::info!(%verb, %id, "asked the machine's helper for a job");
            Ok(id)
        })
    }

    fn hand_over(&self, name: &'static str, contents: &str) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let path = self.dir.join(name);
        let tmp = self.dir.join(format!("{name}.tmp"));
        let _ = std::fs::remove_file(&tmp);
        // Only the helper (root) and this container read it: it can hold a VPN's keys.
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|err| format!("{name} could not be written: {err}"))?;
        file.write_all(contents.as_bytes()).map_err(|err| format!("{name} could not be written: {err}"))?;
        drop(file);
        std::fs::rename(&tmp, &path).map_err(|err| format!("{name} could not be handed over: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_job_waits_until_the_helper_starts_it() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = HostBridge { dir: dir.path().to_owned(), current: Mutex::new(None) };
        assert!(bridge.view().job.is_none());

        let id = bridge.ask("vpn-stop", &[]).await.unwrap();
        let job = bridge.view().job.unwrap();
        assert_eq!((job.id.as_str(), job.state.as_str()), (id.as_str(), "waiting"), "asked, not started");
        assert!((unix_now() - job.at).abs() < 5);
        assert!(std::fs::read_to_string(dir.path().join("jobs.jsonl")).unwrap().contains("vpn-stop"));
        assert!(bridge.ask("os-update", &[]).await.is_err(), "one at a time, also before it starts");

        let state = |state: &str, at: i64| {
            let answer = serde_json::json!({ "id": id, "state": state, "error": "", "at": at });
            std::fs::write(dir.path().join(format!("job-{id}.json")), answer.to_string()).unwrap();
        };
        state("running", unix_now() - 40 * 60);
        assert_eq!(bridge.view().job.unwrap().state, "running", "still within its time");
        state("running", unix_now() - JOB_SECS - 60);
        assert_eq!(bridge.view().job.unwrap().state, "failed", "cut off, and not in the way for ever");
        state("done", unix_now());
        assert_eq!(bridge.view().job.unwrap().state, "done");
        assert!(bridge.ask("reboot-everything", &[]).await.is_err(), "only known verbs");
        assert!(bridge.ask("uwumail-update", &[("channel", "latest; reboot")]).await.is_err(), "only known options");
        assert!(bridge.ask("reboot", &[("channel", "beta")]).await.is_err(), "options are for the update alone");

        assert_eq!(bridge.view().reboot_at, None, "no restart asked for");
        let due = unix_now() + 60;
        std::fs::write(dir.path().join("reboot.json"), format!("{{\"at\":{due}}}")).unwrap();
        assert_eq!(bridge.view().reboot_at, Some(due));
        std::fs::write(dir.path().join("reboot.json"), "{\"at\":1}").unwrap();
        assert_eq!(bridge.view().reboot_at, None, "a restart from the past is over");
        std::fs::write(dir.path().join("reboot.json"), format!("{{\"at\":{}}}", i64::MAX)).unwrap();
        assert_eq!(bridge.view().reboot_at, None, "no time the portal could not show");
        bridge.ask("uwumail-update", &[("channel", "beta"), ("compose", "keep")]).await.unwrap();
        let asked = std::fs::read_to_string(dir.path().join("jobs.jsonl")).unwrap();
        let line: serde_json::Value = serde_json::from_str(asked.lines().last().unwrap()).unwrap();
        assert_eq!(
            (line["verb"].as_str(), line["channel"].as_str(), line["compose"].as_str()),
            (Some("uwumail-update"), Some("beta"), Some("keep"))
        );
    }

    #[test]
    fn a_vpn_request_is_handed_over_for_the_helper_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bridge = HostBridge { dir: dir.path().to_owned(), current: Mutex::new(None) };
        bridge.hand_over("vpn.json", "{}").unwrap();
        bridge.hand_over("vpn.json", "{\"env\":{}}").unwrap();
        let file = dir.path().join("vpn.json");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"env\":{}}", "replaced whole");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
