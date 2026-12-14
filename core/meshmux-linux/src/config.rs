//! The profile list on disk (`$XDG_CONFIG_HOME/meshmux/config.json`).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use meshmux::{Kind, Mode};
use meshmux_host::ProfileSpec;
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
}

#[derive(Serialize, Deserialize)]
pub struct Config {
    /// Per-install /48; never changes, or every Qualified address would.
    pub ula_prefix: String,
    /// Slots are never reused, so an old address can't point at a new profile.
    pub next_slot: u16,
    pub profiles: Vec<Profile>,
}

pub struct Store {
    pub dir: PathBuf,
    pub config: Config,
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut buf = [0u8; N];
    fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut buf)).expect("reading /dev/urandom");
    buf
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join("config.json");
        let config = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let g: [u8; 5] = random_bytes();
                Config {
                    ula_prefix: format!("fd{:02x}:{:02x}{:02x}:{:02x}{:02x}::", g[0], g[1], g[2], g[3], g[4]),
                    next_slot: 1,
                    profiles: Vec::new(),
                }
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let store = Self { dir: dir.to_owned(), config };
        store.save()?;
        Ok(store)
    }

    pub fn save(&self) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let path = self.dir.join("config.json");
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&self.config).expect("config serializes");
        fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, &path)).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn add(&mut self, name: String, kind: Kind, label: String, backend: Value) -> Result<&Profile, String> {
        if !meshmux::profile::valid_label(&label) {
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
        self.config.profiles.push(Profile { id, name, kind, label, mode: Mode::Off, slot, backend });
        self.save()?;
        Ok(self.config.profiles.last().unwrap())
    }

    pub fn find(&self, label: &str) -> Option<usize> {
        self.config.profiles.iter().position(|p| p.label == label || p.id == label || p.name == label)
    }

    pub fn specs(&self) -> Vec<ProfileSpec> {
        self.config
            .profiles
            .iter()
            .map(|p| ProfileSpec {
                id: p.id.clone(),
                kind: p.kind,
                label: p.label.clone(),
                mode: p.mode,
                slot: p.slot,
                backend: p.backend.clone(),
            })
            .collect()
    }
}
