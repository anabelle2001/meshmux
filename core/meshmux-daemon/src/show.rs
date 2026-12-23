//! Human-readable output for the CLI and the TUI.

use meshmux::{Mode, PeerOverride};
use meshmux_host::{Device, ExitMode, ProfileStatus, State};

use crate::status::DaemonStatus;

fn online(online: Option<bool>) -> &'static str {
    match online {
        Some(true) => "online",
        Some(false) => "offline",
        None => "unknown",
    }
}

/// An optional address, or whatever stands in for it.
pub fn or(value: Option<impl ToString>, none: &str) -> String {
    value.map_or_else(|| none.to_owned(), |v| v.to_string())
}

/// Round trip to a device, or nothing if it didn't answer lately.
pub fn latency(d: &Device) -> String {
    match d.latency_ms {
        Some(ms) if ms < 1.0 => "< 1 ms".into(),
        Some(ms) => format!("{ms:.0} ms"),
        None => String::new(),
    }
}

/// Whether a device has an address collision the user hasn't dealt with.
pub fn collides(d: &Device) -> bool {
    d.decision.is_none() && !d.collisions.is_empty()
}

/// The login code, for comparing with the page.
pub fn code(p: &ProfileStatus) -> String {
    p.login_code.as_ref().map(|c| format!("(code {c})")).unwrap_or_default()
}

/// The exit node in a few words, for one-line displays.
pub fn exit_summary(status: &DaemonStatus) -> String {
    if status.exit_policy.mode == ExitMode::Disabled {
        return "disabled".into();
    }
    let mode_tag = match status.exit_policy.mode {
        ExitMode::Disabled => "disabled",
        ExitMode::On => "on",
        ExitMode::AlwaysOn => "always on",
    };
    let Some(x) = &status.exit_node else {
        return match status.exit_policy.mode {
            ExitMode::On => "on (no enabled node online; direct internet)".into(),
            ExitMode::AlwaysOn => "always on (no node active; internet blocked)".into(),
            ExitMode::Disabled => "disabled".into(),
        };
    };
    let exit = &x.status;
    let name = exit.name.as_deref().filter(|s| !s.is_empty()).unwrap_or(&exit.choice.node);
    if let Some(problem) = &x.problem {
        return format!("{mode_tag}: {name} - NOT WORKING, internet traffic may go out directly ({problem})");
    }
    if name.is_empty() {
        return if exit.blocked {
            format!("{mode_tag}: no exit node available - internet traffic is blocked")
        } else {
            format!("{mode_tag}: direct internet")
        };
    }
    let connected = status.by_id(&exit.choice.profile).is_some_and(|p| p.connected());
    let state = if !exit.active && !exit.blocked {
        " - direct internet"
    } else if connected && !exit.offered {
        " - not available, internet traffic is blocked"
    } else if exit.blocked {
        " - not connected, internet traffic is blocked until it is"
    } else {
        ""
    };
    format!("{mode_tag}: {name} ({}){state}", status.name_of(&exit.choice.profile))
}

pub fn profiles(status: &DaemonStatus) {
    println!("{:<14} {:<10} {:<10} {:<10} {:<14} ADDRESS", "PROFILE", "LABEL", "NETWORK", "MODE", "STATE");
    for p in &status.profiles {
        println!("{:<14} {:<10} {:<10} {:<10} {:<14} {}", p.name, p.label, p.kind, p.mode, p.status.state, or(p.status.address, ""),);
    }
}

pub fn status(status: &DaemonStatus) {
    println!("meshmux is {}", if status.enabled { "on" } else { "off" });
    println!("exit node: {}\n", exit_summary(status));
    profiles(status);
    let mut notes = status.problems.clone();
    for p in &status.profiles {
        let name = &p.name;
        if let Some(url) = &p.status.login_url {
            notes.push(format!("{name}: log in at {url} {}", code(&p.status)));
        }
        if p.status.state == State::NeedsApproval {
            notes.push(format!("{name}: an admin of the network has to approve this device"));
        }
        if let Some(e) = &p.status.error {
            notes.push(format!("{name}: {e}"));
        }
        let n = p.status.devices.iter().filter(|d| collides(d)).count();
        if n > 0 {
            notes.push(format!("{name}: {n} address collision(s), see `meshmux devices {}`", p.label));
        }
    }
    if !notes.is_empty() {
        println!("\n{}", notes.join("\n"));
    }
}

