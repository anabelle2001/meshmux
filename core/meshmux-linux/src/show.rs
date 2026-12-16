//! Human-readable output for the CLI, from the status JSON.

use serde_json::Value;

pub fn list(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

pub fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn online(d: &Value) -> &'static str {
    match d["online"].as_bool() {
        Some(true) => "online",
        Some(false) => "offline",
        None => "unknown",
    }
}

/// Round trip to a device, or nothing if it didn't answer lately.
pub fn latency(d: &Value) -> String {
    match d["latency_ms"].as_f64() {
        Some(ms) if ms < 1.0 => "< 1 ms".into(),
        Some(ms) => format!("{ms:.0} ms"),
        None => String::new(),
    }
}

/// Whether a device has an address collision the user hasn't dealt with.
pub fn collides(d: &Value) -> bool {
    d["override"].is_null() && list(&d["collisions"]).next().is_some()
}

pub fn find_profile<'a>(status: &'a Value, name: &str) -> Result<&'a Value, String> {
    list(&status["profiles"])
        .find(|p| p["label"] == *name || p["id"] == *name || text(&p["name"]).eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("no profile {name:?}"))
}

fn profile_name<'a>(status: &'a Value, id: &'a Value) -> &'a str {
    list(&status["profiles"]).find(|p| p["id"] == *id).map_or(text(id), |p| text(&p["name"]))
}

/// The login code, for comparing with the page.
pub fn code(p: &Value) -> String {
    p["login_code"].as_str().map(|c| format!("(code {c})")).unwrap_or_default()
}

/// The exit node in a few words, for one-line displays.
pub fn exit_summary(status: &Value) -> String {
    let x = &status["exit_node"];
    if x.is_null() {
        return "none".into();
    }
    let name = x["name"].as_str().unwrap_or(text(&x["node"]));
    let state = match (x["active"] == true, x["offered"] == true) {
        (true, true) => "",
        (true, false) => " - not available, internet traffic is blocked",
        (false, offered) if x["blocked"] == true => {
            let connected = list(&status["profiles"]).any(|p| p["id"] == x["profile"] && p["state"] == "connected");
            if connected && !offered {
                " - not available, internet traffic is blocked"
            } else {
                " - not connected, internet traffic is blocked until it is"
            }
        }
        (false, _) => " - off or not logged in, internet traffic goes out directly",
    };
    if let Some(problem) = x["problem"].as_str() {
        return format!("{name} - NOT WORKING, internet traffic may go out directly ({problem})");
    }
    format!("{name} ({}){state}", profile_name(status, &x["profile"]))
}

pub fn profiles(status: &Value) {
    println!("{:<14} {:<10} {:<10} {:<10} {:<12} ADDRESS", "PROFILE", "LABEL", "NETWORK", "MODE", "STATE");
    for p in list(&status["profiles"]) {
        println!(
            "{:<14} {:<10} {:<10} {:<10} {:<12} {}",
            text(&p["name"]),
            text(&p["label"]),
            text(&p["kind"]),
            text(&p["mode"]),
            text(&p["state"]).replace('_', " "),
            text(&p["address"]),
        );
    }
}

pub fn status(status: &Value) {
    println!("meshmux is {}", if status["enabled"] == true { "on" } else { "off" });
    println!("exit node: {}\n", exit_summary(status));
    profiles(status);
    let mut notes = Vec::new();
    for p in list(&status["profiles"]) {
        let name = text(&p["name"]);
        if let Some(url) = p["login_url"].as_str() {
            notes.push(format!("{name}: log in at {url} {}", code(p)));
        }
        if let Some(e) = p["error"].as_str() {
            notes.push(format!("{name}: {e}"));
        }
        let n = list(&p["devices"]).filter(|d| collides(d)).count();
        if n > 0 {
            notes.push(format!("{name}: {n} address collision(s), see `meshmux devices {}`", text(&p["label"])));
        }
    }
    if !notes.is_empty() {
        println!("\n{}", notes.join("\n"));
    }
}

pub fn devices(status: &Value, profile: Option<&str>) -> Result<(), String> {
    let chosen: Vec<&Value> = match profile {
        Some(p) => vec![find_profile(status, p)?],
        None => list(&status["profiles"]).filter(|p| p["mode"] != "off").collect(),
    };
    for (i, p) in chosen.into_iter().enumerate() {
        if i > 0 {
            println!();
        }
        println!("{} ({})", text(&p["name"]), text(&p["state"]).replace('_', " "));
        for d in list(&p["devices"]) {
            let addr = d["v4"].as_str().or(d["v6"].as_str()).unwrap_or("");
            let warn = if collides(d) { "  ! address collision" } else { "" };
            println!("  {:<8} {:>7}  {:<44} {addr}{warn}", online(d), latency(d), text(&d["dns"]));
        }
    }
    Ok(())
}

pub fn device(status: &Value, profile: &str, name: &str) -> Result<(), String> {
    let p = find_profile(status, profile)?;
    let d = list(&p["devices"])
        .find(|d| d["name"] == *name || d["id"] == *name)
        .ok_or_else(|| format!("no device {name:?} in {}", text(&p["name"])))?;
    println!("{} ({}, {})", text(&d["name"]), text(&p["name"]), online(d));
    if let Some(relayed) = d["relayed"].as_bool() {
        println!("  {}", if relayed { "connected through a relay" } else { "connected directly" });
    }
    println!("  DNS   {}", text(&d["dns"]));
    println!("  IPv4  {}", d["v4"].as_str().unwrap_or("-"));
    println!("  IPv6  {}", d["v6"].as_str().unwrap_or("-"));
    if d["qualified"] != true {
        println!("  Always also {} ({})", text(&d["qualified_name"]), text(&d["qualified_v6"]));
    } else {
        println!("  Inside its own network it is {}", d["network_v4"].as_str().or(d["network_v6"].as_str()).unwrap_or("-"));
    }
    for c in list(&d["collisions"]) {
        let addrs: Vec<&str> = list(&c["addrs"]).map(text).collect();
        let other = format!("{} ({})", text(&c["peer"]), profile_name(status, &c["profile"]));
        let reaches = if c["other_wins"] == true { &other } else { "this device" };
        println!("\nAddress collision: {} also belongs to {other} and reaches {reaches}.", addrs.join(", "));
    }
    if collides(d) {
        println!("{} always works. --use-qualified leaves the shared address to the other device; --ignore stops this warning.", text(&d["qualified_name"]));
    } else if d["override"] == "ignore" {
        println!("You chose to ignore collisions of this device (--reset to undo).");
    } else if d["override"] == "qualified" {
        println!("\nYou chose to reach this device by its Qualified name (--reset to undo).");
    }
    Ok(())
}

pub fn exit_nodes(status: &Value) {
    println!("in use: {}", exit_summary(status));
    let current = &status["exit_node"];
    let mut any = false;
    for p in list(&status["profiles"]) {
        for x in list(&p["exit_nodes"]) {
            any = true;
            let used = current["profile"] == p["id"] && current["node"] == x["id"];
            // Online if any of the devices behind it is.
            let state = list(&x["peers"])
                .filter_map(|name| list(&p["devices"]).find(|d| d["id"] == *name))
                .map(|d| online(d))
                .max_by_key(|s| ["offline", "unknown", "online"].iter().position(|x| x == s))
                .unwrap_or("unknown");
            println!("{} {:<24} {:<14} {state}", if used { "*" } else { " " }, text(&x["name"]), text(&p["name"]));
        }
    }
    if !any {
        println!("None of your connected networks offers an exit node.");
    }
}
