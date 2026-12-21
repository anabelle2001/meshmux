//! Controlling a running `meshmux run` from other processes: one JSON request
//! and one JSON reply per connection on a Unix socket.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use meshmux::{Kind, Mode, PeerOverride};
use meshmux_host::ExitChoice;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Store;
use crate::status::DaemonStatus;

/// Far more than any request needs.
const MAX_REQUEST: u64 = 64 * 1024;
const MAX_CONNECTIONS: usize = 32;

/// Where the NixOS module (and any other system service) puts the socket.
const SYSTEM_SOCKET: &str = "/run/meshmux/control.sock";

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// The main switch. Modes are kept while it is off.
    Enable {
        on: bool,
    },
    Mode {
        profile: String,
        mode: Mode,
    },
    Add {
        name: String,
        kind: Kind,
        label: String,
        backend: Value,
    },
    Remove {
        profile: String,
    },
    /// Measures round trips to all devices; they show up in the status.
    Ping,
    /// Gets a fresh login page; it shows up in the status.
    Login {
        profile: String,
    },
    Logout {
        profile: String,
    },
    /// `node` is an exit node's name or id; `None` for a direct connection.
    ExitNode {
        profile: Option<String>,
        node: Option<String>,
    },
    /// `choice: None` goes back to the default.
    Device {
        profile: String,
        device: String,
        choice: Option<PeerOverride>,
    },
}

/// Carries out everything that only changes the configuration. `status` is the
/// running tunnel's, if there is one. Returns a message for the user.
/// If it can't be saved, nothing changes.
pub fn apply(store: &mut Store, status: Option<&DaemonStatus>, req: &Request) -> Result<String, String> {
    let before = store.config.clone();
    let result = change(store, status, req);
    if result.is_err() {
        store.config = before;
    }
    result
}

fn change(store: &mut Store, status: Option<&DaemonStatus>, req: &Request) -> Result<String, String> {
    let message = match req {
        Request::Status | Request::Ping | Request::Login { .. } | Request::Logout { .. } => return Err("meshmux isn't running".into()),
        Request::Enable { on } => {
            store.config.enabled = *on;
            if *on { "meshmux is on" } else { "meshmux is off" }.to_string()
        }
        Request::Mode { profile, mode } => {
            let i = store.find(profile)?;
            let p = &mut store.config.profiles[i];
            p.mode = *mode;
            format!("{} is now {mode:?}", p.name)
        }
        Request::Add { name, kind, label, backend } => {
            let p = store.add(name.clone(), *kind, label.clone(), backend.clone())?;
            format!("added {} ({:?}, label {}); it is Off until you set a mode", p.name, p.kind, p.label)
        }
        Request::Remove { profile } => {
            let i = store.find(profile)?;
            let p = store.config.profiles.remove(i);
            if store.config.exit_node.as_ref().is_some_and(|e| e.profile == p.id) {
                store.config.exit_node = None;
            }
            format!("removed {}", p.name)
        }
        Request::ExitNode { node: None, .. } => {
            store.config.exit_node = None;
            "no exit node: internet traffic goes out directly".into()
        }
        Request::ExitNode { profile, node: Some(node) } => {
            let status = status.ok_or("meshmux isn't running, so the exit nodes aren't known")?;
            let (choice, label) = find_exit_node(store, status, profile.as_deref(), node)?;
            store.config.exit_node = Some(choice);
            format!("the exit node is now {label}")
        }
        Request::Device { profile, device, choice } => {
            let i = store.find(profile)?;
            // Accept the short name if the tunnel is up to look it up.
            let p = &mut store.config.profiles[i];
            let id = status
                .and_then(|s| s.by_id(&p.id)?.device(device))
                .map(|d| d.id.clone())
                .ok_or_else(|| format!("no device {device:?} in {}", p.name))?;
            match choice {
                Some(c) => p.overrides.insert(id.clone(), *c),
                None => p.overrides.remove(&id),
            };
            match choice {
                Some(PeerOverride::Qualified) => format!("{id} now uses its Qualified name and address"),
                Some(PeerOverride::Ignore) => format!("address collisions of {id} are ignored"),
                None => format!("{id} is back to normal"),
            }
        }
    };
    store.save()?;
    Ok(message)
}

