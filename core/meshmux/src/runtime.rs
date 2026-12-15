//! A threaded driver that connects an [`Engine`] to a TUN file descriptor,
//! the backends, and an upstream DNS resolver.
//!
//! The host must make sure the sockets this module and the backends open don't
//! loop back into the tunnel. On Android the simplest way is to exclude the
//! app itself from its own VPN (`VpnService.Builder.addDisallowedApplication`).

use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, SocketAddrV6, UdpSocket};
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::engine::{Action, Engine};
use crate::packet::{self, PROTO_TCP};
use crate::ping::Pings;

/// One overlay network client.
pub trait Backend: Send + Sync {
    /// Sends an IP packet into the network.
    fn send(&self, packet: &[u8]);
}

const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const POLL_MS: i32 = 250;

struct Tun {
    fd: RawFd,
    stop: AtomicBool,
}

impl Tun {
    fn write(&self, pkt: &[u8]) {
        // SAFETY: fd stays open until the Tun is dropped, and pkt is a valid buffer.
        unsafe { libc::write(self.fd, pkt.as_ptr().cast(), pkt.len()) };
    }
}

impl Drop for Tun {
    fn drop(&mut self) {
        // SAFETY: the Tun owns fd; nothing else closes it.
        unsafe { libc::close(self.fd) };
    }
}

/// Hands a DNS query to the host, which must call [`Runtime::dns_answer`] with
/// the same id. For hosts whose own resolver works where a plain socket may not.
pub type DnsForwarder = dyn Fn(u64, &[u8]) + Send + Sync;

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
    pub pings: Pings,
    forwarder: RwLock<Option<Arc<DnsForwarder>>>,
    pending: Mutex<HashMap<u64, Pending>>,
    next_query: AtomicU64,
    engine: RwLock<Engine>,
    backends: RwLock<HashMap<String, Arc<dyn Backend>>>,
    tun: RwLock<Option<Arc<Tun>>>,
    upstream_dns: RwLock<Vec<SocketAddr>>,
}

