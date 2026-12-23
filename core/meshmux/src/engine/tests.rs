use super::*;
use crate::dns::{build_query, parse_answers, TYPE_A, TYPE_AAAA};
use crate::profile::{Kind, Peer};
use crate::siit::tests::{ping_v4, tcp_syn_v6};

fn plan() -> AddressPlan {
    AddressPlan::new("fd12:3456:789a::".parse().unwrap()).unwrap()
}

fn profile(id: &str, kind: Kind, label: &str, mode: Mode, slot: u16) -> ProfileConfig {
    ProfileConfig { id: id.into(), kind, label: label.into(), mode, slot, overrides: Default::default() }
}

fn peer(name: &str, v4: &str) -> Peer {
    Peer { name: name.into(), v4: Some(v4.parse().unwrap()), v6: None, online: None, relayed: None, connection: None }
}

/// Two NetBird Cloud accounts with clashing addresses, plus a tailnet.
fn engine(modes: [Mode; 3]) -> Engine {
    let mut e = Engine::new(plan(), 1280);
    e.set_profiles(vec![
        profile("a", Kind::NetBird, "work", modes[0], 1),
        profile("b", Kind::NetBird, "home", modes[1], 2),
        profile("c", Kind::Tailscale, "home", modes[2], 3),
    ])
    .unwrap();
    let nb = |me: &str, laptop: &str| NetworkState {
        self_v4: Some(me.parse().unwrap()),
        domain: Some("netbird.cloud".into()),
        prefixes: vec!["100.108.0.0/16".parse().unwrap()],
        peers: vec![peer("laptop.netbird.cloud", laptop)],
        exit_node: Some("gw".into()),
        ..Default::default()
    };
    e.update_network("a", nb("100.108.0.1", "100.108.0.2"));
    e.update_network("b", nb("100.108.0.9", "100.108.0.2")); // same laptop address as "a"
    e.update_network(
        "c",
        NetworkState {
            self_v4: Some("100.90.0.1".parse().unwrap()),
            domain: Some("tail1234.ts.net".into()),
            prefixes: vec!["100.64.0.0/10".parse().unwrap()],
            peers: vec![peer("nas.tail1234.ts.net", "100.90.0.5")],
            ..Default::default()
        },
    );
    e
}

fn ask(e: &Engine, name: &str, qtype: u16) -> Action {
    let client: Ipv6Addr = "fd12:3456:789a::1".parse().unwrap();
    let pkt = packet::build_udp6(client, 5353, e.plan().dns_server(), 53, &build_query(1, name, qtype));
    e.handle_tun_packet(&pkt).unwrap()
}

fn answers(action: Action) -> (u16, Vec<IpAddr>) {
    let Action::ToTun(pkt) = action else { panic!("expected a local answer, got {action:?}") };
    parse_answers(&pkt[packet::IPV6_HEADER + 8..]).unwrap()
}

#[test]
fn qualified_names_resolve_to_per_profile_addresses() {
    let e = engine([Mode::Qualified, Mode::Qualified, Mode::Qualified]);
    let (_, a) = answers(ask(&e, "laptop.work.netbird6", TYPE_AAAA));
    let (_, b) = answers(ask(&e, "laptop.home.netbird6", TYPE_AAAA));
    assert_eq!(a, vec!["fd12:3456:789a:1::100.108.0.2".parse::<IpAddr>().unwrap()]);
    assert_eq!(b, vec!["fd12:3456:789a:2::100.108.0.2".parse::<IpAddr>().unwrap()]);
    assert_eq!(answers(ask(&e, "nas.home.tailscale6", TYPE_AAAA)).1.len(), 1);
    assert_eq!(answers(ask(&e, "laptop.work.netbird6", TYPE_A)), (0, vec![]), "A is NODATA");
    assert_eq!(answers(ask(&e, "ghost.work.netbird6", TYPE_AAAA)).0, 3);
    assert_eq!(answers(ask(&e, "laptop.nope.netbird6", TYPE_AAAA)).0, 3);
}