fn find_exit_node(store: &Store, status: &DaemonStatus, profile: Option<&str>, node: &str) -> Result<(ExitChoice, String), String> {
    let only = profile.map(|p| store.find(p).map(|i| &store.config.profiles[i].id)).transpose()?;
    let mut found = Vec::new();
    for p in store.config.profiles.iter().filter(|p| only.map_or(true, |id| *id == p.id)) {
        let offered = status.by_id(&p.id).map_or(&[][..], |s| &s.status.exit_nodes);
        for x in offered.iter().filter(|x| x.id == node || x.name == node) {
            let choice = ExitChoice { profile: p.id.clone(), node: x.id.clone() };
            found.push((choice, format!("{} ({})", x.name, p.name)));
        }
    }
    match found.len() {
        0 => Err(format!("no exit node {node:?}; see `meshmux exit-node`")),
        1 => Ok(found.remove(0)),
        _ => Err(format!("several networks have an exit node {node:?}; add --profile")),
    }
}

/// `$MESHMUX_SOCKET`, else the one next to the configuration, else the system
/// service's if it exists.
pub fn socket_path(dir: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("MESHMUX_SOCKET") {
        return p.into();
    }
    let own = dir.join("control.sock");
    let system = PathBuf::from(SYSTEM_SOCKET);
    if !own.exists() && system.exists() {
        return system;
    }
    own
}

/// Sends a request to the running tunnel. `Ok(None)` if none is running.
pub fn call(path: &Path, req: &Request) -> Result<Option<Value>, String> {
    let mut s = match UnixStream::connect(path) {
        Ok(s) => s,
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let fail = |e: io::Error| format!("talking to meshmux: {e}");
    s.set_read_timeout(Some(Duration::from_secs(60))).map_err(fail)?;
    writeln!(s, "{}", serde_json::to_string(req).expect("request serializes")).map_err(fail)?;
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).map_err(fail)?;
    let reply: Value = serde_json::from_str(&line).map_err(|e| format!("bad reply from meshmux: {e}"))?;
    match reply["error"].as_str() {
        Some(e) => Err(e.to_string()),
        None => Ok(Some(reply["ok"].clone())),
    }
}

/// The running tunnel's status. `Ok(None)` if none is running.
pub fn status(path: &Path) -> Result<Option<DaemonStatus>, String> {
    let reply = call(path, &Request::Status)?;
    reply.map(serde_json::from_value).transpose().map_err(|e| format!("bad status from meshmux: {e}"))
}

/// A request and where to send the reply.
pub type Pending = (Request, Sender<Result<Value, String>>);

/// Requests waiting for the main loop.
pub struct Server {
    path: PathBuf,
    incoming: Receiver<Pending>,
}

