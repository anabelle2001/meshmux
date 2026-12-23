//! Terminal UI for meshmux: profiles with Off/Partial/On switching, interactive
//! profile creation, inspectable device details (including NAT traversal &
//! WireGuard crypto), login auto-activation, and an exit-node manager.

use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use meshmux::{valid_label, ConflictReason, Kind, Mode, PeerOverride};
use meshmux_daemon::control::Request;
use meshmux_daemon::status::{DaemonStatus, Profile as DaemonProfile};
use meshmux_daemon::{show, App};
use meshmux_host::{Device, ExitChoice, ExitMode, State};
use ratatui::layout::{Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};
use serde_json::{json, Value};

const PING_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Profiles,
    Devices,
}

#[derive(Default)]
struct AddForm {
    kind: usize, // 0 = NetBird, 1 = Tailscale
    name: String,
    label: String,
    label_edited: bool,
    hostname: String,
    server_url: String,
    key: String,
    field: usize, // 0..=5
    error: Option<String>,
}

impl AddForm {
    fn new() -> Self {
        Self { hostname: crate::hostname(), ..Default::default() }
    }

    fn kind_value(&self) -> Kind {
        if self.kind == 0 {
            Kind::NetBird
        } else {
            Kind::Tailscale
        }
    }

    fn current_text_mut(&mut self) -> Option<&mut String> {
        match self.field {
            1 => Some(&mut self.name),
            2 => Some(&mut self.label),
            3 => Some(&mut self.hostname),
            4 => Some(&mut self.server_url),
            5 => Some(&mut self.key),
            _ => None,
        }
    }

    fn sync_suggested_label(&mut self) {
        if !self.label_edited {
            self.label = suggest_label(&self.name);
        }
    }
}

fn suggest_label(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            out.push(c);
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 63 {
            break;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

enum Modal {
    AddProfile(AddForm),
    DeviceInfo { profile_id: String, device_id: String },
    ExitNodes { selected: usize },
}

struct UiState {
    profile_table: TableState,
    device_table: TableState,
    focus: Focus,
    modal: Option<Modal>,
    /// Profile id waiting for login page after pressing `l` (possibly switched from Off to Partial).
    pending_login: Option<String>,
    pending_login_requested: bool,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            profile_table: TableState::default().with_selected(Some(0)),
            device_table: TableState::default().with_selected(Some(0)),
            focus: Focus::Profiles,
            modal: None,
            pending_login: None,
            pending_login_requested: false,
        }
    }
}

pub fn run(mut app: App) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    let mut ui = UiState::default();
    let mut pinged = Instant::now() - PING_EVERY;
    loop {
        app.pump();
        if pinged.elapsed() >= PING_EVERY {
            pinged = Instant::now();
            app.ping();
        }
        if crate::stopping() {
            return Ok(());
        }
        if let Some(url) = app.login_page.take() {
            open_browser(app, &url);
        }
        let status = app.status();
        advance_pending_login(app, &mut ui, &status);
        clamp_selections(&mut ui, &status);

        terminal.draw(|f| draw(f, app, &status, &mut ui))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let Event::Key(key) = event::read()? else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return Ok(());
        }
        if handle_key(app, &mut ui, &status, key) {
            return Ok(());
        }
    }
}

fn clamp_selections(ui: &mut UiState, status: &DaemonStatus) {
    let pn = status.profiles.len();
    if pn == 0 {
        ui.profile_table.select(None);
        ui.device_table.select(None);
        ui.focus = Focus::Profiles;
    } else {
        let sel = ui.profile_table.selected().unwrap_or(0).min(pn - 1);
        ui.profile_table.select(Some(sel));
        let dn = status.profiles[sel].status.devices.len();
        if dn == 0 {
            ui.device_table.select(None);
            if ui.focus == Focus::Devices {
                ui.focus = Focus::Profiles;
            }
        } else {
            let dsel = ui.device_table.selected().unwrap_or(0).min(dn - 1);
            ui.device_table.select(Some(dsel));
        }
    }
}

fn advance_pending_login(app: &mut App, ui: &mut UiState, status: &DaemonStatus) {
    let Some(id) = ui.pending_login.clone() else { return };
    let Some(p) = status.by_id(&id) else {
        ui.pending_login = None;
        return;
    };
    match p.status.state {
        State::Connected => {
            ui.pending_login = None;
            ui.pending_login_requested = false;
        }
        State::NeedsLogin | State::Error if !ui.pending_login_requested => {
            ui.pending_login_requested = true;
            if let Some(url) = &p.status.login_url {
                open_browser(app, url);
                ui.pending_login = None;
                ui.pending_login_requested = false;
            } else {
                app.request(Request::Login { profile: id });
            }
        }
        _ => {}
    }
}