impl Runtime {
    pub fn new(engine: Engine) -> Arc<Self> {
        Arc::new(Self {
            stats: Stats::default(),
            pings: Pings::default(),
            forwarder: RwLock::default(),
            pending: Mutex::default(),
            next_query: AtomicU64::new(1),
            engine: RwLock::new(engine),
            backends: RwLock::default(),
            tun: RwLock::default(),
            upstream_dns: RwLock::default(),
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

    /// Takes ownership of a TUN file descriptor and starts reading it. Any
    /// previous TUN is stopped and closed.
    pub fn attach_tun(self: &Arc<Self>, fd: RawFd) -> io::Result<()> {
        // SAFETY: fcntl on a caller-provided descriptor; failure is reported.
        if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            return Err(io::Error::last_os_error());
        }
        let tun = Arc::new(Tun { fd, stop: AtomicBool::new(false) });
        if let Some(old) = self.tun.write().unwrap().replace(tun.clone()) {
            old.stop.store(true, Ordering::Relaxed);
        }
        let rt = Arc::downgrade(self);
        thread::Builder::new().name("meshmux-tun".into()).spawn(move || {
            let mut buf = vec![0u8; 65535];
            while !tun.stop.load(Ordering::Relaxed) {
                let mut pfd = libc::pollfd { fd: tun.fd, events: libc::POLLIN, revents: 0 };
                // SAFETY: one valid pollfd.
                let ready = unsafe { libc::poll(&mut pfd, 1, POLL_MS) };
                if ready <= 0 {
                    continue;
                }
                if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    break;
                }
                // SAFETY: buf is writable for its whole length.
                let n = unsafe { libc::read(tun.fd, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    continue;
                }
                let Some(rt) = rt.upgrade() else { break };
                let pkt = &buf[..n as usize];
                let action = rt.engine().handle_tun_packet(pkt);
                rt.stats.tun_packets.fetch_add(1, Ordering::Relaxed);
                if let Some(action) = action {
                    if matches!(action, Action::ToTun(_)) {
                        rt.stats.local.fetch_add(1, Ordering::Relaxed); // only DNS answers go straight back
                    }
                    rt.dispatch(action);
                } else if packet::parse(pkt).is_some_and(|i| i.proto == PROTO_TCP && i.dst == rt.engine().plan().dns_server()) {
                    rt.stats.dns_tcp.fetch_add(1, Ordering::Relaxed);
                }
            }
        })?;
        Ok(())
    }

    /// Stops reading and closes the TUN.
    pub fn detach_tun(&self) {
        if let Some(old) = self.tun.write().unwrap().take() {
            old.stop.store(true, Ordering::Relaxed);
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
    /// turn up in [`Runtime::pings`].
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

    fn write_tun(&self, pkt: &[u8]) {
        if let Some(tun) = self.tun.read().unwrap().as_ref() {
            tun.write(pkt);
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
            pending.insert(id, Pending { query: query.clone(), client, since: Instant::now() });
        }
        forwarder(id, &query);
    }

    /// Delivers the host's answer to a query given to the forwarder. `None`
    /// means it failed; the upstream servers are tried instead.
    pub fn dns_answer(self: &Arc<Self>, id: u64, reply: Option<&[u8]>) {
        let Some(p) = self.pending.lock().unwrap().remove(&id) else { return };
        match reply {
            Some(r) if r.len() >= 2 && p.query.len() >= 2 => {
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
        let servers = self.upstream_dns.read().unwrap().clone();
        let rt = Arc::downgrade(self);
        let _ = thread::Builder::new().name("meshmux-dns".into()).spawn(move || {
            let mut problem = "no upstream servers".to_string();
            for server in servers {
                match ask_upstream(&query, server) {
                    Ok(reply) => {
                        if let Some(rt) = rt.upgrade() {
                            rt.reply_dns(client, &reply);
                        }
                        return;
                    }
                    Err(e) => problem = format!("{server}: {e}"),
                }
            }
            if let Some(rt) = rt.upgrade() {
                rt.stats.failed.fetch_add(1, Ordering::Relaxed);
                *rt.stats.last_error.lock().unwrap() = Some(problem);
            }
        });
    }
}

fn ask_upstream(query: &[u8], server: SocketAddr) -> io::Result<Vec<u8>> {
    let bind: SocketAddr = if server.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }.parse().unwrap();
    let sock = UdpSocket::bind(bind)?;
    sock.set_read_timeout(Some(DNS_TIMEOUT))?;
    sock.connect(server)?;
    sock.send(query)?;
    let mut buf = vec![0u8; 4096];
    loop {
        let n = sock.recv(&mut buf)?;
        // Ignore stray datagrams that don't carry our query id.
        if n >= 2 && query.len() >= 2 && buf[..2] == query[..2] {
            buf.truncate(n);
            return Ok(buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::addr::AddressPlan;
    use crate::dns::{build_query, parse_answers, TYPE_A};
    use crate::packet::{build_udp6, IPV6_HEADER};
    use crate::profile::{Kind, Mode, NetworkState, Peer, ProfileConfig};
    use std::sync::Mutex;

    struct Recorder(Mutex<Vec<Vec<u8>>>);
    impl Backend for Recorder {
        fn send(&self, packet: &[u8]) {
            self.0.lock().unwrap().push(packet.to_vec());
        }
    }

    fn socketpair() -> (RawFd, RawFd) {
        let mut fds = [0; 2];
        // SAFETY: fds has room for two descriptors.
        assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, fds.as_mut_ptr()) }, 0);
        (fds[0], fds[1])
    }

    fn recv(fd: RawFd) -> Vec<u8> {
        let mut buf = vec![0u8; 2048];
        let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // SAFETY: valid pollfd and buffer.
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 2000) }, 1, "timed out");
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        buf.truncate(n as usize);
        buf
    }

    #[test]
    fn the_host_can_answer_forwarded_queries() {
        let plan = AddressPlan::new("fd00:1:2::".parse().unwrap()).unwrap();
        let rt = Runtime::new(Engine::new(plan, 1280));
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        rt.set_dns_forwarder(Some(Arc::new(move |id, q: &[u8]| log.lock().unwrap().push((id, q.to_vec())))));
        let (ours, theirs) = socketpair();
        rt.attach_tun(ours).unwrap();
        let query = build_query(0x1234, "example.com", TYPE_A);
        let client = "[fd00:1:2::1]:999".parse().unwrap();

        rt.forward_dns(query.clone(), client);
        let (id, q) = asked.lock().unwrap().pop().unwrap();
        assert_eq!(q, query);
        let mut reply = query.clone();
        reply[..2].copy_from_slice(&[0, 0]); // the host's resolver used its own id
        rt.dns_answer(id, Some(&reply));
        assert_eq!(&recv(theirs)[IPV6_HEADER + 8..][..2], &[0x12, 0x34]);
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
        assert_eq!(&recv(theirs)[IPV6_HEADER + 8..], &query[..]);
        rt.detach_tun();
        unsafe { libc::close(theirs) };
    }

    /// A socketpair stands in for the TUN device.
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
                peers: vec![Peer { name: "laptop.netbird.cloud".into(), v4: Some("100.108.0.2".parse().unwrap()), v6: None, online: None, relayed: None }],
                ..Default::default()
            },
        );
        let rt = Runtime::new(engine);
        let backend = Arc::new(Recorder(Mutex::default()));
        rt.set_backend("nb", backend.clone());
        let (ours, theirs) = socketpair();
        rt.attach_tun(ours).unwrap();

        // A DNS query from the device gets a local answer.
        let q = build_udp6("fd00:1:2::1".parse().unwrap(), 999, plan.dns_server(), 53, &build_query(5, "laptop.netbird.cloud", TYPE_A));
        // SAFETY: valid buffer.
        unsafe { libc::write(theirs, q.as_ptr().cast(), q.len()) };
        let reply = recv(theirs);
        assert_eq!(parse_answers(&reply[IPV6_HEADER + 8..]).unwrap().1, vec!["100.108.0.2".parse::<std::net::IpAddr>().unwrap()]);

        // A packet from the network reaches the device unchanged (On mode).
        let pkt = crate::siit::tests::ping_v4("100.108.0.2".parse().unwrap(), "100.108.0.1".parse().unwrap(), 0);
        rt.deliver_from_network("nb", &pkt);
        assert_eq!(recv(theirs), pkt);

        // And the device's packet reaches the backend.
        let out = crate::siit::tests::ping_v4("100.108.0.1".parse().unwrap(), "100.108.0.2".parse().unwrap(), 8);
        unsafe { libc::write(theirs, out.as_ptr().cast(), out.len()) };
        for _ in 0..100 {
            if !backend.0.lock().unwrap().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(backend.0.lock().unwrap().as_slice(), &[out]);
        rt.detach_tun();
        unsafe { libc::close(theirs) };
    }
}
