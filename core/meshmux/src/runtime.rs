//! A threaded driver that connects an [`Engine`] to a TUN device,
//! the backends, and an upstream DNS resolver.
//!
//! The host must make sure the sockets this module and the backends open don't
//! loop back into the tunnel. On Android the simplest way is to exclude the
//! app itself from its own VPN (`VpnService.Builder.addDisallowedApplication`).

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard, Weak};
use std::thread;
use std::time::{Duration, Instant};

use crate::engine::{Action, Engine};
use crate::packet::{self, PROTO_TCP};
use crate::ping::Pings;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::FdTun;

/// One overlay network client.
pub trait Backend: Send + Sync {
    /// Sends an IP packet into the network.
    fn send(&self, packet: &[u8]);
}

/// How long one upstream server may take, and all of them together. By then
/// the application has asked again.
const DNS_SERVER_TIMEOUT: Duration = Duration::from_secs(3);
const DNS_TIMEOUT: Duration = Duration::from_secs(6);
/// Queries being forwarded at the same time; more are dropped. Applications
/// repeat theirs, so a burst only gets slower.
const MAX_FORWARDED: usize = 128;
/// The largest reply that fits a UDP packet.
const MAX_REPLY: usize = 65_535 - 8;

/// Whole IP packets in and out of the host's network stack.
pub trait TunDevice: Send + Sync {
    /// Waits for a packet from the host. After an error it isn't called again.
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    /// Gives the host a packet, or drops it if that would block.
    fn write(&self, packet: &[u8]);
    /// Makes [`read`](Self::read) fail, also if it is waiting right now.
    fn stop(&self);
}

/// The TUN device in use. Dropping it ends the thread that reads it.
struct Tun(Arc<dyn TunDevice>);

impl Drop for Tun {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Hands a DNS query to the host, which must call [`Runtime::dns_answer`] with
/// the same id. For hosts whose own resolver works where a plain socket may not.
pub type DnsForwarder = dyn Fn(u64, &[u8]) + Send + Sync;

/// Configures an outbound upstream DNS socket before [`UdpSocket::connect`],
/// e.g. binding it to the physical underlay interface so queries don't loop back
/// into the tunnel.
pub type DnsSocketBinder = dyn Fn(&UdpSocket, SocketAddr) -> io::Result<()> + Send + Sync;

/// How long the host may take to answer before a query is forgotten.
const PENDING_TIMEOUT: Duration = Duration::from_secs(30);

struct Pending {
    query: Vec<u8>,
    client: SocketAddrV6,
    since: Instant,
}

/// Counters for finding out where traffic gets stuck.
#[derive(Default)]
pub struct Stats {
    /// Packets the device sent into the tunnel.
    pub tun_packets: AtomicU64,
    /// DNS queries answered from the peer lists.
    pub local: AtomicU64,
    /// DNS queries that had to go further.
    pub forwarded: AtomicU64,
    /// Forwarded queries that were answered.
    pub answered: AtomicU64,
    /// Queries the host's resolver couldn't answer.
    pub host_failed: AtomicU64,
    /// Queries nobody answered.
    pub failed: AtomicU64,
    /// Packets of DNS over TCP, which isn't supported.
    pub dns_tcp: AtomicU64,
    pub last_error: Mutex<Option<String>>,
}

pub struct Runtime {
    pub stats: Stats,
    pings: Pings,
    forwarder: RwLock<Option<Arc<DnsForwarder>>>,
    dns_socket_binder: RwLock<Option<Arc<DnsSocketBinder>>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_query: AtomicU64,
    engine: RwLock<Engine>,
    backends: RwLock<HashMap<String, Arc<dyn Backend>>>,
    tun: RwLock<Option<Tun>>,
    upstream_dns: RwLock<Vec<SocketAddr>>,
    /// How many threads are asking upstream servers.
    asking: AtomicUsize,
}

impl Runtime {
    pub fn new(engine: Engine) -> Arc<Self> {
        Arc::new(Self {
            stats: Stats::default(),
            pings: Pings::default(),
            forwarder: RwLock::default(),
            dns_socket_binder: RwLock::default(),
            pending: Mutex::default(),
            next_query: AtomicU64::new(1),
            engine: RwLock::new(engine),
            backends: RwLock::default(),
            tun: RwLock::default(),
            upstream_dns: RwLock::default(),
            asking: AtomicUsize::new(0),
        })
    }