fn open_browser(app: &mut App, url: &str) {
    let ok = Command::new("xdg-open").arg(url).stdout(Stdio::null()).stderr(Stdio::null()).spawn().is_ok();
    app.note(if ok { format!("opened {url}") } else { format!("open this to log in: {url}") });
}

fn copy_text(app: &mut App, text: &str) {
    let tried = [("wl-copy", &[][..]), ("xclip", &["-selection", "clipboard"][..]), ("xsel", &["--clipboard", "--input"][..])];
    let mut copied = false;
    for (bin, args) in tried {
        if let Ok(mut child) = Command::new(bin).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            if child.wait().is_ok_and(|s| s.success()) {
                copied = true;
                break;
            }
        }
    }
    // Also emit OSC 52 so copying works over SSH terminals.
    let encoded = base64_encode(text.as_bytes());
    let _ = write!(io::stdout(), "\x1b]52;c;{encoded}\x07");
    let _ = io::stdout().flush();
    app.note(if copied { format!("copied to clipboard: {text}") } else { format!("sent to terminal clipboard: {text}") });
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Returns `true` to quit the TUI.
fn handle_key(app: &mut App, ui: &mut UiState, status: &DaemonStatus, key: KeyEvent) -> bool {
    if ui.modal.is_some() {
        handle_modal_key(app, ui, status, key);
        return false;
    }

    let pn = status.profiles.len();
    let sel = ui.profile_table.selected().unwrap_or(0).min(pn.saturating_sub(1));

    match key.code {
        KeyCode::Esc => {
            if ui.focus == Focus::Devices {
                ui.focus = Focus::Profiles;
                return false;
            }
            return true;
        }
        KeyCode::Char('Q') => return true,
        KeyCode::Tab | KeyCode::BackTab => {
            if pn > 0 && !status.profiles[sel].status.devices.is_empty() {
                ui.focus = match ui.focus {
                    Focus::Profiles => Focus::Devices,
                    Focus::Devices => Focus::Profiles,
                };
            }
        }
        KeyCode::Char('a') => {
            ui.modal = Some(Modal::AddProfile(AddForm::new()));
        }
        KeyCode::Char('u') => app.request(Request::Enable { on: !app.store.config.enabled }),
        KeyCode::Char('e') => {
            ui.modal = Some(Modal::ExitNodes { selected: 0 });
        }
        KeyCode::Up | KeyCode::Char('k') => match ui.focus {
            Focus::Profiles if pn > 0 => {
                ui.profile_table.select(Some(sel.saturating_sub(1)));
                ui.device_table.select(Some(0));
            }
            Focus::Devices => {
                let dsel = ui.device_table.selected().unwrap_or(0);
                ui.device_table.select(Some(dsel.saturating_sub(1)));
            }
            _ => {}
        },
        KeyCode::Down | KeyCode::Char('j') => match ui.focus {
            Focus::Profiles if pn > 0 => {
                ui.profile_table.select(Some((sel + 1).min(pn - 1)));
                ui.device_table.select(Some(0));
            }
            Focus::Devices if pn > 0 => {
                let dn = status.profiles[sel].status.devices.len();
                if dn > 0 {
                    let dsel = ui.device_table.selected().unwrap_or(0);
                    ui.device_table.select(Some((dsel + 1).min(dn - 1)));
                }
            }
            _ => {}
        },
        KeyCode::Enter => match ui.focus {
            Focus::Profiles if pn > 0 => {
                if !status.profiles[sel].status.devices.is_empty() {
                    ui.focus = Focus::Devices;
                    ui.device_table.select(Some(0));
                } else {
                    app.note("no devices yet — set profile to Partial (p) or On (o) and sign in (l)".into());
                }
            }
            Focus::Devices if pn > 0 => {
                if let Some(dev) = selected_device(ui, status) {
                    ui.modal = Some(Modal::DeviceInfo { profile_id: status.profiles[sel].status.id.clone(), device_id: dev.id.clone() });
                }
            }
            _ => {}
        },
        KeyCode::Char('i') if pn > 0 => {
            if let Some(dev) = selected_device(ui, status) {
                ui.modal = Some(Modal::DeviceInfo { profile_id: status.profiles[sel].status.id.clone(), device_id: dev.id.clone() });
            }
        }
        KeyCode::Char('c') if pn > 0 => {
            if let Some(dev) = selected_device(ui, status) {
                let copy = dev.v4.map(|a| a.to_string()).or_else(|| dev.v6.map(|a| a.to_string())).unwrap_or_else(|| dev.dns.clone());
                copy_text(app, &copy);
            } else if let Some(addr) = status.profiles[sel].status.address {
                copy_text(app, &addr.to_string());
            }
        }
        KeyCode::Char('x') if pn > 0 => app.set_mode(sel, Mode::Off),
        KeyCode::Char('p') | KeyCode::Char('q') if pn > 0 => app.set_mode(sel, Mode::Qualified),
        KeyCode::Char('o') if pn > 0 => app.set_mode(sel, Mode::On),
        KeyCode::Char('l') | KeyCode::Char('L') if pn > 0 => trigger_login(app, ui, &status.profiles[sel]),
        _ => {}
    }
    false
}

