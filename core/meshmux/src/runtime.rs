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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread;
use std::time::Duration;

use crate::engine::{Action, Engine};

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

pub struct Runtime {
    engine: RwLock<Engine>,
    backends: RwLock<HashMap<String, Arc<dyn Backend>>>,
    tun: RwLock<Option<Arc<Tun>>>,
    upstream_dns: RwLock<Vec<SocketAddr>>,
}

impl Runtime {
    pub fn new(engine: Engine) -> Arc<Self> {
        Arc::new(Self {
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
                let action = rt.engine().handle_tun_packet(&buf[..n as usize]);
                if let Some(action) = action {
                    rt.dispatch(action);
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
        let action = self.engine().handle_network_packet(profile, packet);
        if let Some(action) = action {
            self.dispatch(action);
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
        let servers = self.upstream_dns.read().unwrap().clone();
        let rt = Arc::downgrade(self);
        let _ = thread::Builder::new().name("meshmux-dns".into()).spawn(move || {
            for server in servers {
                let Ok(reply) = ask_upstream(&query, server) else { continue };
                if let Some(rt) = rt.upgrade() {
                    let pkt = rt.engine().dns_reply(client, &reply);
                    rt.write_tun(&pkt);
                }
                return;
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
                slot: 1, overrides: Default::default(),
            }])
            .unwrap();
        engine.update_network(
            "nb",
            NetworkState {
                self_v4: Some("100.108.0.1".parse().unwrap()),
                domain: Some("netbird.cloud".into()),
                peers: vec![Peer { name: "laptop.netbird.cloud".into(), v4: Some("100.108.0.2".parse().unwrap()), v6: None, online: None }],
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
