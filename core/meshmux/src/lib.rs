//! meshmux: run several overlay networks through one tunnel.
//!
//! Phones (and many other hosts) allow only one VPN tunnel at a time. meshmux
//! owns that tunnel and shares it between any number of overlay network
//! clients ("backends"), one per account ("profile").
//!
//! Overlay networks tend to hand out addresses from the same range
//! (`100.64.0.0/10`), so two accounts can give different peers the same
//! address. Each profile is therefore set to one of three [`Mode`]s:
//!
//! * **Off**: not connected.
//! * **On**: the network's own addresses and names, unchanged. Overlaps
//!   between On profiles are resolved in list order and reported as
//!   [`Conflict`]s.
//!   The Qualified names and addresses below work as well.
//! * **Qualified**: peers are reachable only through fully-qualified names
//!   such as `laptop.work.netbird6`, which resolve (AAAA only) to IPv6
//!   addresses in a /64 that belongs to that profile alone. Packets are
//!   translated to and from the network's IPv4 addresses statelessly
//!   (RFC 7915). Qualified profiles never collide. A single device of an On
//!   profile can be made Qualified too ([`PeerOverride`]).
//!
//! One profile of either kind may also be the device's way out to the internet
//! ([`InternetPolicy`]).
//!
//! The crate is layered so it can be reused outside the Android app:
//!
//! * [`engine::Engine`] is a pure state machine (packets in, [`Action`]s out).
//! * [`runtime::Runtime`] (feature `runtime`) drives an engine with threads, a
//!   TUN device, and [`runtime::Backend`] trait objects.

pub mod addr;
mod dns;
pub mod engine;
mod packet;
#[cfg(feature = "runtime")]
mod ping;
pub mod profile;
#[cfg(feature = "runtime")]
pub mod runtime;
mod siit;
mod snat;

pub use addr::{AddressPlan, Prefix};
pub use engine::{
    Action, Collision, ConfigError, Conflict, ConflictReason, Engine, InterfaceAddress, InternetPolicy, OnBlocker, VpnConfig, MIN_MTU,
};
pub use profile::{valid_label, Account, ConnectionInfo, ExitNode, Kind, Mode, NetworkState, Peer, PeerOverride, ProfileConfig};