fn selected_device<'a>(ui: &UiState, status: &'a DaemonStatus) -> Option<&'a Device> {
    let sel = ui.profile_table.selected()?;
    let p = status.profiles.get(sel)?;
    let dsel = ui.device_table.selected().unwrap_or(0);
    p.status.devices.get(dsel)
}

/// Starts login on `p`. If `p` is Off (or meshmux is paused), automatically
/// switches `p` to Partial (Qualified) so pressing `l` always does something
/// useful instead of being a no-op.
fn trigger_login(app: &mut App, ui: &mut UiState, p: &DaemonProfile) {
    let id = p.status.id.clone();
    if p.status.state == State::Connected {
        app.note(format!("{} is already connected", p.name));
        return;
    }
    if !app.store.config.enabled {
        app.request(Request::Enable { on: true });
    }
    if p.mode == Mode::Off {
        app.note(format!("switching {} to Partial to sign in...", p.name));
        app.request(Request::Mode { profile: id.clone(), mode: Mode::Qualified });
        ui.pending_login = Some(id);
        ui.pending_login_requested = false;
        return;
    }
    if let Some(url) = &p.status.login_url {
        open_browser(app, url);
        return;
    }
    if matches!(p.status.state, State::NeedsLogin | State::Error) {
        app.request(Request::Login { profile: id });
    } else {
        app.note(format!("waiting for {} to request sign-in...", p.name));
        ui.pending_login = Some(id);
        ui.pending_login_requested = false;
    }
}

fn handle_modal_key(app: &mut App, ui: &mut UiState, status: &DaemonStatus, key: KeyEvent) {
    let Some(mut modal) = ui.modal.take() else { return };
    let mut keep = true;
    match &mut modal {
        Modal::AddProfile(form) => match key.code {
            KeyCode::Esc => keep = false,
            KeyCode::Tab | KeyCode::Down => form.field = (form.field + 1) % 6,
            KeyCode::BackTab | KeyCode::Up => form.field = (form.field + 5) % 6,
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if form.field == 0 => {
                form.kind = 1 - form.kind;
            }
            KeyCode::Backspace => {
                if let Some(s) = form.current_text_mut() {
                    s.pop();
                    if form.field == 1 {
                        form.sync_suggested_label();
                    } else if form.field == 2 {
                        form.label_edited = !form.label.is_empty();
                    }
                }
            }
            KeyCode::Enter => {
                if form.field < 5 && !key.modifiers.contains(KeyModifiers::CONTROL) {
                    form.field += 1;
                } else {
                    match submit_add_profile(app, form) {
                        Ok(new_index) => {
                            ui.profile_table.select(Some(new_index));
                            ui.device_table.select(Some(0));
                            keep = false;
                        }
                        Err(err) => form.error = Some(err),
                    }
                }
            }
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => match submit_add_profile(app, form) {
                Ok(new_index) => {
                    ui.profile_table.select(Some(new_index));
                    ui.device_table.select(Some(0));
                    keep = false;
                }
                Err(err) => form.error = Some(err),
            },
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(s) = form.current_text_mut() {
                    s.push(c);
                    if form.field == 1 {
                        form.sync_suggested_label();
                    } else if form.field == 2 {
                        form.label_edited = true;
                    }
                    form.error = None;
                }
            }
            _ => {}
        },
        Modal::DeviceInfo { profile_id, device_id } => match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('i') => keep = false,
            KeyCode::Char('c') => {
                if let Some(d) = status.by_id(profile_id).and_then(|p| p.device(device_id)) {
                    let copy = d.v4.map(|a| a.to_string()).or_else(|| d.v6.map(|a| a.to_string())).unwrap_or_else(|| d.dns.clone());
                    copy_text(app, &copy);
                }
            }
            KeyCode::Char('d') => {
                if let Some(d) = status.by_id(profile_id).and_then(|p| p.device(device_id)) {
                    copy_text(app, &d.dns);
                }
            }
            KeyCode::Char('q') => {
                app.request(Request::Device {
                    profile: profile_id.clone(),
                    device: device_id.clone(),
                    choice: Some(PeerOverride::Qualified),
                });
            }
            KeyCode::Char('r') => {
                app.request(Request::Device { profile: profile_id.clone(), device: device_id.clone(), choice: None });
            }
            _ => {}
        },
        Modal::ExitNodes { selected } => {
            let items = exit_modal_items(status);
            if !items.is_empty() {
                *selected = (*selected).min(items.len() - 1);
            } else {
                *selected = 0;
            }
            let mut policy = status.exit_policy.clone();
            match key.code {
                KeyCode::Esc | KeyCode::Char('e') => keep = false,
                KeyCode::Left => {
                    policy.mode = match policy.mode {
                        ExitMode::Disabled => ExitMode::AlwaysOn,
                        ExitMode::On => ExitMode::Disabled,
                        ExitMode::AlwaysOn => ExitMode::On,
                    };
                    app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                }
                KeyCode::Right | KeyCode::Char(' ') => {
                    policy.mode = match policy.mode {
                        ExitMode::Disabled => ExitMode::On,
                        ExitMode::On => ExitMode::AlwaysOn,
                        ExitMode::AlwaysOn => ExitMode::Disabled,
                    };
                    app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                }
                KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') if !items.is_empty() => *selected = (*selected + 1).min(items.len() - 1),
                KeyCode::Char('K') | KeyCode::Char('+') => {
                    if let Some(item) = items.get(*selected) {
                        if let Some(pos) = policy.nodes.iter().position(|n| n == &item.choice) {
                            if pos > 0 {
                                policy.nodes.swap(pos, pos - 1);
                                *selected = selected.saturating_sub(1);
                                app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                            }
                        }
                    }
                }
                KeyCode::Char('J') | KeyCode::Char('-') => {
                    if let Some(item) = items.get(*selected) {
                        if let Some(pos) = policy.nodes.iter().position(|n| n == &item.choice) {
                            if pos + 1 < policy.nodes.len() {
                                policy.nodes.swap(pos, pos + 1);
                                *selected += 1;
                                app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                            }
                        }
                    }
                }
                KeyCode::Char('t') => {
                    if let Some(item) = items.get(*selected) {
                        policy.nodes.retain(|n| n != &item.choice);
                        policy.nodes.insert(0, item.choice.clone());
                        if policy.mode == ExitMode::Disabled {
                            policy.mode = ExitMode::On;
                        }
                        *selected = 0;
                        app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                    }
                }
                KeyCode::Enter | KeyCode::Char('x') => {
                    if let Some(item) = items.get(*selected) {
                        if item.enabled {
                            policy.nodes.retain(|n| n != &item.choice);
                        } else {
                            policy.nodes.insert(0, item.choice.clone());
                            if policy.mode == ExitMode::Disabled {
                                policy.mode = ExitMode::On;
                            }
                            *selected = 0;
                        }
                        app.request(Request::ExitPolicy { mode: policy.mode, nodes: policy.nodes });
                    }
                }
                _ => {}
            }
        }
    }
    if keep {
        ui.modal = Some(modal);
    }
}

