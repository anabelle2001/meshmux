//! What the daemon needs from the operating system.

use std::collections::HashSet;
use std::hash::Hash;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use meshmux::runtime::{DnsSocketBinder, TunDevice};
use meshmux::VpnConfig;

/// The tunnel's network interface.
pub trait System {
    fn name(&self) -> &str;

    /// Makes a new interface if somebody deleted it.
    fn reopen(&mut self) -> io::Result<Option<Arc<dyn TunDevice>>>;

    /// Brings the interface's addresses and routes in line with `cfg`. Returns
    /// the problems it hit; it keeps going after one. Called again to retry.
    fn apply(&mut self, cfg: &VpnConfig) -> Vec<String>;

    /// Sends lookups of names in `domains`, and only those, to `servers`.
    /// `None` if this machine has no way to do that.
    fn split_dns(&mut self, servers: &[IpAddr], domains: &[String]) -> Option<Result<(), String>>;

    /// The machine's own nameservers, except `exclude`, which are ours.
    fn resolvers(&self, exclude: &[IpAddr]) -> Vec<SocketAddr>;

    /// Whether [`apply`](Self::apply) can send internet traffic into the
    /// tunnel without the clients' own going round in circles.
    fn can_use_exit_node(&self) -> bool;

    /// Optional socket-setup hook for upstream DNS queries, so they bypass the
    /// tunnel on platforms without process/user-based routing.
    fn dns_socket_binder(&self) -> Option<Arc<DnsSocketBinder>> {
        None
    }
}

/// How problems start that let internet traffic take the wrong way.
pub const INTERNET_PROBLEM: &str = "exit node";

/// Makes `have` equal to `want`: one `change` (true: add) for everything in
/// `want`, then one for everything that has to go. First adding, because
/// systems may remove an interface's routes along with its last address.
/// Removing what isn't there should succeed. What fails is tried again by the
/// next call.
pub fn sync<T: Eq + Hash + Clone>(
    have: &mut HashSet<T>,
    want: &HashSet<T>,
    errors: &mut Vec<String>,
    change: impl Fn(&T, bool) -> Result<(), String>,
) {
    let mut changes: Vec<(T, bool)> = want.iter().map(|x| (x.clone(), true)).collect();
    changes.extend(have.difference(want).map(|x| (x.clone(), false)));
    for (item, add) in changes {
        match change(&item, add) {
            Err(e) => errors.push(e),
            Ok(()) if add => drop(have.insert(item)),
            Ok(()) => drop(have.remove(&item)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_changes_are_tried_again() {
        let set = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<HashSet<_>>();
        let (mut have, want) = (set(&["old", "keep"]), set(&["keep", "new", "bad"]));
        let mut errors = Vec::new();
        let order = std::cell::RefCell::new(Vec::new());
        sync(&mut have, &want, &mut errors, |x, add| {
            order.borrow_mut().push(add);
            if x == "bad" {
                Err(x.clone())
            } else {
                Ok(())
            }
        });
        assert_eq!(order.into_inner(), [true, true, true, false], "adds first, also what is there");
        assert_eq!((&have, &errors[..]), (&set(&["keep", "new"]), &["bad".to_string()][..]));
        sync(&mut have, &want, &mut errors, |_, _| Ok(()));
        assert_eq!(have, want);
        sync(&mut have, &set(&[]), &mut errors, |x, _| if x == "new" { Err("busy".into()) } else { Ok(()) });
        assert_eq!(have, set(&["new"]), "what couldn't be removed is still there");
    }
}
