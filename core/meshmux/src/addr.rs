//! Addresses: the IP prefix type and the address plan used by Qualified mode.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// An IP network such as `100.64.0.0/10` or `fd7a:115c:a1e0::/48`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(try_from = "String", into = "String"))]
pub struct Prefix {
    addr: IpAddr,
    len: u8,
}

impl Prefix {
    /// Builds a prefix, clearing any host bits in `addr`.
    pub fn new(addr: IpAddr, len: u8) -> Option<Self> {
        let max = if addr.is_ipv4() { 32 } else { 128 };
        if len > max {
            return None;
        }
        Some(Self { addr: mask(addr, len), len })
    }

    /// A prefix covering exactly one address.
    pub fn host(addr: IpAddr) -> Self {
        let len = if addr.is_ipv4() { 32 } else { 128 };
        Self { addr, len }
    }

    pub fn addr(&self) -> IpAddr {
        self.addr
    }

    pub fn prefix_len(&self) -> u8 {
        self.len
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        ip.is_ipv4() == self.addr.is_ipv4() && mask(ip, self.len) == self.addr
    }

    pub fn overlaps(&self, other: &Prefix) -> bool {
        self.contains(other.addr) || other.contains(self.addr)
    }
}

fn mask(addr: IpAddr, len: u8) -> IpAddr {
    match addr {
        IpAddr::V4(a) => {
            let bits = u32::from(a);
            let m = if len == 0 { 0 } else { u32::MAX << (32 - len) };
            IpAddr::V4(Ipv4Addr::from(bits & m))
        }
        IpAddr::V6(a) => {
            let bits = u128::from(a);
            let m = if len == 0 { 0 } else { u128::MAX << (128 - len) };
            IpAddr::V6(Ipv6Addr::from(bits & m))
        }
    }
}

impl fmt::Display for Prefix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.addr, self.len)
    }
}

impl FromStr for Prefix {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (addr, len) = s.split_once('/').ok_or_else(|| format!("missing '/' in prefix {s:?}"))?;
        let addr: IpAddr = addr.parse().map_err(|_| format!("bad address in prefix {s:?}"))?;
        let len: u8 = len.parse().map_err(|_| format!("bad length in prefix {s:?}"))?;
        Prefix::new(addr, len).ok_or_else(|| format!("length too long in prefix {s:?}"))
    }
}

impl TryFrom<String> for Prefix {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        s.parse()
    }
}

impl From<Prefix> for String {
    fn from(p: Prefix) -> String {
        p.to_string()
    }
}

/// Where Qualified-mode addresses live.
///
/// The install owns one random unique-local /48 (RFC 4193). Subnet 0 belongs to
/// meshmux itself (the DNS server lives there). Every profile gets a slot
/// `1..=0xffff`, and its /64 is `<prefix>:<slot>::/64`. A peer's IPv4 overlay
/// address goes in the low 32 bits, so `100.108.1.2` in slot 3 becomes
/// `fdxx:xxxx:xxxx:3::646c:102` (written `fdxx:xxxx:xxxx:3::100.108.1.2`).
///
/// The mapping is stateless: any packet can be translated both ways without a
/// connection table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AddressPlan {
    prefix: [u8; 6],
}

impl AddressPlan {
    /// Uses the /48 that `prefix` falls in. It must be a unique-local address
    /// (`fd00::/8`) so it can't collide with anything on the internet.
    pub fn new(prefix: Ipv6Addr) -> Result<Self, String> {
        let o = prefix.octets();
        if o[0] != 0xfd {
            return Err(format!("{prefix} is not in fd00::/8"));
        }
        let mut p = [0; 6];
        p.copy_from_slice(&o[..6]);
        Ok(Self { prefix: p })
    }

    /// Builds the /48 from 40 random bits, as RFC 4193 describes.
    pub fn from_global_id(global_id: [u8; 5]) -> Self {
        let mut p = [0xfd, 0, 0, 0, 0, 0];
        p[1..].copy_from_slice(&global_id);
        Self { prefix: p }
    }

    pub fn prefix(&self) -> Prefix {
        Prefix::new(IpAddr::V6(self.addr(0, 0)), 48).expect("48 is a valid length")
    }

    /// The address the DNS resolver answers on.
    pub fn dns_server(&self) -> Ipv6Addr {
        self.addr(0, 0x53)
    }

    /// The TUN's own address in subnet 0.
    pub fn host_address(&self) -> Ipv6Addr {
        self.addr(0, 1)
    }

    /// The /64 for a profile slot.
    pub fn slot_prefix(&self, slot: u16) -> Prefix {
        Prefix::new(IpAddr::V6(self.addr(slot, 0)), 64).expect("64 is a valid length")
    }

    /// The Qualified-mode address for an IPv4 overlay address in a slot.
    pub fn synthesize(&self, slot: u16, v4: Ipv4Addr) -> Ipv6Addr {
        self.addr(slot, u32::from(v4))
    }

    /// The reverse of [`synthesize`](Self::synthesize). Returns `None` for
    /// addresses outside the plan, in subnet 0, or with bits set between the
    /// slot and the embedded IPv4 address.
    pub fn split(&self, addr: Ipv6Addr) -> Option<(u16, Ipv4Addr)> {
        let o = addr.octets();
        if o[..6] != self.prefix || o[8..12] != [0; 4] {
            return None;
        }
        let slot = u16::from_be_bytes([o[6], o[7]]);
        if slot == 0 {
            return None;
        }
        Some((slot, Ipv4Addr::new(o[12], o[13], o[14], o[15])))
    }

    fn addr(&self, slot: u16, low: u32) -> Ipv6Addr {
        let mut o = [0u8; 16];
        o[..6].copy_from_slice(&self.prefix);
        o[6..8].copy_from_slice(&slot.to_be_bytes());
        o[12..].copy_from_slice(&low.to_be_bytes());
        Ipv6Addr::from(o)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> AddressPlan {
        AddressPlan::new("fd12:3456:789a::".parse().unwrap()).unwrap()
    }

    #[test]
    fn synthesize_round_trips() {
        let a = plan().synthesize(3, Ipv4Addr::new(100, 108, 1, 2));
        assert_eq!(a, "fd12:3456:789a:3::100.108.1.2".parse::<Ipv6Addr>().unwrap());
        assert_eq!(plan().split(a), Some((3, Ipv4Addr::new(100, 108, 1, 2))));
    }

    #[test]
    fn split_rejects_foreign_and_reserved_addresses() {
        assert_eq!(plan().split("fd12:3456:789b:3::1".parse().unwrap()), None);
        assert_eq!(plan().split(plan().dns_server()), None);
        assert_eq!(plan().split("fd12:3456:789a:3:1::1".parse().unwrap()), None);
    }

    #[test]
    fn rejects_non_ula_prefix() {
        assert!(AddressPlan::new("2001:db8::".parse().unwrap()).is_err());
    }

    #[test]
    fn prefix_contains_and_overlaps() {
        let cgnat: Prefix = "100.64.0.0/10".parse().unwrap();
        let nb: Prefix = "100.108.0.0/16".parse().unwrap();
        assert!(cgnat.contains("100.127.255.255".parse().unwrap()));
        assert!(!cgnat.contains("100.128.0.0".parse().unwrap()));
        assert!(cgnat.overlaps(&nb) && nb.overlaps(&cgnat));
        assert!(!nb.overlaps(&"100.109.0.0/16".parse().unwrap()));
        assert!(!cgnat.contains("::1".parse().unwrap()));
        assert_eq!("10.1.2.3/8".parse::<Prefix>().unwrap().to_string(), "10.0.0.0/8");
    }
}