fn submit_add_profile(app: &mut App, form: &AddForm) -> Result<usize, String> {
    let name = form.name.trim();
    let label = form.label.trim();
    if name.is_empty() {
        return Err("display name is required".into());
    }
    if !valid_label(label) {
        return Err("label must be lowercase a-z, 0-9, '-' (not starting/ending with '-')".into());
    }
    let kind = form.kind_value();
    let hostname = if form.hostname.trim().is_empty() { crate::hostname() } else { form.hostname.trim().to_string() };
    let mut backend = json!({ "hostname": hostname });
    if !form.server_url.trim().is_empty() {
        let k = if kind == Kind::NetBird { "management_url" } else { "control_url" };
        backend[k] = Value::String(form.server_url.trim().to_string());
    }
    if !form.key.trim().is_empty() {
        let k = if kind == Kind::NetBird { "setup_key" } else { "auth_key" };
        backend[k] = Value::String(form.key.trim().to_string());
    }
    app.handle(&Request::Add { name: name.to_string(), kind, label: label.to_string(), backend })?;
    Ok(app.store.config.profiles.len().saturating_sub(1))
}

struct ExitModalItem {
    choice: ExitChoice,
    name: String,
    profile_name: String,
    online: Option<bool>,
    enabled: bool,
    active: bool,
}

fn exit_modal_items(status: &DaemonStatus) -> Vec<ExitModalItem> {
    let active_choice = status.exit_node.as_ref().filter(|x| x.status.active).map(|x| &x.status.choice);
    let lookup = |c: &ExitChoice| -> (String, Option<bool>) {
        let Some(p) = status.by_id(&c.profile) else { return (c.node.clone(), None) };
        let Some(offer) = p.status.exit_nodes.iter().find(|x| x.id == c.node) else {
            return (c.node.clone(), Some(false));
        };
        let behind = || offer.peers.iter().filter_map(|n| p.device(n)).map(|d| d.online);
        let online = if behind().any(|o| o == Some(true)) { Some(true) } else { behind().reduce(|a, b| a.and(b)).flatten() };
        (offer.name.clone(), online)
    };
    let mut out = Vec::new();
    for c in &status.exit_policy.nodes {
        let (name, online) = lookup(c);
        out.push(ExitModalItem {
            choice: c.clone(),
            name,
            profile_name: status.name_of(&c.profile).to_string(),
            online,
            enabled: true,
            active: active_choice == Some(c),
        });
    }
    for p in &status.profiles {
        for x in &p.status.exit_nodes {
            let c = ExitChoice { profile: p.status.id.clone(), node: x.id.clone() };
            if status.exit_policy.nodes.contains(&c) {
                continue;
            }
            let (name, online) = lookup(&c);
            out.push(ExitModalItem { choice: c, name, profile_name: p.name.clone(), online, enabled: false, active: false });
        }
    }
    out
}