    pub fn engine(&self) -> RwLockReadGuard<'_, Engine> {
        self.engine.read().unwrap()
    }

    pub fn engine_mut(&self) -> RwLockWriteGuard<'_, Engine> {
        self.engine.write().unwrap()
    }

    pub fn set_backend(&self, id: &str, backend: Arc<dyn Backend>) {
        self.backends.write().unwrap().insert(id.to_owned(), backend);
    }

    pub fn remove_backend(&self, id: &str) -> Option<Arc<dyn Backend>> {
        self.backends.write().unwrap().remove(id)
    }

    /// Resolvers for names the engine doesn't answer itself, tried in order.
    pub fn set_upstream_dns(&self, servers: Vec<SocketAddr>) {
        *self.upstream_dns.write().unwrap() = servers;
    }

    /// Lets the host answer forwarded DNS queries itself.
    pub fn set_dns_forwarder(&self, f: Option<Arc<DnsForwarder>>) {
        *self.forwarder.write().unwrap() = f;
    }

    /// Configures sockets used to ask upstream DNS servers.
    pub fn set_dns_socket_binder(&self, binder: Option<Arc<DnsSocketBinder>>) {
        *self.dns_socket_binder.write().unwrap() = binder;
    }

    /// Starts reading a TUN file descriptor. Any previous device is stopped and
    /// closed.
    #[cfg(unix)]
    pub fn attach_tun(self: &Arc<Self>, fd: std::os::fd::OwnedFd) -> io::Result<()> {
        self.attach_device(Arc::new(FdTun::new(fd)?))
    }

    /// The same for a device of another kind.
    pub fn attach_device(self: &Arc<Self>, device: Arc<dyn TunDevice>) -> io::Result<()> {
        let (rt, reader) = (Arc::downgrade(self), device.clone());
        thread::Builder::new().name("meshmux-tun".into()).spawn(move || read_tun(&rt, &*reader))?;
        *self.tun.write().unwrap() = Some(Tun(device));
        Ok(())
    }

    /// Stops reading and closes the TUN.
    pub fn detach_tun(&self) {
        *self.tun.write().unwrap() = None;
    }

    fn handle_tun_packet(self: &Arc<Self>, pkt: &[u8]) {
        self.stats.tun_packets.fetch_add(1, Ordering::Relaxed);
        let action = self.engine().handle_tun_packet(pkt);
        if let Some(action) = action {
            if matches!(action, Action::ToTun(_)) {
                self.stats.local.fetch_add(1, Ordering::Relaxed); // only DNS answers go straight back
            }
            self.dispatch(action);
        } else if packet::parse(pkt).is_some_and(|i| i.proto == PROTO_TCP && i.dst == self.engine().plan().dns_server()) {
            self.stats.dns_tcp.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Called by a backend for every packet that arrives from its network.
    pub fn deliver_from_network(self: &Arc<Self>, profile: &str, packet: &[u8]) {
        if self.pings.take_reply(profile, packet) {
            return;
        }
        let action = self.engine().handle_network_packet(profile, packet);
        if let Some(action) = action {
            self.dispatch(action);
        }
    }

    /// Pings a profile's peers (not those known to be offline). The results
    /// turn up in [`latency`](Self::latency).
    pub fn measure_latency(&self, profile: &str) {
        let Some(backend) = self.backends.read().unwrap().get(profile).cloned() else { return };
        let requests = {
            let e = self.engine();
            let Some(net) = e.network(profile) else { return };
            let Some(me) = net.self_v4 else { return };
            self.pings.requests(profile, me, net.peers.iter().filter(|p| p.online != Some(false)).filter_map(|p| p.v4))
        };
        for r in requests {
            backend.send(&r);
        }
    }

    /// The round trip to a peer, if measured lately.
    pub fn latency(&self, profile: &str, peer: Ipv4Addr) -> Option<Duration> {
        self.pings.latency(profile, peer)
    }

    fn write_tun(&self, pkt: &[u8]) {
        if let Some(tun) = self.tun.read().unwrap().as_ref() {
            tun.0.write(pkt);
        }
    }

    fn dispatch(self: &Arc<Self>, action: Action) {
        match action {
            Action::ToTun(pkt) => self.write_tun(&pkt),
            Action::ToNetwork { profile, packet } => {
                let backend = self.backends.read().unwrap().get(&profile).cloned();
                if let Some(b) = backend {
                    b.send(&packet);
                }
            }
            Action::ForwardDns { query, client } => self.forward_dns(query, client),
        }
    }

    fn forward_dns(self: &Arc<Self>, query: Vec<u8>, client: SocketAddrV6) {
        self.stats.forwarded.fetch_add(1, Ordering::Relaxed);
        let Some(forwarder) = self.forwarder.read().unwrap().clone() else {
            return self.ask_upstream_servers(query, client);
        };
        let id = self.next_query.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = self.pending.lock().unwrap();
            pending.retain(|_, p| p.since.elapsed() < PENDING_TIMEOUT);
            if pending.len() >= MAX_FORWARDED {
                return self.dns_failed("too many lookups at once");
            }
            pending.insert(id, Pending { query: query.clone(), client, since: Instant::now() });
        }
        forwarder(id, &query);
    }

    fn dns_failed(&self, problem: &str) {
        self.stats.failed.fetch_add(1, Ordering::Relaxed);
        *self.stats.last_error.lock().unwrap() = Some(problem.to_owned());
    }

    /// Delivers the host's answer to a query given to the forwarder. `None`
    /// means it failed; the upstream servers are tried instead.
    pub fn dns_answer(self: &Arc<Self>, id: u64, reply: Option<&[u8]>) {
        let Some(p) = self.pending.lock().unwrap().remove(&id) else { return };
        match reply {
            Some(r) if (2..=MAX_REPLY).contains(&r.len()) && p.query.len() >= 2 => {
                let mut r = r.to_vec();
                r[..2].copy_from_slice(&p.query[..2]); // whoever asked again may have picked its own id
                self.reply_dns(p.client, &r);
            }
            _ => {
                self.stats.host_failed.fetch_add(1, Ordering::Relaxed);
                self.ask_upstream_servers(p.query, p.client);
            }
        }
    }

    fn reply_dns(&self, client: SocketAddrV6, reply: &[u8]) {
        self.stats.answered.fetch_add(1, Ordering::Relaxed);
        let pkt = self.engine().dns_reply(client, reply);
        self.write_tun(&pkt);
    }

    fn ask_upstream_servers(self: &Arc<Self>, query: Vec<u8>, client: SocketAddrV6) {
        if self.asking.fetch_add(1, Ordering::Relaxed) >= MAX_FORWARDED {
            self.asking.fetch_sub(1, Ordering::Relaxed);
            return self.dns_failed("too many lookups at once");
        }
        let servers = self.upstream_dns.read().unwrap().clone();
        let binder = self.dns_socket_binder.read().unwrap().clone();
        let rt = Arc::downgrade(self);
        let started = thread::Builder::new().name("meshmux-dns".into()).spawn(move || {
            let reply = ask_servers(&query, &servers, binder.as_deref(), Instant::now() + DNS_TIMEOUT);
            if let Some(rt) = rt.upgrade() {
                rt.asking.fetch_sub(1, Ordering::Relaxed);
                match reply {
                    Ok(reply) => rt.reply_dns(client, &reply),
                    Err(problem) => rt.dns_failed(&problem),
                }
            }
        });
        if let Err(e) = started {
            self.asking.fetch_sub(1, Ordering::Relaxed);
            self.dns_failed(&format!("starting a thread: {e}"));
        }
    }
}