#[test]
fn other_names_are_forwarded() {
    let e = engine([Mode::Qualified, Mode::Qualified, Mode::Qualified]);
    assert!(matches!(ask(&e, "example.com", TYPE_A), Action::ForwardDns { .. }));
    // Qualified profiles don't answer their native zone.
    assert!(matches!(ask(&e, "laptop.netbird.cloud", TYPE_A), Action::ForwardDns { .. }));
}

#[test]
fn on_mode_answers_native_names_first_profile_wins() {
    let e = engine([Mode::Off, Mode::On, Mode::On]);
    assert_eq!(answers(ask(&e, "laptop.netbird.cloud", TYPE_A)).1, vec!["100.108.0.2".parse::<IpAddr>().unwrap()]);
    assert_eq!(answers(ask(&e, "nas.tail1234.ts.net", TYPE_A)).1, vec!["100.90.0.5".parse::<IpAddr>().unwrap()]);
    assert!(matches!(ask(&e, "funnel.tail1234.ts.net", TYPE_A), Action::ForwardDns { .. }));
}

#[test]
fn qualified_packets_are_translated_both_ways() {
    let e = engine([Mode::Qualified, Mode::Qualified, Mode::Off]);
    let me = e.plan().synthesize(2, "100.108.0.9".parse().unwrap());
    let laptop = e.plan().synthesize(2, "100.108.0.2".parse().unwrap());
    let Some(Action::ToNetwork { profile, packet: out }) = e.handle_tun_packet(&tcp_syn_v6(me, laptop)) else { panic!() };
    assert_eq!(profile, "b");
    let info = packet::parse(&out).unwrap();
    assert_eq!(info.src, "100.108.0.9".parse::<IpAddr>().unwrap());
    assert_eq!(info.dst, "100.108.0.2".parse::<IpAddr>().unwrap());

    let reply = ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.9".parse().unwrap(), 0);
    let Some(Action::ToTun(v6)) = e.handle_network_packet("b", &reply) else { panic!() };
    let info = packet::parse(&v6).unwrap();
    assert_eq!((info.src, info.dst), (IpAddr::V6(laptop), IpAddr::V6(me)));
}

#[test]
fn off_and_unknown_destinations_are_dropped() {
    let e = engine([Mode::Off, Mode::Qualified, Mode::Off]);
    let a = e.plan().synthesize(1, "100.108.0.2".parse().unwrap());
    assert_eq!(e.handle_tun_packet(&tcp_syn_v6(e.plan().host_address(), a)), None);
    let ping = ping_v4("100.90.0.1".parse().unwrap(), "100.90.0.5".parse().unwrap(), 8);
    assert_eq!(e.handle_tun_packet(&ping), None);
    assert_eq!(e.handle_network_packet("a", &ping), None);
}

#[test]
fn on_mode_routes_by_peer_then_prefix() {
    let e = engine([Mode::Off, Mode::On, Mode::On]);
    let route = |dst: &str| match e.handle_tun_packet(&ping_v4("100.108.0.9".parse().unwrap(), dst.parse().unwrap(), 8)) {
        Some(Action::ToNetwork { profile, .. }) => profile,
        other => panic!("{other:?}"),
    };
    assert_eq!(route("100.90.0.5"), "c", "known tailscale peer");
    assert_eq!(route("100.108.0.2"), "b", "known netbird peer");
    assert_eq!(route("100.108.7.7"), "b", "/16 beats /10");
    assert_eq!(route("100.70.0.1"), "c", "only the /10 matches");
}

#[test]
fn conflicts_between_on_profiles() {
    let e = engine([Mode::On, Mode::On, Mode::Off]);
    let c = e.conflicts();
    assert!(c.iter().all(|c| c.winner == "a" && c.loser == "b"));
    assert!(c.iter().any(|c| matches!(c.reason, ConflictReason::Prefix { .. })));
    assert!(c.iter().any(|c| c.reason == ConflictReason::PeerAddresses { addrs: vec!["100.108.0.2".parse().unwrap()] }));
    assert!(engine([Mode::Qualified, Mode::Qualified, Mode::On]).conflicts().is_empty());
}