fn mode_switch(mode: Mode, on_blocked: bool) -> Line<'static> {
    let part = |label: &'static str, active: bool, disabled: bool| {
        if active {
            Span::styled(format!(" {label} "), Style::new().bg(Color::Cyan).fg(Color::Black).bold())
        } else if disabled {
            Span::styled(format!(" {label} "), Style::new().fg(Color::DarkGray).add_modifier(Modifier::CROSSED_OUT))
        } else {
            Span::styled(format!(" {label} "), Style::new().fg(Color::DarkGray))
        }
    };
    Line::from(vec![
        part("Off", mode == Mode::Off, false),
        part("Partial", mode == Mode::Qualified, false),
        part("On", mode == Mode::On, on_blocked && mode != Mode::On),
    ])
}

fn state_style(state: State) -> Style {
    match state {
        State::Connected => Style::new().fg(Color::Green),
        State::NeedsLogin | State::NeedsApproval => Style::new().fg(Color::Yellow),
        State::Error => Style::new().fg(Color::Red),
        _ => Style::new().fg(Color::Gray),
    }
}

fn border_style(focused: bool) -> Style {
    if focused {
        Style::new().fg(Color::Cyan)
    } else {
        Style::new().fg(Color::DarkGray)
    }
}

fn draw(f: &mut Frame, app: &App, status: &DaemonStatus, ui: &mut UiState) {
    let profile_rows = status.profiles.len().max(2) as u16;
    let [header, list, detail, events, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(profile_rows + 3),
        Constraint::Min(7),
        Constraint::Length(6),
        Constraint::Length(1),
    ])
    .areas(f.area());

    let dns = app.controller.vpn_config().dns_servers.first().map(|d| d.to_string()).unwrap_or_default();
    f.render_widget(
        Line::from(vec![
            Span::styled(" meshmux ", Style::new().bold().reversed()),
            Span::styled(
                if app.store.config.enabled { "  ON " } else { "  OFF" },
                Style::new().bold().fg(if app.store.config.enabled { Color::Green } else { Color::Red }),
            ),
            Span::raw(format!("  Exit: {}  ·", show::exit_summary(status))),
            Span::raw(format!("  TUN {}  ·  DNS {}", app.interface_name(), dns)),
        ]),
        header,
    );

    if status.profiles.is_empty() {
        let welcome = Paragraph::new(vec![
            Line::from(""),
            Line::from(Span::styled("No networks configured yet.", Style::new().bold())),
            Line::from("Press [a] to add a NetBird or Tailscale profile, then press [l] to sign in."),
        ])
        .block(Block::new().borders(Borders::ALL).border_style(border_style(true)).title(" Profiles "));
        f.render_widget(welcome, list);
    } else {
        let rows = status.profiles.iter().map(|p| {
            let state = p.status.state;
            let on_blocked = !p.status.on_blocked_by.is_empty();
            Row::new(vec![
                Cell::from(p.name.clone()),
                Cell::from(p.kind.to_string()),
                Cell::from(mode_switch(p.mode, on_blocked)),
                Cell::from(state.to_string()).style(state_style(state)),
                Cell::from(show::or(p.status.address, "")),
                Cell::from(if p.connected() { p.status.peers.to_string() } else { String::new() }),
            ])
        });
        let widths = [
            Constraint::Length(16),
            Constraint::Length(10),
            Constraint::Length(20),
            Constraint::Length(14),
            Constraint::Min(18),
            Constraint::Length(6),
        ];
        let t = Table::new(rows, widths)
            .header(Row::new(["Profile", "Network", "Mode", "State", "Address", "Peers"]).style(Style::new().bold()))
            .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .block(Block::new().borders(Borders::ALL).border_style(border_style(ui.focus == Focus::Profiles)).title(" Profiles "));
        f.render_stateful_widget(t, list, &mut ui.profile_table);
    }

    draw_detail_pane(f, status, ui, detail);

    let height = events.height.saturating_sub(2) as usize;
    let recent: Vec<Line> = app.log.iter().rev().take(height).rev().map(|l| Line::from(l.clone())).collect();
    f.render_widget(Paragraph::new(recent).wrap(Wrap { trim: true }).block(Block::new().borders(Borders::ALL).title(" Events ")), events);

    let help_text = match ui.focus {
        Focus::Profiles => " ↑↓ select  a add  x off  p partial  o on  l sign in  Enter/Tab devices  e exit nodes  u toggle  Esc quit ",
        Focus::Devices => " ↑↓ select device  Enter/i device info  c copy addr  Tab/Esc back to profiles  a add  e exit nodes ",
    };
    f.render_widget(Line::from(help_text).dim(), help);

    if let Some(modal) = &ui.modal {
        match modal {
            Modal::AddProfile(form) => draw_add_modal(f, form),
            Modal::DeviceInfo { profile_id, device_id } => draw_device_modal(f, status, profile_id, device_id),
            Modal::ExitNodes { selected } => draw_exit_modal(f, status, *selected),
        }
    }
}