/// Reads the TUN device until it stops or the runtime goes away.
fn read_tun(rt: &Weak<Runtime>, device: &dyn TunDevice) {
    let mut buf = vec![0u8; 65535];
    while let Ok(n) = device.read(&mut buf) {
        match rt.upgrade() {
            Some(rt) => rt.handle_tun_packet(&buf[..n]),
            None => return,
        }
    }
}

fn ask_servers(query: &[u8], servers: &[SocketAddr], binder: Option<&DnsSocketBinder>, deadline: Instant) -> Result<Vec<u8>, String> {
    let mut problem = "no upstream servers".to_string();
    for server in servers {
        if Instant::now() >= deadline {
            break;
        }
        match ask_server(query, *server, binder, deadline.min(Instant::now() + DNS_SERVER_TIMEOUT)) {
            Ok(reply) => return Ok(reply),
            Err(e) => problem = format!("{server}: {e}"),
        }
    }
    Err(problem)
}

fn ask_server(query: &[u8], server: SocketAddr, binder: Option<&DnsSocketBinder>, deadline: Instant) -> io::Result<Vec<u8>> {
    let any: IpAddr = if server.is_ipv4() { Ipv4Addr::UNSPECIFIED.into() } else { Ipv6Addr::UNSPECIFIED.into() };
    let sock = UdpSocket::bind((any, 0))?;
    if let Some(bind) = binder {
        bind(&sock, server)?;
    }
    sock.connect(server)?;
    sock.send(query)?;
    let mut buf = vec![0u8; MAX_REPLY];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        sock.set_read_timeout(Some(left))?;
        let n = sock.recv(&mut buf)?;
        // Ignore stray datagrams that don't carry our query id.
        if n >= 2 && query.len() >= 2 && buf[..2] == query[..2] {
            buf.truncate(n);
            return Ok(buf);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::addr::AddressPlan;
    use crate::dns::{build_query, parse_answers, TYPE_A};
    use crate::packet::{build_udp6, IPV6_HEADER};
    use crate::profile::{Kind, Mode, NetworkState, Peer, ProfileConfig};
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;

    struct Recorder(Mutex<Vec<Vec<u8>>>);
    impl Backend for Recorder {
        fn send(&self, packet: &[u8]) {
            self.0.lock().unwrap().push(packet.to_vec());
        }
    }

    /// Stands in for the TUN device: whole packets go in and come out.
    fn fake_tun(rt: &Arc<Runtime>) -> File {
        let mut fds = [0; 2];
        // SAFETY: fds has room for two descriptors, which nobody else owns.
        let (ours, theirs) = unsafe {
            assert_eq!(libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, fds.as_mut_ptr()), 0);
            (OwnedFd::from_raw_fd(fds[0]), UnixStream::from_raw_fd(fds[1]))
        };
        theirs.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        rt.attach_tun(ours).unwrap();
        File::from(OwnedFd::from(theirs))
    }

    fn recv(mut tun: &File) -> Vec<u8> {
        let mut buf = vec![0u8; 2048];
        let n = tun.read(&mut buf).expect("timed out");
        buf.truncate(n);
        buf
    }

    #[test]
    fn the_host_can_answer_forwarded_queries() {
        let plan = AddressPlan::new("fd00:1:2::".parse().unwrap()).unwrap();
        let rt = Runtime::new(Engine::new(plan, 1280));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        rt.set_dns_forwarder(Some(Arc::new(move |id, q: &[u8]| log.lock().unwrap().push((id, q.to_vec())))));
        let mut theirs = fake_tun(&rt);
        let query = build_query(0x1234, "example.com", TYPE_A);
        let client = "[fd00:1:2::1]:999".parse().unwrap();

        rt.forward_dns(query.clone(), client);
        let (id, q) = asked.lock().unwrap().pop().unwrap();
        assert_eq!(q, query);
        let mut reply = query.clone();
        reply[..2].copy_from_slice(&[0, 0]); // the host's resolver used its own id
        rt.dns_answer(id, Some(&reply));
        assert_eq!(&recv(&theirs)[IPV6_HEADER + 8..][..2], &[0x12, 0x34]);
        rt.dns_answer(id, Some(&reply)); // a second answer is ignored
        assert_eq!(rt.stats.answered.load(Ordering::Relaxed), 1);

        // If the host fails, the upstream servers are asked.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        rt.set_upstream_dns(vec![server.local_addr().unwrap()]);
        rt.forward_dns(query.clone(), client);
        let (id, _) = asked.lock().unwrap().pop().unwrap();
        rt.dns_answer(id, None);
        let mut buf = [0; 512];
        let (n, from) = server.recv_from(&mut buf).unwrap();
        server.send_to(&buf[..n], from).unwrap();
        assert_eq!(&recv(&theirs)[IPV6_HEADER + 8..], &query[..]);
        rt.detach_tun();
        assert_eq!(theirs.read(&mut [0; 8]).unwrap(), 0, "the device is closed at once");
    }

    #[test]
    fn end_to_end_over_a_fake_tun() {
        let plan = AddressPlan::new("fd00:1:2::".parse().unwrap()).unwrap();
        let mut engine = Engine::new(plan, 1280);
        engine
            .set_profiles(vec![ProfileConfig {
                id: "nb".into(),
                kind: Kind::NetBird,
                label: "work".into(),
                mode: Mode::On,
                slot: 1,
                overrides: Default::default(),
            }])
            .unwrap();
        engine.update_network(
            "nb",
            NetworkState {
                self_v4: Some("100.108.0.1".parse().unwrap()),
                domain: Some("netbird.cloud".into()),
                peers: vec![Peer {
                    name: "laptop.netbird.cloud".into(),
                    v4: Some("100.108.0.2".parse().unwrap()),
                    v6: None,
                    online: None,
                    relayed: None,
                    connection: None,
                }],
                ..Default::default()
            },
        );
        let rt = Runtime::new(engine);
        let backend = Arc::new(Recorder(Mutex::default()));
        rt.set_backend("nb", backend.clone());
        let mut theirs = fake_tun(&rt);

        // A DNS query from the device gets a local answer.
        let q = build_udp6("fd00:1:2::1".parse().unwrap(), 999, plan.dns_server(), 53, &build_query(5, "laptop.netbird.cloud", TYPE_A));
        theirs.write_all(&q).unwrap();
        let reply = recv(&theirs);
        assert_eq!(parse_answers(&reply[IPV6_HEADER + 8..]).unwrap().1, vec!["100.108.0.2".parse::<std::net::IpAddr>().unwrap()]);

        // A packet from the network reaches the device unchanged (On mode).
        let pkt = crate::siit::tests::ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.1".parse().unwrap(), 0);
        rt.deliver_from_network("nb", &pkt);
        assert_eq!(recv(&theirs), pkt);

        // And the device's packet reaches the backend.
        let out = crate::siit::tests::ping_v4("100.108.0.1".parse().unwrap(), "100.108.0.2".parse().unwrap(), 8);
        theirs.write_all(&out).unwrap();
        for _ in 0..100 {
            if !backend.0.lock().unwrap().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(backend.0.lock().unwrap().as_slice(), &[out]);
        rt.detach_tun();
        assert_eq!(theirs.read(&mut [0; 8]).unwrap(), 0, "the device is closed at once");
    }

    #[test]
    fn a_dropped_runtime_closes_its_tun() {
        let plan = AddressPlan::new("fd00:1:2::".parse().unwrap()).unwrap();
        let rt = Runtime::new(Engine::new(plan, 1280));
        let mut theirs = fake_tun(&rt);
        drop(rt);
        assert_eq!(theirs.read(&mut [0; 8]).unwrap(), 0);
    }

    #[test]
    fn silent_servers_cannot_hold_up_a_query_for_long() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let server = silent.local_addr().unwrap();
        let noise = thread::spawn(move || {
            // Wrong ids mustn't extend the wait.
            let mut buf = [0; 64];
            let (_, from) = silent.recv_from(&mut buf).unwrap();
            for _ in 0..20 {
                let _ = silent.send_to(&[9, 9], from);
                thread::sleep(Duration::from_millis(20));
            }
        });
        let start = Instant::now();
        let query = build_query(1, "example.com", TYPE_A);
        assert!(ask_servers(&query, &[server, server], None, start + Duration::from_millis(100)).is_err());
        assert!(start.elapsed() < Duration::from_millis(350));
        noise.join().unwrap();
    }
}
