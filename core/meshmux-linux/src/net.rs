//! The Linux side of the tunnel. Needs CAP_NET_ADMIN (root, or root inside a
//! user+network namespace).

mod dns;
mod routing;
mod tun;

pub use dns::{configure_resolved, system_resolvers};
pub use routing::{release_internet, Interface, INTERNET_PROBLEM};
pub use tun::open_tun;