fn draw_detail_pane(f: &mut Frame, status: &DaemonStatus, ui: &mut UiState, area: Rect) {
    let block = Block::new()
        .borders(Borders::ALL)
        .border_style(border_style(ui.focus == Focus::Devices))
        .title(" Devices & Details (Tab to focus, Enter/i for info) ");
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(sel) = ui.profile_table.selected() else { return };
    let Some(p) = status.profiles.get(sel) else { return };
    let s = &p.status;

    let mut top_lines = Vec::new();
    top_lines.push(Line::from(format!(
        "{}  ·  label {}  ·  Partial names: <device>.{}.{}",
        p.name,
        p.label,
        p.label,
        p.kind.qualified_suffix()
    )));
    if !s.on_blocked_by.is_empty() && p.mode != Mode::On {
        let who: Vec<String> = s
            .on_blocked_by
            .iter()
            .map(|b| {
                format!("{} ({})", status.name_of(&b.profile), b.addrs.iter().take(2).map(|a| a.to_string()).collect::<Vec<_>>().join(", "))
            })
            .collect();
        top_lines.push(Line::from(Span::styled(
            format!("On disabled: colliding addresses with {} — use Partial mode", who.join("; ")),
            Style::new().yellow(),
        )));
    }
    if let Some(url) = &s.login_url {
        top_lines.push(Line::from(vec![
            Span::styled("Sign in [l]: ", Style::new().yellow().bold()),
            Span::raw(format!("{url}  {}", show::code(s))),
        ]));
    }
    if let Some(err) = &s.error {
        top_lines.push(Line::from(Span::styled(format!("Error: {err}"), Style::new().red())));
    }
    for c in &status.conflicts {
        if c.winner != s.id && c.loser != s.id {
            continue;
        }
        if let ConflictReason::PeerAddresses { addrs } = &c.reason {
            let shown: Vec<String> = addrs.iter().take(3).map(|a| a.to_string()).collect();
            top_lines.push(Line::from(Span::styled(
                format!(
                    "⚠ Address collision between {} and {} ({}). Switch one to Partial.",
                    status.name_of(&c.winner),
                    status.name_of(&c.loser),
                    shown.join(", ")
                ),
                Style::new().yellow(),
            )));
        }
    }

    let info_height = (top_lines.len() as u16).min(inner.height);
    let [info_area, dev_area] = Layout::vertical([Constraint::Length(info_height), Constraint::Min(0)]).areas(inner);
    f.render_widget(Paragraph::new(top_lines).wrap(Wrap { trim: false }), info_area);

    if dev_area.height == 0 {
        return;
    }
    if s.devices.is_empty() {
        let msg = if p.mode == Mode::Off {
            "Profile is Off. Press [p] for Partial, [o] for On, or [l] to sign in."
        } else {
            "No devices reported yet."
        };
        f.render_widget(Paragraph::new(Line::from(msg).dim()), dev_area);
        return;
    }

    let rows = s.devices.iter().map(|d| {
        let (mark, color) = match d.online {
            Some(true) => ("●", Color::Green),
            Some(false) => ("○", Color::DarkGray),
            None => ("◌", Color::Gray),
        };
        let path = match d.relayed {
            Some(false) => "Direct",
            Some(true) => "Relayed",
            None => "",
        };
        let warn = if show::collides(d) { "⚠" } else { "" };
        Row::new(vec![
            Cell::from(Span::styled(mark, Style::new().fg(color))),
            Cell::from(d.dns.clone()),
            Cell::from(show::or(d.v4, &show::or(d.v6, ""))),
            Cell::from(path),
            Cell::from(show::latency(d)),
            Cell::from(warn).style(Style::new().yellow()),
        ])
    });
    let widths = [
        Constraint::Length(2),
        Constraint::Min(24),
        Constraint::Length(18),
        Constraint::Length(8),
        Constraint::Length(8),
        Constraint::Length(2),
    ];
    let highlight =
        if ui.focus == Focus::Devices { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new().fg(Color::DarkGray) };
    let dev_table = Table::new(rows, widths).row_highlight_style(highlight);
    f.render_stateful_widget(dev_table, dev_area, &mut ui.device_table);
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let [v] = Layout::vertical([Constraint::Length(height.min(area.height))]).flex(Flex::Center).areas(area);
    let [h] = Layout::horizontal([Constraint::Length(width.min(area.width))]).flex(Flex::Center).areas(v);
    h
}