impl Server {
    pub fn bind(path: PathBuf) -> Result<Self, String> {
        let fail = |e: io::Error| format!("{}: {e}", path.display());
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("meshmux is already running ({})", path.display()));
        }
        let _ = std::fs::remove_file(&path); // left over from a crash
                                             // `run` set a umask that keeps others out until the next line.
        let listener = UnixListener::bind(&path).map_err(fail)?;
        // Whoever can write here controls the machine's network: owner and group only.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).map_err(fail)?;
        let (tx, incoming) = channel();
        thread::Builder::new()
            .name("meshmux-control".into())
            .spawn(move || {
                let connections = Arc::new(());
                for conn in listener.incoming().flatten() {
                    if Arc::strong_count(&connections) > MAX_CONNECTIONS {
                        continue; // hangs up
                    }
                    let (tx, connection) = (tx.clone(), connections.clone());
                    thread::spawn(move || {
                        serve(conn, tx);
                        drop(connection);
                    });
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { path, incoming })
    }

    pub fn next(&mut self) -> Option<Pending> {
        self.incoming.try_recv().ok()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(conn: UnixStream, tx: Sender<Pending>) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = conn.set_write_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new((&conn).take(MAX_REQUEST)).read_line(&mut line).is_err() {
        return;
    }
    let result = match serde_json::from_str(&line) {
        Ok(req) => {
            let (reply_tx, reply_rx) = channel();
            let _ = tx.send((req, reply_tx));
            reply_rx.recv().unwrap_or_else(|_| Err("meshmux is shutting down".into()))
        }
        Err(e) => Err(format!("bad request: {e}")),
    };
    let reply = match result {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e }),
    };
    let _ = writeln!(&conn, "{reply}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("meshmux-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = Store::open(&dir).unwrap();
        for label in ["work", "home"] {
            apply(&mut s, None, &Request::Add { name: label.into(), kind: Kind::NetBird, label: label.into(), backend: json!({}) })
                .unwrap();
        }
        s
    }

    /// Each network has one device and two exit nodes.
    fn status(store: &Store) -> DaemonStatus {
        let profiles = store.config.profiles.iter().zip(["nas", "pc"]).map(|(p, d)| {
            json!({
                "name": p.name, "label": p.label, "kind": p.kind, "mode": p.mode,
                "id": p.id, "state": "connected", "peers": 1,
                "devices": [{
                    "id": format!("{d}.netbird.cloud"), "name": d, "dns": d, "qualified_name": d,
                    "qualified": false, "collisions": [],
                }],
                "exit_nodes": [{"id": "gw-id", "name": "gw"}, {"id": d, "name": d}],
            })
        });
        serde_json::from_value(json!({ "enabled": true, "profiles": profiles.collect::<Vec<_>>(), "conflicts": [] })).unwrap()
    }

    #[test]
    fn exit_node_names_must_be_unambiguous() {
        let mut s = store("exit");
        let st = status(&s);
        let req = |profile: Option<&str>, node: &str| Request::ExitNode { profile: profile.map(Into::into), node: Some(node.into()) };
        assert!(apply(&mut s, None, &req(None, "pc")).is_err(), "needs a running tunnel");
        assert!(apply(&mut s, Some(&st), &req(None, "gw")).unwrap_err().contains("--profile"));
        assert!(apply(&mut s, Some(&st), &req(None, "nope")).is_err());
        apply(&mut s, Some(&st), &req(Some("home"), "gw")).unwrap();
        let chosen = s.config.exit_node.clone().unwrap();
        assert_eq!((chosen.profile, chosen.node.as_str()), (s.config.profiles[1].id.clone(), "gw-id"));
        // Removing its profile drops the choice; it survives a reload until then.
        assert!(Store::open(&s.dir).unwrap().config.exit_node.is_some());
        apply(&mut s, None, &Request::Remove { profile: "home".into() }).unwrap();
        assert!(s.config.exit_node.is_none());
    }

    #[test]
    fn a_change_that_cannot_be_saved_does_not_happen() {
        let mut s = store("unsaved");
        std::fs::remove_dir_all(&s.dir).unwrap();
        std::fs::write(&s.dir, "in the way").unwrap();
        assert!(apply(&mut s, None, &Request::Remove { profile: "work".into() }).is_err());
        assert!(apply(&mut s, None, &Request::Enable { on: false }).is_err());
        assert!(s.config.enabled && s.config.profiles.len() == 2);
        std::fs::remove_file(&s.dir).unwrap();
    }

    #[test]
    fn state_without_a_profile_is_deleted() {
        let s = store("orphans");
        let dir = s.dir.join("profiles");
        let keep = [s.config.profiles[0].id.as_str(), ".go-scratch", "something-else"];
        for name in keep.iter().chain(&["0123456789abcdef"]) {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        s.remove_orphans(&dir);
        assert!(keep.iter().all(|name| dir.join(name).exists()));
        assert!(!dir.join("0123456789abcdef").exists());
    }

    #[test]
    fn ambiguous_profiles_are_refused() {
        let mut s = store("ambiguous");
        s.add("Work".into(), Kind::Tailscale, "work".into(), json!({})).unwrap();
        let remove = |p: &str| Request::Remove { profile: p.into() };
        assert!(apply(&mut s, None, &remove("work")).unwrap_err().contains("work.netbird6, work.tailscale6"));
        apply(&mut s, None, &remove("work.tailscale6")).unwrap();
        assert_eq!(s.find("WORK"), Ok(0));
    }

    #[test]
    fn device_choices_are_stored_by_full_name() {
        let mut s = store("device");
        let st = status(&s);
        let req = |choice| Request::Device { profile: "work".into(), device: "nas".into(), choice };
        apply(&mut s, Some(&st), &req(Some(PeerOverride::Qualified))).unwrap();
        assert_eq!(s.config.profiles[0].overrides["nas.netbird.cloud"], PeerOverride::Qualified);
        apply(&mut s, Some(&st), &req(None)).unwrap();
        assert!(s.config.profiles[0].overrides.is_empty());
    }

    #[test]
    fn requests_round_trip_over_the_socket() {
        let path = std::env::temp_dir().join(format!("meshmux-sock-{}", std::process::id()));
        assert!(call(&path, &Request::Status).unwrap().is_none(), "nobody there");
        let mut server = Server::bind(path.clone()).unwrap();
        let client = {
            let path = path.clone();
            thread::spawn(move || call(&path, &Request::Enable { on: false }))
        };
        let (req, reply) = loop {
            if let Some(r) = server.next() {
                break r;
            }
            thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(req, Request::Enable { on: false }));
        reply.send(Err("no".into())).unwrap();
        assert_eq!(client.join().unwrap(), Err("no".into()));
        drop(server);
        assert!(!path.exists());
    }
}