#[test]
fn vpn_config_lists_addresses_and_routes() {
    let cfg = engine([Mode::Qualified, Mode::Off, Mode::On]).vpn_config();
    let addrs: Vec<String> = cfg.addresses.iter().map(|a| format!("{}/{}", a.addr, a.prefix_len)).collect();
    assert_eq!(addrs, ["fd12:3456:789a::1/64", "fd12:3456:789a:1::646c:1/64", "fd12:3456:789a:3::645a:1/64", "100.90.0.1/32"]);
    let routes: Vec<String> = cfg.routes.iter().map(|r| r.to_string()).collect();
    assert_eq!(routes, ["fd12:3456:789a::/48", "2000::/128", "100.64.0.0/10"]);
    assert_eq!(cfg.dns_servers, vec!["fd12:3456:789a::53".parse::<IpAddr>().unwrap()]);
}

#[test]
fn rejects_bad_profile_lists() {
    let mut e = Engine::new(plan(), 1280);
    let p = |id: &str, label: &str, slot| profile(id, Kind::NetBird, label, Mode::On, slot);
    assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("a", "y", 2)]), Err(ConfigError::DuplicateId("a".into())));
    assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("b", "y", 1)]), Err(ConfigError::DuplicateSlot(1)));
    assert_eq!(e.set_profiles(vec![p("a", "x", 1), p("b", "x", 2)]), Err(ConfigError::DuplicateLabel("x".into())));
    assert_eq!(e.set_profiles(vec![p("a", "X", 1)]), Err(ConfigError::InvalidLabel("X".into())));
    assert_eq!(e.set_profiles(vec![p("a", "x", 0)]), Err(ConfigError::ReservedSlot));
}

fn exit(profile: &str, node: &str) -> InternetPolicy {
    InternetPolicy::Exit { profile: profile.into(), node: node.into() }
}

fn with_override(modes: [Mode; 3], o: PeerOverride) -> Engine {
    let mut e = engine(modes);
    let mut configs: Vec<ProfileConfig> = e.profiles().cloned().collect();
    configs[0].overrides.insert("laptop.netbird.cloud".into(), o);
    e.set_profiles(configs).unwrap();
    e
}

