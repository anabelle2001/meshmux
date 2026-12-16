//! A small terminal UI: the profile list with an Off/Qualified/On switch,
//! details for the selected profile, conflicts and recent events.

use std::io;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use meshmux::Mode;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap};
use ratatui::{DefaultTerminal, Frame};
use serde_json::Value;

use crate::app::App;
use crate::control::Request;
use crate::show;

const PING_EVERY: Duration = Duration::from_secs(5);

pub fn run(mut app: App) -> io::Result<()> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    let mut table = TableState::default().with_selected(Some(0));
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
            let ok = std::process::Command::new("xdg-open").arg(&url).spawn().is_ok();
            app.note(if ok { format!("opened {url}") } else { format!("open this to log in: {url}") });
        }
        let status = app.status();
        terminal.draw(|f| draw(f, app, &status, &mut table))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        let Event::Key(key) = event::read()? else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        let n = app.store.config.profiles.len();
        let sel = table.selected().unwrap_or(0).min(n.saturating_sub(1));
        match key.code {
            KeyCode::Esc => return Ok(()),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
            KeyCode::Up | KeyCode::Char('k') => table.select(Some(sel.saturating_sub(1))),
            KeyCode::Down | KeyCode::Char('j') => table.select(Some((sel + 1).min(n.saturating_sub(1)))),
            KeyCode::Char('x') => app.set_mode(sel, Mode::Off),
            KeyCode::Char('q') => app.set_mode(sel, Mode::Qualified),
            KeyCode::Char('o') => app.set_mode(sel, Mode::On),
            KeyCode::Char('K') => table.select(Some(app.move_profile(sel, -1))),
            KeyCode::Char('J') => table.select(Some(app.move_profile(sel, 1))),
            KeyCode::Char('u') => app.request(Request::Enable { on: !app.store.config.enabled }),
            KeyCode::Char('e') => app.request(next_exit_node(&status)),
            KeyCode::Char('l') if ["needs_login", "error"].contains(&show::text(&status["profiles"][sel]["state"])) => {
                let profile = app.store.config.profiles[sel].id.clone();
                app.request(Request::Login { profile });
            }
            _ => {}
        }
    }
}

/// Cycles through the exit nodes of all networks, then none.
fn next_exit_node(status: &Value) -> Request {
    let all: Vec<(&str, &str)> = show::list(&status["profiles"])
        .flat_map(|p| show::list(&p["exit_nodes"]).map(|x| (show::text(&p["id"]), show::text(&x["id"]))))
        .collect();
    let current = &status["exit_node"];
    let at = all.iter().position(|(p, n)| current["profile"] == *p && current["node"] == *n);
    match all.get(at.map_or(0, |i| i + 1)) {
        Some((p, n)) => Request::ExitNode { profile: Some(p.to_string()), node: Some(n.to_string()) },
        None => Request::ExitNode { profile: None, node: None },
    }
}

fn mode_switch(mode: Mode) -> Line<'static> {
    let part = |label: &'static str, on: bool| {
        if on {
            Span::styled(format!(" {label} "), Style::new().bg(Color::Cyan).fg(Color::Black).bold())
        } else {
            Span::styled(format!(" {label} "), Style::new().fg(Color::DarkGray))
        }
    };
    Line::from(vec![
        part("Off", mode == Mode::Off),
        part("Qualified", mode == Mode::Qualified),
        part("On", mode == Mode::On),
    ])
}

fn state_style(state: &str) -> Style {
    match state {
        "connected" => Style::new().fg(Color::Green),
        "needs_login" => Style::new().fg(Color::Yellow),
        "error" => Style::new().fg(Color::Red),
        _ => Style::new().fg(Color::Gray),
    }
}

