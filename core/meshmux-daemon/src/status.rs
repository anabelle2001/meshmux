//! What `meshmux status --json` prints and the commands read: the core's
//! status plus what only the daemon's configuration knows.

use meshmux::{Conflict, Kind, Mode};
use meshmux_host::{Device, ExitPolicy, ExitStatus, ProfileStatus, State};
use serde::{Deserialize, Serialize};

use crate::config::select;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct DaemonStatus {
    /// The main switch.
    pub enabled: bool,
    pub profiles: Vec<Profile>,
    pub conflicts: Vec<Conflict>,
    pub exit_node: Option<Exit>,
    #[serde(default)]
    pub exit_policy: ExitPolicy,
    /// What couldn't be set up on this machine. It is tried again.
    #[serde(default)]
    pub problems: Vec<String>,
    /// Whether an exit node can be used on this system.
    #[serde(default = "yes")]
    pub can_use_exit_node: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub label: String,
    pub kind: Kind,
    /// What the user chose. Kept while the main switch is off.
    pub mode: Mode,
    /// How many login pages have been asked for and given out. After a
    /// `login` request, `login_url` is a fresh page once this has gone up.
    #[serde(default)]
    pub login_pages: u64,
    #[serde(flatten)]
    pub status: ProfileStatus,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Exit {
    #[serde(flatten)]
    pub status: ExitStatus,
    /// Why internet traffic may go out directly in spite of it.
    pub problem: Option<String>,
}

impl DaemonStatus {
    /// The profile the user means.
    pub fn find(&self, wanted: &str) -> Result<&Profile, String> {
        let names = self.profiles.iter().map(|p| (p.status.id.as_str(), p.name.as_str(), p.label.as_str(), p.kind));
        select(names, wanted).map(|i| &self.profiles[i])
    }

    pub fn by_id(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.status.id == id)
    }

    /// A profile's name for display.
    pub fn name_of<'a>(&'a self, id: &'a str) -> &'a str {
        self.by_id(id).map_or(id, |p| &p.name)
    }
}

impl Profile {
    pub fn connected(&self) -> bool {
        self.status.state == State::Connected
    }

    /// Finds a device by its short or full name.
    pub fn device(&self, name: &str) -> Option<&Device> {
        self.status.devices.iter().find(|d| d.name == name || d.id == name)
    }
}
