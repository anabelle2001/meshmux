//! The profile list on disk (`config.json` in the daemon's directory).

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use meshmux::{Kind, Mode, PeerOverride};
use meshmux_host::{create_private_dir, valid_id, ExitChoice, ExitMode, ExitPolicy, ProfileSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize, Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub label: String,
    pub mode: Mode,
    pub slot: u16,
    #[serde(default)]
    pub backend: Value,
    /// Per-device decisions, keyed by the network's own name for the device.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, PeerOverride>,
}

fn yes() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    /// Per-install /48; never changes, or every Qualified address would.
    pub ula_prefix: String,
    /// Slots are never reused, so an old address can't point at a new profile.
    pub next_slot: u16,
    pub profiles: Vec<Profile>,
    /// The main switch. Off disconnects everything but keeps the modes.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Legacy single exit-node field, migrated into [`Self::exit_policy`] on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node: Option<ExitChoice>,
    #[serde(default)]
    pub exit_policy: ExitPolicy,
}

/// Finds the profile called `wanted` among (id, name, label, kind): by its id,
/// its zone (`work.netbird6`), or its name or label if only one has that.
pub fn select<'a>(profiles: impl Iterator<Item = (&'a str, &'a str, &'a str, Kind)>, wanted: &str) -> Result<usize, String> {
    let mut matching = Vec::new();
    for (i, (id, name, label, kind)) in profiles.enumerate() {
        let zone = format!("{label}.{}", kind.qualified_suffix());
        if id == wanted || zone == wanted {
            return Ok(i);
        }
        if label == wanted || name.eq_ignore_ascii_case(wanted) {
            matching.push((i, zone));
        }
    }
    match &matching[..] {
        [] => Err(format!("no profile {wanted:?}")),
        [(i, _)] => Ok(*i),
        several => {
            let zones: Vec<&str> = several.iter().map(|(_, zone)| zone.as_str()).collect();
            Err(format!("several profiles are called {wanted:?}; use one of {}", zones.join(", ")))
        }
    }
}

pub struct Store {
    pub dir: PathBuf,
    pub config: Config,
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).expect("the system has random numbers");
    buf
}

/// On Windows the directory's permissions keep others out.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.write(true).create(true).truncate(true).open(path)?;
    f.write_all(text.as_bytes())
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("config.json");
        let mut config: Config = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let g: [u8; 5] = random_bytes();
                Config {
                    ula_prefix: format!("fd{:02x}:{:02x}{:02x}:{:02x}{:02x}::", g[0], g[1], g[2], g[3], g[4]),
                    next_slot: 1,
                    profiles: Vec::new(),
                    enabled: true,
                    exit_node: None,
                    exit_policy: ExitPolicy::default(),
                }
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        if let Some(old) = config.exit_node.take() {
            if config.exit_policy.mode == ExitMode::Disabled && config.exit_policy.nodes.is_empty() {
                config.exit_policy = ExitPolicy { mode: ExitMode::AlwaysOn, nodes: vec![old] };
            }
        }
        // They name directories, which get deleted along with the profile.
        if let Some(p) = config.profiles.iter().find(|p| !valid_id(&p.id)) {
            return Err(format!("{}: profile {:?} has the invalid id {:?}", path.display(), p.name, p.id));
        }
        let store = Self { dir: dir.to_owned(), config };
        store.save()?;
        Ok(store)
    }

    pub fn save(&self) -> Result<(), String> {
        create_private_dir(&self.dir).map_err(|e| e.to_string())?;
        let path = self.dir.join("config.json");
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.config).expect("config serializes");
        // Setup and auth keys are in here.
        write_private(&tmp, &text).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn add(&mut self, name: String, kind: Kind, label: String, backend: Value) -> Result<&Profile, String> {
        if !meshmux::valid_label(&label) {
            return Err(format!("{label:?} isn't a valid label (lowercase letters, digits, '-')"));
        }
        if self.config.profiles.iter().any(|p| p.kind == kind && p.label == label) {
            return Err(format!("there is already a {kind:?} profile labelled {label:?}"));
        }
        let slot = self.config.next_slot;
        if slot == 0 {
            return Err("out of slots".into());
        }
        self.config.next_slot = slot.wrapping_add(1);
        let id = random_bytes::<8>().iter().map(|b| format!("{b:02x}")).collect();
        self.config.profiles.push(Profile { id, name, kind, label, mode: Mode::Off, slot, backend, overrides: BTreeMap::new() });
        self.save()?;
        Ok(self.config.profiles.last().unwrap())
    }

    /// Changes how a profile is called. The network doesn't see either name.
    pub fn rename(&mut self, index: usize, name: String, label: String) -> Result<(), String> {
        if !meshmux::valid_label(&label) {
            return Err(format!("{label:?} isn't a valid label (lowercase letters, digits, '-')"));
        }
        let kind = self.config.profiles[index].kind;
        if self.config.profiles.iter().enumerate().any(|(i, p)| i != index && p.kind == kind && p.label == label) {
            return Err(format!("there is already a {kind:?} profile labelled {label:?}"));
        }
        let p = &mut self.config.profiles[index];
        (p.name, p.label) = (name, label);
        self.save()
    }

    /// Deletes the state of profiles that aren't there any more: somebody may
    /// have stopped us in the middle of removing one, and it holds keys.
    pub fn remove_orphans(&self, state_dir: &Path) {
        let ours = |name: &str| name.len() == 16 && name.bytes().all(|b| b.is_ascii_hexdigit()); // see `add`
        for entry in fs::read_dir(state_dir).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if ours(&name) && !self.config.profiles.iter().any(|p| p.id == name) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    /// The position of the profile the user means.
    pub fn find(&self, wanted: &str) -> Result<usize, String> {
        select(self.config.profiles.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.label.as_str(), p.kind)), wanted)
    }

    /// Whether internet traffic should stay blocked until an exit node is ready.
    pub fn uses_exit_node(&self) -> bool {
        if !self.config.enabled || self.config.exit_policy.mode != ExitMode::AlwaysOn {
            return false;
        }
        let off = |id: &str| self.config.profiles.iter().any(|p| p.id == id && p.mode == Mode::Off);
        self.config.exit_policy.nodes.is_empty() || self.config.exit_policy.nodes.iter().any(|e| !off(&e.profile))
    }

    pub fn specs(&self) -> Vec<ProfileSpec> {
        self.config
            .profiles
            .iter()
            .map(|p| ProfileSpec {
                id: p.id.clone(),
                kind: p.kind,
                label: p.label.clone(),
                mode: if self.config.enabled { p.mode } else { Mode::Off },
                slot: p.slot,
                backend: p.backend.clone(),
                overrides: p.overrides.clone(),
            })
            .collect()
    }
}