fn draw(f: &mut Frame, app: &App, status: &Value, table: &mut TableState) {
    let [header, list, detail, events, help] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(app.store.config.profiles.len() as u16 + 3),
        Constraint::Min(6),
        Constraint::Length(8),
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
            Span::raw(format!("  TUN {}  ·  DNS {}  ·  ULA {}/48", app.interface_name(), dns, app.store.config.ula_prefix)),
        ]),
        header,
    );

    let rows = app.store.config.profiles.iter().enumerate().map(|(i, p)| {
        let s = &status["profiles"][i];
        let state = if p.mode == Mode::Off { "off" } else { s["state"].as_str().unwrap_or("…") };
        Row::new(vec![
            Cell::from(format!("{}", i + 1)),
            Cell::from(p.name.clone()),
            Cell::from(format!("{:?}", p.kind)),
            Cell::from(mode_switch(p.mode)),
            Cell::from(state.replace('_', " ")).style(state_style(state)),
            Cell::from(s["address"].as_str().unwrap_or("").to_string()),
            Cell::from(if state == "connected" { s["peers"].to_string() } else { String::new() }),
        ])
    });
    let widths = [
        Constraint::Length(2),
        Constraint::Length(12),
        Constraint::Length(9),
        Constraint::Length(21),
        Constraint::Length(12),
        Constraint::Min(20),
        Constraint::Length(5),
    ];
    let t = Table::new(rows, widths)
        .header(Row::new(["#", "Profile", "Network", "Mode", "State", "Address", "Peers"]).style(Style::new().bold()))
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(Block::new().borders(Borders::ALL).title(" Profiles (first wins conflicts) "));
    f.render_stateful_widget(t, list, table);

    let sel = table.selected().unwrap_or(0);
    let mut lines = Vec::new();
    if let Some(p) = app.store.config.profiles.get(sel) {
        let s = &status["profiles"][sel];
        lines.push(Line::from(format!(
            "{}  ·  label {}  ·  slot {}  ·  Qualified names: <peer>.{}.{}",
            p.name,
            p.label,
            p.slot,
            p.label,
            p.kind.qualified_suffix()
        )));
        if let Some(url) = s["login_url"].as_str() {
            lines.push(Line::from(vec![Span::styled("Log in: ", Style::new().yellow().bold()), Span::raw(format!("{url}  {}", show::code(s)))]));
        }
        if let Some(err) = s["error"].as_str() {
            lines.push(Line::from(Span::styled(format!("Error: {err}"), Style::new().red())));
        }
        for d in show::list(&s["devices"]) {
            let (mark, color) = match d["online"].as_bool() {
                Some(true) => ("●", Color::Green),
                Some(false) => ("○", Color::DarkGray),
                None => ("◌", Color::Gray),
            };
            let mut line = vec![Span::styled(format!("{mark} "), Style::new().fg(color)), Span::raw(format!("{:>7}  {}", show::latency(d), show::text(&d["dns"])))];
            if show::collides(d) {
                line.push(Span::styled("  ⚠ address collision", Style::new().yellow()));
            }
            lines.push(Line::from(line));
        }
    }
    for c in status["conflicts"].as_array().into_iter().flatten() {
        let name = |id: &Value| {
            let id = id.as_str().unwrap_or("");
            app.store.config.profiles.iter().find(|p| p.id == id).map_or(id.to_string(), |p| p.name.clone())
        };
        let what = match c["reason"]["kind"].as_str() {
            Some("prefix") => format!("networks overlap ({} / {})", c["reason"]["winner"].as_str().unwrap_or(""), c["reason"]["loser"].as_str().unwrap_or("")),
            Some("peer_addresses") => {
                let addrs: Vec<&str> = c["reason"]["addrs"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).collect();
                let shown = addrs.iter().take(3).copied().collect::<Vec<_>>().join(", ");
                let more = if addrs.len() > 3 { format!(" and {} more", addrs.len() - 3) } else { String::new() };
                format!("{} peer addresses are in both ({shown}{more})", addrs.len())
            }
            _ => c["reason"].to_string(),
        };
        lines.insert(
            0,
            Line::from(Span::styled(
                format!("⚠ {} wins over {}: {what}. Set one to Qualified.", name(&c["winner"]), name(&c["loser"])),
                Style::new().yellow(),
            )),
        );
    }
    f.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(Block::new().borders(Borders::ALL).title(" Details ")),
        detail,
    );

    let height = events.height.saturating_sub(2) as usize;
    let recent: Vec<Line> = app.log.iter().rev().take(height).rev().map(|l| Line::from(l.clone())).collect();
    f.render_widget(
        Paragraph::new(recent).wrap(Wrap { trim: true }).block(Block::new().borders(Borders::ALL).title(" Events ")),
        events,
    );

    f.render_widget(
        Line::from(" ↑↓ select   x off   q qualified   o on   K/J priority   u up/down   e exit node   l open login   Esc quit ").dim(),
        help,
    );
}