pub fn devices(status: &DaemonStatus, profile: Option<&str>) -> Result<(), String> {
    let chosen = match profile {
        Some(p) => vec![status.find(p)?],
        None => status.profiles.iter().filter(|p| p.mode != Mode::Off).collect(),
    };
    for (i, p) in chosen.into_iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("{} ({})", p.name, p.status.state);
        for d in &p.status.devices {
            let addr = or(d.v4, &or(d.v6, ""));
            let warn = if collides(d) { "  ! address collision" } else { "" };
            println!("  {:<8} {:>7}  {:<44} {addr}{warn}", online(d.online), latency(d), d.dns);
        }
    }
    Ok(())
}

pub fn device(status: &DaemonStatus, profile: &str, name: &str) -> Result<(), String> {
    let p = status.find(profile)?;
    let d = p.device(name).ok_or_else(|| format!("no device {name:?} in {}", p.name))?;
    println!("{} ({}, {})", d.name, p.name, online(d.online));
    if let Some(conn) = &d.connection {
        if let Some(nat) = &conn.nat_traversal {
            println!("  Path   {nat}");
        }
        if let Some(crypto) = &conn.crypto {
            println!("  Crypto {crypto}");
        }
        if let Some(ep) = &conn.remote_endpoint {
            println!("  Remote {ep}");
        }
        if let Some(local) = &conn.local_endpoint {
            println!("  Local  {local}");
        }
        if let Some(relay) = &conn.relay {
            println!("  Relay  {relay}");
        }
    } else if let Some(relayed) = d.relayed {
        println!("  {}", if relayed { "connected through a relay" } else { "connected directly" });
    }
    println!("  DNS   {}", d.dns);
    println!("  IPv4  {}", or(d.v4, "-"));
    println!("  IPv6  {}", or(d.v6, "-"));
    if d.qualified {
        println!("  Inside its own network it is {}", or(d.network_v4, &or(d.network_v6, "-")));
    } else {
        println!("  Always also {} ({})", d.qualified_name, or(d.qualified_v6, "-"));
    }
    for c in &d.collisions {
        let addrs: Vec<String> = c.addrs.iter().map(|a| a.to_string()).collect();
        let other = format!("{} ({})", c.peer, status.name_of(&c.profile));
        let reaches = if c.other_wins { &other } else { "this device" };
        println!("\nAddress collision: {} also belongs to {other} and reaches {reaches}.", addrs.join(", "));
    }
    match d.decision {
        None if collides(d) => println!(
            "{} always works. --use-qualified leaves the shared address to the other device; --ignore stops this warning.",
            d.qualified_name
        ),
        None => {}
        Some(PeerOverride::Ignore) => println!("You chose to ignore collisions of this device (--reset to undo)."),
        Some(PeerOverride::Qualified) => println!("\nYou chose to reach this device by its Qualified name (--reset to undo)."),
    }
    Ok(())
}

pub fn exit_nodes(status: &DaemonStatus) {
    println!("in use: {}", exit_summary(status));
    let current = status.exit_node.as_ref().map(|x| &x.status.choice);
    let mut any = false;
    for p in &status.profiles {
        for x in &p.status.exit_nodes {
            any = true;
            let used = current.is_some_and(|c| c.profile == p.status.id && c.node == x.id);
            // Online if any of the devices behind it is.
            let behind = || x.peers.iter().filter_map(|name| p.device(name)).map(|d| d.online);
            let state = if behind().any(|o| o == Some(true)) { Some(true) } else { behind().reduce(|a, b| a.and(b)).flatten() };
            println!("{} {:<24} {:<14} {}", if used { "*" } else { " " }, x.name, p.name, online(state));
        }
    }
    if !any {
        println!("None of your connected networks offers an exit node.");
    }
}
