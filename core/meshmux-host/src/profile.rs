//! What a front end asks for.

use std::collections::BTreeMap;

use meshmux::{Kind, Mode, PeerOverride, ProfileConfig};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Clone)]
pub struct ProfileSpec {
    /// Also names its state directory, so only letters, digits, `-` and `_`.
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub mode: Mode,
    pub slot: u16,
    #[serde(default)]
    pub backend: Value,
    /// See [`ProfileConfig::overrides`].
    #[serde(default)]
    pub overrides: BTreeMap<String, PeerOverride>,
}

impl ProfileSpec {
    pub(crate) fn config(&self) -> ProfileConfig {
        ProfileConfig {
            id: self.id.clone(),
            kind: self.kind,
            label: self.label.clone(),
            mode: self.mode,
            slot: self.slot,
            overrides: self.overrides.clone(),
        }
    }
}

/// The exit node for the whole device.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExitChoice {
    /// Profile id.
    pub profile: String,
    /// [`ExitNode::id`](meshmux::ExitNode::id) within that profile's network.
    pub node: String,
}

/// Profile ids become directory names, and those directories get deleted:
/// nothing may point outside the state directory, or at all of it.
pub(crate) fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_plain_file_names() {
        for good in ["a", "3f2a", "b0c1-d2_E", &"x".repeat(64)] {
            assert!(valid_id(good), "{good}");
        }
        for bad in ["", ".", "..", "../a", "a/b", "/etc", "a\0", "a b", ".go-scratch", &"x".repeat(65)] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }
}