fn draw_add_modal(f: &mut Frame, form: &AddForm) {
    let popup = centered_rect(f.area(), 66, 17);
    f.render_widget(Clear, popup);
    let block = Block::new().borders(Borders::ALL).border_style(Style::new().fg(Color::Cyan)).title(" Add Profile ");
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let active_style = Style::new().fg(Color::Cyan).bold();
    let kind_line = Line::from(vec![
        Span::styled("Network:    ", if form.field == 0 { active_style } else { Style::new().bold() }),
        Span::styled(
            " NetBird ",
            if form.kind == 0 { Style::new().bg(Color::Cyan).fg(Color::Black).bold() } else { Style::new().fg(Color::DarkGray) },
        ),
        Span::raw("  "),
        Span::styled(
            " Tailscale ",
            if form.kind == 1 { Style::new().bg(Color::Cyan).fg(Color::Black).bold() } else { Style::new().fg(Color::DarkGray) },
        ),
        Span::raw("  (Space/←→)").dim(),
    ]);
    let field_row = |idx: usize, label: &str, value: &str, hint: &str| {
        let focused = form.field == idx;
        let shown = if value.is_empty() && !focused {
            Span::styled(hint.to_string(), Style::new().fg(Color::DarkGray))
        } else if focused {
            Span::styled(format!("{value}▌"), Style::new().fg(Color::White).bold())
        } else {
            Span::raw(value.to_string())
        };
        Line::from(vec![Span::styled(format!("{label:<12}"), if focused { active_style } else { Style::new().bold() }), shown])
    };

    let server_hint = if form.kind == 0 { "optional (default NetBird Cloud)" } else { "optional (default Tailscale)" };
    let key_hint = if form.kind == 0 { "optional setup key (blank = SSO)" } else { "optional auth key (blank = SSO)" };

    let mut lines = vec![
        kind_line,
        Line::from(""),
        field_row(1, "Name:", &form.name, "e.g. Work"),
        field_row(2, "Label:", &form.label, "lowercase DNS label, e.g. work"),
        field_row(3, "Hostname:", &form.hostname, "device name"),
        field_row(4, "Server URL:", &form.server_url, server_hint),
        field_row(5, "Key:", &form.key, key_hint),
        Line::from(""),
    ];
    if let Some(err) = &form.error {
        lines.push(Line::from(Span::styled(format!("Error: {err}"), Style::new().red())));
    } else {
        lines.push(Line::from(""));
    }
    lines.push(Line::from("Tab/↑↓ move  ·  Enter next / save  ·  Ctrl+S save  ·  Esc cancel").dim());
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_device_modal(f: &mut Frame, status: &DaemonStatus, profile_id: &str, device_id: &str) {
    let popup = centered_rect(f.area(), 74, 21);
    f.render_widget(Clear, popup);
    let block = Block::new().borders(Borders::ALL).border_style(Style::new().fg(Color::Cyan)).title(" Client Info ");
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let Some(p) = status.by_id(profile_id) else { return };
    let Some(d) = p.device(device_id) else {
        f.render_widget(Paragraph::new("Device is no longer listed."), inner);
        return;
    };

    let online = match d.online {
        Some(true) => Span::styled("● Online", Style::new().fg(Color::Green).bold()),
        Some(false) => Span::styled("○ Offline", Style::new().fg(Color::DarkGray)),
        None => Span::styled("◌ Idle / unknown", Style::new().fg(Color::Gray)),
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled(d.name.clone(), Style::new().bold()),
            Span::raw(format!("  ({})  ", p.name)),
            online,
            Span::raw(if d.latency_ms.is_some() { format!("  ·  {}", show::latency(d)) } else { String::new() }),
        ]),
        Line::from(""),
        Line::from(vec![Span::styled("DNS:            ", Style::new().bold()), Span::raw(d.dns.clone())]),
        Line::from(vec![Span::styled("IPv4:           ", Style::new().bold()), Span::raw(show::or(d.v4, "-"))]),
        Line::from(vec![Span::styled("IPv6:           ", Style::new().bold()), Span::raw(show::or(d.v6, "-"))]),
        Line::from(vec![
            Span::styled("Qualified DNS:  ", Style::new().bold()),
            Span::raw(format!("{} ({})", d.qualified_name, show::or(d.qualified_v6, "-"))),
        ]),
    ];
    if d.qualified {
        lines.push(Line::from(vec![
            Span::styled("Network IP:     ", Style::new().bold()),
            Span::raw(show::or(d.network_v4, &show::or(d.network_v6, "-"))),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("Connection & Cryptography", Style::new().fg(Color::Cyan).bold())));
    if let Some(conn) = &d.connection {
        if let Some(nat) = &conn.nat_traversal {
            lines.push(Line::from(vec![Span::styled("Path:           ", Style::new().bold()), Span::raw(nat.clone())]));
        }
        if let Some(crypto) = &conn.crypto {
            lines.push(Line::from(vec![Span::styled("Crypto:         ", Style::new().bold()), Span::raw(crypto.clone())]));
        }
        if let Some(ep) = &conn.remote_endpoint {
            lines.push(Line::from(vec![Span::styled("Remote EP:      ", Style::new().bold()), Span::raw(ep.clone())]));
        }
        if let Some(ep) = &conn.local_endpoint {
            lines.push(Line::from(vec![Span::styled("Local EP:       ", Style::new().bold()), Span::raw(ep.clone())]));
        }
        if let Some(relay) = &conn.relay {
            lines.push(Line::from(vec![Span::styled("Relay:          ", Style::new().bold()), Span::raw(relay.clone())]));
        }
        if let Some(hs) = conn.last_handshake {
            lines.push(Line::from(vec![Span::styled("Handshake:      ", Style::new().bold()), Span::raw(format_age(hs))]));
        }
        if conn.rx_bytes.is_some() || conn.tx_bytes.is_some() {
            lines.push(Line::from(vec![
                Span::styled("Traffic:        ", Style::new().bold()),
                Span::raw(format!("RX {}  /  TX {}", format_bytes(conn.rx_bytes.unwrap_or(0)), format_bytes(conn.tx_bytes.unwrap_or(0)))),
            ]));
        }
    } else {
        let fallback = match d.relayed {
            Some(false) => "Direct WireGuard connection (no extra peer metadata reported yet)",
            Some(true) => "Relayed WireGuard connection",
            None => "No active tunnel session with this peer yet",
        };
        lines.push(Line::from(fallback));
    }
    if !d.collisions.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "⚠ Shares an address with another On network ([q] Use Qualified, [r] Reset)",
            Style::new().yellow(),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from("c copy IP  ·  d copy DNS  ·  Esc/Enter close").dim());
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_exit_modal(f: &mut Frame, status: &DaemonStatus, selected: usize) {
    let popup = centered_rect(f.area(), 70, 18);
    f.render_widget(Clear, popup);
    let block = Block::new().borders(Borders::ALL).border_style(Style::new().fg(Color::Cyan)).title(" Exit Nodes ");
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let mode = status.exit_policy.mode;
    let pill = |label: &'static str, on: bool| {
        if on {
            Span::styled(format!(" {label} "), Style::new().bg(Color::Cyan).fg(Color::Black).bold())
        } else {
            Span::styled(format!(" {label} "), Style::new().fg(Color::DarkGray))
        }
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Mode: ", Style::new().bold()),
            pill("Disabled", mode == ExitMode::Disabled),
            Span::raw(" "),
            pill("On", mode == ExitMode::On),
            Span::raw(" "),
            pill("Always On", mode == ExitMode::AlwaysOn),
            Span::raw("  (←/→)").dim(),
        ]),
        Line::from(""),
    ];

    let items = exit_modal_items(status);
    if items.is_empty() {
        lines.push(Line::from("No connected network offers an exit node yet.").dim());
    } else {
        let mut shown_disabled_hdr = false;
        lines.push(Line::from(Span::styled("Enabled (first online is active)", Style::new().fg(Color::Cyan).bold())));
        if !items.iter().any(|x| x.enabled) {
            lines.push(Line::from("  (none enabled)").dim());
        }
        for (i, item) in items.iter().enumerate() {
            if !item.enabled && !shown_disabled_hdr {
                shown_disabled_hdr = true;
                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled("Disabled (Enter to move to top of Enabled)", Style::new().bold())));
            }
            let (mark, color) = match item.online {
                Some(true) => ("●", Color::Green),
                Some(false) => ("○", Color::DarkGray),
                None => ("◌", Color::Gray),
            };
            let tag = if item.active { "  [ACTIVE]" } else { "" };
            let text = format!("  {mark} {} ({}){tag}", item.name, item.profile_name);
            let style = if i == selected {
                Style::new().add_modifier(Modifier::REVERSED)
            } else if item.active {
                Style::new().fg(Color::Green).bold()
            } else {
                Style::new().fg(color)
            };
            lines.push(Line::from(Span::styled(text, style)));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from("↑↓ select  ·  Enter enable/disable  ·  t move to top  ·  K/J reorder  ·  Esc close").dim());
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn format_age(unix_secs: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let diff = (now - unix_secs).max(0);
    if diff < 60 {
        format!("{diff}s ago")
    } else if diff < 3600 {
        format!("{}m {}s ago", diff / 60, diff % 60)
    } else {
        format!("{}h {}m ago", diff / 3600, (diff % 3600) / 60)
    }
}

fn format_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut val = b as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx + 1 < UNITS.len() {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{b} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}