fn sent(e: &Engine, pkt: &[u8]) -> Option<(String, packet::IpInfo)> {
    match e.handle_tun_packet(pkt)? {
        Action::ToNetwork { profile, packet } => Some((profile, packet::parse(&packet).unwrap())),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_device_made_qualified_gives_up_its_address() {
    let e = with_override([Mode::On, Mode::On, Mode::Off], PeerOverride::Qualified);
    let me: Ipv4Addr = "100.108.0.1".parse().unwrap();
    let laptop: Ipv4Addr = "100.108.0.2".parse().unwrap();
    // The shared address now reaches the lower-priority profile's laptop.
    assert_eq!(sent(&e, &ping_v4(me, laptop, 8)).unwrap().0, "b");
    // This one answers on its Qualified address, by its Qualified name.
    let q = e.plan().synthesize(1, laptop);
    assert_eq!(answers(ask(&e, "laptop.work.netbird6", TYPE_AAAA)).1, vec![IpAddr::V6(q)]);
    let (profile, info) = sent(&e, &tcp_syn_v6(e.plan().synthesize(1, me), q)).unwrap();
    assert_eq!((profile.as_str(), info.dst), ("a", IpAddr::V4(laptop)));
    // Replies are translated, and the tunnel has an address to receive them.
    let Some(Action::ToTun(back)) = e.handle_network_packet("a", &ping_v4(laptop, me, 0)) else { panic!() };
    assert_eq!(packet::parse(&back).unwrap().src, IpAddr::V6(q));
    assert!(e.vpn_config().addresses.iter().any(|a| a.addr == IpAddr::V6(e.plan().synthesize(1, me))));
    assert!(!e.conflicts().iter().any(|c| matches!(c.reason, ConflictReason::PeerAddresses { .. })));
}

#[test]
fn qualified_names_work_in_on_mode_too() {
    let e = engine([Mode::On, Mode::On, Mode::Off]);
    let (me, laptop): (Ipv4Addr, Ipv4Addr) = ("100.108.0.9".parse().unwrap(), "100.108.0.2".parse().unwrap());
    // "b" loses the shared address, but its laptop still has its own name.
    let q = e.plan().synthesize(2, laptop);
    assert_eq!(answers(ask(&e, "laptop.home.netbird6", TYPE_AAAA)).1, vec![IpAddr::V6(q)]);
    assert_eq!(answers(ask(&e, "laptop.netbird.cloud", TYPE_A)).1, vec![IpAddr::V4(laptop)]);
    let host = e.plan().host_address(); // whichever address the OS picks
    let syn = tcp_syn_v6(host, q);
    let Some(Action::ToNetwork { profile, packet: out }) = e.handle_tun_packet(&syn) else { panic!() };
    assert_eq!(profile, "b");

    // The answer goes back to the Qualified address...
    let reply = swap_direction(&out);
    let Some(Action::ToTun(back)) = e.handle_network_packet("b", &reply) else { panic!() };
    let info = packet::parse(&back).unwrap();
    assert_eq!((info.src, info.dst), (IpAddr::V6(q), IpAddr::V6(host)));
    // ...while what the laptop sends by itself arrives unchanged.
    let ping = ping_v4(laptop, me, 8);
    assert_eq!(e.handle_network_packet("b", &ping), Some(Action::ToTun(ping)));
    // The same ports used natively afterwards are native again.
    let Some(Action::ToNetwork { .. }) = e.handle_tun_packet(&out) else { panic!() };
    let e2 = engine([Mode::On, Mode::Off, Mode::Off]);
    let q = e2.plan().synthesize(1, laptop);
    let Some(Action::ToNetwork { packet: out, .. }) = e2.handle_tun_packet(&tcp_syn_v6(host, q)) else { panic!() };
    e2.handle_tun_packet(&out);
    assert_eq!(e2.handle_network_packet("a", &swap_direction(&out)), Some(Action::ToTun(swap_direction(&out))));
}

/// The IPv4 TCP packet going the other way: addresses and ports swapped.
fn swap_direction(pkt: &[u8]) -> Vec<u8> {
    let mut out = pkt.to_vec();
    out[12..16].copy_from_slice(&pkt[16..20]);
    out[16..20].copy_from_slice(&pkt[12..16]);
    out[20..22].copy_from_slice(&pkt[22..24]);
    out[22..24].copy_from_slice(&pkt[20..22]);
    out
}

#[test]
fn collisions_name_the_other_device() {
    let e = with_override([Mode::On, Mode::On, Mode::Off], PeerOverride::Ignore);
    let laptop = peer("laptop.netbird.cloud", "100.108.0.2");
    let a = e.collisions("a", &laptop);
    assert_eq!((a[0].profile.as_str(), a[0].other_wins), ("b", false));
    assert!(e.collisions("b", &laptop)[0].other_wins);
    assert!(!e.conflicts().iter().any(|c| matches!(c.reason, ConflictReason::PeerAddresses { .. })), "ignored");
    assert!(engine([Mode::On, Mode::Qualified, Mode::Off]).collisions("a", &laptop).is_empty());
}

#[test]
fn exit_node_carries_internet_traffic_from_any_mode() {
    for mode in [Mode::On, Mode::Qualified] {
        let mut e = engine([mode, Mode::Off, Mode::On]);
        let me: Ipv4Addr = "100.90.0.1".parse().unwrap(); // the OS picked profile c's address
        let site: Ipv4Addr = "93.184.216.34".parse().unwrap();
        assert_eq!(e.handle_tun_packet(&ping_v4(me, site, 8)), None);
        assert!(!e.vpn_config().routes.iter().any(|r| r.prefix_len() == 0));

        e.set_internet_policy(exit("a", "gw"));
        let (profile, info) = sent(&e, &ping_v4(me, site, 8)).unwrap();
        assert_eq!((profile.as_str(), info.src), ("a", "100.108.0.1".parse().unwrap()));
        let Some(Action::ToTun(back)) = e.handle_network_packet("a", &ping_v4(site, "100.108.0.1".parse().unwrap(), 0)) else { panic!() };
        let info = packet::parse(&back).unwrap();
        assert_eq!((info.src, info.dst), (IpAddr::V4(site), IpAddr::V4(me)), "native, back to the sender");
        let cfg = e.vpn_config();
        assert_eq!(cfg.routes.iter().filter(|r| r.prefix_len() == 0).count(), 2);
        assert!(cfg.addresses.iter().any(|a| a.addr == "100.108.0.1".parse::<IpAddr>().unwrap()));
        // Other networks and local traffic keep their own paths.
        assert_eq!(sent(&e, &ping_v4(me, "100.90.0.5".parse().unwrap(), 8)).unwrap().0, "c");
        assert_eq!(e.handle_tun_packet(&ping_v4(me, "224.0.0.251".parse().unwrap(), 8)), None);
    }
}

#[test]
fn the_internet_is_blocked_until_the_exit_is_ready() {
    let mut e = engine([Mode::Off, Mode::On, Mode::Off]);
    let ping = ping_v4("192.168.1.5".parse().unwrap(), "93.184.216.34".parse().unwrap(), 8);
    let captured = |e: &Engine| e.vpn_config().routes.iter().filter(|r| r.prefix_len() == 0).count() == 2;
    assert!(!captured(&e));

    e.set_internet_policy(exit("a", "gw"));
    assert!(!e.exit_active() && captured(&e), "profile is off");
    assert_eq!(e.handle_tun_packet(&ping), None);
    e.set_internet_policy(exit("b", "other"));
    assert!(!e.exit_active() && captured(&e), "the network still uses another exit node");
    assert_eq!(e.handle_tun_packet(&ping), None);
    e.set_internet_policy(exit("b", "gw"));
    assert!(e.exit_active());
    assert!(e.handle_tun_packet(&ping).is_some());
    e.update_network("b", NetworkState::default());
    assert!(!e.exit_active() && captured(&e), "no address yet");
    assert_eq!(e.handle_tun_packet(&ping), None);

    e.set_internet_policy(InternetPolicy::Block);
    assert!(captured(&e));
    assert_eq!(e.handle_tun_packet(&ping), None);
    // No way around it: neither by a Qualified address nor by a route.
    let sneaky = e.plan().synthesize(2, "93.184.216.34".parse().unwrap());
    assert_eq!(e.handle_tun_packet(&tcp_syn_v6(e.plan().host_address(), sneaky)), None);
    e.update_network(
        "b",
        NetworkState { self_v4: Some("100.108.0.9".parse().unwrap()), prefixes: vec!["0.0.0.0/0".parse().unwrap()], ..Default::default() },
    );
    assert_eq!(e.handle_tun_packet(&ping), None);
}

#[test]
fn a_network_only_names_its_own_zone() {
    let mut e = engine([Mode::On, Mode::Off, Mode::On]);
    let names = |domain: &str, peers: [&str; 2]| NetworkState {
        self_v4: Some("100.108.0.1".parse().unwrap()),
        domain: Some(domain.into()),
        peers: peers.iter().map(|n| peer(n, "100.108.0.2")).collect(),
        ..Default::default()
    };
    e.update_network("a", names("NetBird.cloud.", ["google.com", "evilnetbird.cloud"]));
    e.update_network("c", names("tail1234.ts.net", ["shared.tail9.ts.net", "NAS.tail1234.ts.net"]));
    assert!(matches!(ask(&e, "google.com", TYPE_A), Action::ForwardDns { .. }));
    assert!(matches!(ask(&e, "evilnetbird.cloud", TYPE_A), Action::ForwardDns { .. }));
    assert_eq!(answers(ask(&e, "shared.tail9.ts.net", TYPE_A)).1.len(), 1, "a device shared from another tailnet");
    assert_eq!(answers(ask(&e, "nas.tail1234.ts.net", TYPE_A)).1.len(), 1);
    assert_eq!(answers(ask(&e, "nas.home.tailscale6", TYPE_AAAA)).1.len(), 1, "whatever the case");
}

#[test]
fn unreadable_queries_are_not_forwarded() {
    let e = engine([Mode::Qualified, Mode::Off, Mode::Off]);
    let mut q = build_query(1, "laptop.work.netbird6", TYPE_AAAA);
    q[5] = 2; // claims two questions
    let pkt = packet::build_udp6("fd12:3456:789a::1".parse().unwrap(), 5353, e.plan().dns_server(), 53, &q);
    assert!(matches!(e.handle_tun_packet(&pkt), Some(Action::ToTun(_))));
}

#[test]
fn replies_find_the_address_they_were_sent_from() {
    for mode in [Mode::Qualified, Mode::On] {
        let e = engine([mode, Mode::Off, Mode::Off]);
        let q = e.plan().synthesize(1, "100.108.0.2".parse().unwrap());
        // The host may not have the profile's own address on the device yet.
        let host = e.plan().host_address();
        let Some(Action::ToNetwork { packet: out, .. }) = e.handle_tun_packet(&tcp_syn_v6(host, q)) else { panic!() };
        let Some(Action::ToTun(back)) = e.handle_network_packet("a", &swap_direction(&out)) else { panic!() };
        assert_eq!(packet::parse(&back).unwrap().dst, IpAddr::V6(host), "{mode}");
    }
}

#[test]
fn changing_the_exit_keeps_connections_inside_the_network() {
    let mut e = engine([Mode::Off, Mode::On, Mode::On]);
    e.set_internet_policy(exit("b", "gw"));
    // The OS picked the tailnet's address for both.
    let other: Ipv4Addr = "100.90.0.1".parse().unwrap();
    let (inside, outside): (Ipv4Addr, Ipv4Addr) = ("100.108.0.2".parse().unwrap(), "93.184.216.34".parse().unwrap());
    let reply_goes_to = |e: &Engine, from| {
        let Some(Action::ToTun(back)) = e.handle_network_packet("b", &ping_v4(from, "100.108.0.9".parse().unwrap(), 0)) else { panic!() };
        packet::parse(&back).unwrap().dst
    };
    for remote in [inside, outside] {
        e.handle_tun_packet(&ping_v4(other, remote, 8)).unwrap();
        assert_eq!(reply_goes_to(&e, remote), IpAddr::V4(other));
    }
    e.set_internet_policy(InternetPolicy::Split);
    assert_eq!(reply_goes_to(&e, inside), IpAddr::V4(other));
    assert_ne!(reply_goes_to(&e, outside), IpAddr::V4(other));
}

#[test]
fn an_address_given_up_is_not_routed_by_prefix() {
    let e = with_override([Mode::On, Mode::Off, Mode::Off], PeerOverride::Qualified);
    let me = "100.108.0.1".parse().unwrap();
    assert_eq!(e.handle_tun_packet(&ping_v4(me, "100.108.0.2".parse().unwrap(), 8)), None, "its answers would be translated");
    assert!(e.handle_tun_packet(&ping_v4(me, "100.108.0.3".parse().unwrap(), 8)).is_some());
}

#[test]
fn on_blockers_detect_colliding_addresses_against_on_profiles() {
    let e = engine([Mode::On, Mode::Qualified, Mode::Qualified]);
    // b shares peer address 100.108.0.2 with a, which is On.
    let blockers = e.on_blockers("b");
    assert_eq!(blockers.len(), 1);
    assert_eq!(blockers[0].profile, "a");
    assert_eq!(blockers[0].addrs, vec!["100.108.0.2".parse::<IpAddr>().unwrap()]);
    // c (Tailscale) does not share addresses with a.
    assert!(e.on_blockers("c").is_empty());
    // When a is Qualified, b is no longer blocked from turning On.
    let e2 = engine([Mode::Qualified, Mode::Qualified, Mode::Qualified]);
    assert!(e2.on_blockers("b").is_empty());
}
