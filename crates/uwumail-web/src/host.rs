//! The machine the server runs on, as far as the portal can see it.
//!
//! The container itself cannot see any of this: it is distroless, read-only, unprivileged and has
//! every capability dropped but the one it needs for the low ports, which is exactly what makes a
//! break-in worth little. A small helper beside it can (`deploy/host/`), and the two share a
//! directory. Without that helper everything here is simply absent, and the portal goes on showing
//! the commands to copy, as it always did.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

/// The helper this server was released with. An older one is offered an update in the portal.
pub const HELPER_VERSION: u32 = 8;

/// What the helper wrote down about the machine.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostMachine {
    /// `debian` for a machine apt can update, `unknown` for anything else.
    pub kind: String,
    /// As the machine calls itself, e.g. `Ubuntu 24.04.1 LTS`.
    pub name: String,
    pub updates: u32,
    pub security_updates: u32,
    /// Updates Ubuntu still holds back from this machine (helper 8) (phased updates), by package. Not among
    /// `updates`: they arrive on their own and nothing here installs them early.
    pub phased_updates: Vec<String>,
    pub reboot_required: bool,
    /// What asked for the restart.
    pub reboot_packages: Vec<String>,
    /// A newer version of the system itself, which the portal shows and never installs.
    pub new_release: Option<String>,
    /// Whether UwUMail has this machine to itself. `None` means the helper could not tell, which is
    /// not the same as yes and is never shown as yes.
    pub alone: Option<bool>,
    /// What else runs here, when the helper could see it.
    pub others: Vec<String>,
    pub image: String,
    pub digest: String,
    pub compose_dir: String,
    pub checked_at: i64,
    /// The helper's version; 2 and later know the VPN, 3 and later update UwUMail and themselves.
    pub helper: String,
    /// What the helper is willing to do.
    pub verbs: Vec<String>,
    /// The gluetun container, when the helper knows about it.
    pub vpn: Option<HostVpn>,
}

impl HostMachine {
    /// Whether the helper is willing to do `verb`.
    pub fn can(&self, verb: &str) -> bool {
        self.verbs.iter().any(|known| known == verb)
    }
}

/// The VPN container beside the server, as the helper sees it. Never any of its keys.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostVpn {
    /// Whether `.env.vpn` exists.
    pub configured: bool,
    pub provider: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// Docker's word for it: `running`, `exited`, ..., or `missing` without a container.
    pub state: String,
    /// `healthy`, `starting`, `unhealthy` or empty.
    pub health: String,
    /// Whether it comes along with every `docker compose up -d`.
    pub always: bool,
}

/// A job the helper is carrying out, or has.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostJob {
    pub id: String,
    /// `waiting` (asked for, not started yet), `running`, `done`, `failed` or `rolledBack`.
    pub state: String,
    pub error: String,
    pub at: i64,
}

/// What the portal shows about the machine.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    /// Whether a helper is installed and the two can see each other at all.
    pub available: bool,
    pub machine: Option<HostMachine>,
    /// The job that was asked for last, while there is one.
    pub job: Option<HostJob>,
    /// What the job has printed so far, capped.
    pub log: String,
    /// The command to run by hand, for a machine without a helper.
    pub command: String,
    /// Unix time a restart asked for from the portal is due, while it is still ahead (helper 7).
    pub reboot_at: Option<i64>,
}

pub type HostFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// The helper on the machine, as the portal may use it.
pub trait HostBackend: Send + Sync + 'static {
    fn view(&self) -> HostView;
    /// Asks for one of the helper's verbs: `os-update`, `reboot`, `reboot-cancel`, `uwumail-update`,
    /// `helper-update`, `vpn-apply`, `vpn-stop` or `vpn-remove`. Returns the id of the job, to follow it with
    /// [`HostBackend::view`].
    ///
    /// `options` go along with `uwumail-update` only, and only from a fixed list too: `channel`
    /// (`latest`, `beta` or `edge`) and `compose` (`keep` or `replace`).
    fn ask<'a>(&'a self, verb: &'a str, options: &'a [(&'static str, &'a str)]) -> HostFuture<'a>;
    /// Puts a file into the shared directory for the next job to read, e.g. `vpn.json`.
    fn hand_over(&self, name: &'static str, contents: &str) -> Result<(), String> {
        let _ = (name, contents);
        Err("this helper takes no files".into())
    }
}
