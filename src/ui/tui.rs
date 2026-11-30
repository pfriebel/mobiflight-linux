//! Terminal UI: status, config browser, live values and log.

use crate::app::App;
use crate::config::{Display, ItemKind};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph};
use ratatui::Frame;
use std::path::Path;
use std::time::Duration;

fn describe(kind: &ItemKind) -> String {
    match kind {
        ItemKind::Input(i) => format!(
            "IN  {} ({})",
            i.key,
            i.actions.keys().cloned().collect::<Vec<_>>().join(",")
        ),
        ItemKind::Output(o) => {
            let target = match &o.display {
                Display::None => "tracking".to_string(),
                Display::Pin { pin, .. } => format!("pin {pin}"),
                Display::Led { address, connector, .. } => format!("7seg {address}:{connector}"),
                Display::Lcd { address, .. } => format!("lcd {address}"),
            };
            format!("OUT {} -> {target}", o.dataref)
        }
    }
}

fn draw(f: &mut Frame, app: &App, state: &mut ListState, status: &str) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3 + app.boards.len().min(4) as u16),
            Constraint::Min(8),
            Constraint::Length(10),
        ])
        .split(f.area());

    let sim = if app.sim_connected {
        Span::styled("X-Plane: connected", Style::default().fg(Color::Green))
    } else {
        Span::styled("X-Plane: waiting for data...", Style::default().fg(Color::Yellow))
    };
    let mut lines = vec![Line::from(sim)];
    for (i, b) in app.boards.iter().enumerate() {
        let info = b.info();
        let down = app.disconnected.contains(&i);
        lines.push(Line::from(Span::styled(
            format!(
                "{} '{}' {} on {} - {} devices{}",
                info.kind,
                info.name,
                info.serial,
                info.port,
                info.devices.len(),
                if down { " [DISCONNECTED]" } else { "" }
            ),
            Style::default().fg(if down { Color::Red } else { Color::Green }),
        )));
    }
    if app.boards.is_empty() {
        lines.push(Line::from(Span::styled(
            "no boards connected",
            Style::default().fg(Color::Red),
        )));
    }
    f.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title("Status")),
        rows[0],
    );

    let items: Vec<ListItem> = app
        .engine
        .project()
        .items
        .iter()
        .enumerate()
        .map(|(i, it)| {
            let bound = app.engine.is_bound(i);
            let mark = if !it.active {
                "[ ]"
            } else if bound {
                "[x]"
            } else {
                "[?]"
            };
            let value = app
                .engine
                .values
                .get(&it.guid)
                .map(|v| format!("  = {v}"))
                .unwrap_or_default();
            let style = match (it.active, bound) {
                (false, _) => Style::default().fg(Color::DarkGray),
                (true, false) => Style::default().fg(Color::Yellow),
                _ => Style::default(),
            };
            ListItem::new(format!(
                "{mark} {:<32} {}{value}",
                it.name.chars().take(32).collect::<String>(),
                describe(&it.kind)
            ))
            .style(style)
        })
        .collect();
    let title = format!(
        "Config: {} ({} bound)  [space] toggle  [d] delete  [s] save  [x] export .mfproj  [q] quit",
        app.engine.project().name,
        app.engine.bound_count()
    );
    f.render_stateful_widget(
        List::new(items)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
        rows[1],
        state,
    );

    let height = rows[2].height.saturating_sub(2) as usize;
    let all: Vec<&String> = app.startup_notes.iter().chain(app.engine.log.iter()).collect();
    let log: Vec<Line> = all[all.len().saturating_sub(height)..]
        .iter()
        .map(|l| Line::from(l.as_str()))
        .collect();
    f.render_widget(
        Paragraph::new(log).block(Block::default().borders(Borders::ALL).title(format!("Log {status}"))),
        rows[2],
    );
}

pub fn run(mut app: App, save_to: &Path) -> Result<()> {
    let mut terminal = ratatui::init();
    let mut state = ListState::default();
    state.select(Some(0));
    let mut status = String::new();
    let result = (|| -> Result<()> {
        loop {
            app.pump(Duration::from_millis(30));
            terminal.draw(|f| draw(f, &app, &mut state, &status))?;
            while event::poll(Duration::ZERO)? {
                let Event::Key(k) = event::read()? else { continue };
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                let n = app.engine.project().items.len();
                let sel = state.selected().unwrap_or(0);
                match k.code {
                    KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                    KeyCode::Down | KeyCode::Char('j') => state.select(Some((sel + 1).min(n.saturating_sub(1)))),
                    KeyCode::Up | KeyCode::Char('k') => state.select(Some(sel.saturating_sub(1))),
                    KeyCode::PageDown => state.select(Some((sel + 10).min(n.saturating_sub(1)))),
                    KeyCode::PageUp => state.select(Some(sel.saturating_sub(10))),
                    KeyCode::Char(' ') if n > 0 => {
                        let active = app.engine.project().items[sel].active;
                        app.engine.set_active(sel, !active);
                    }
                    KeyCode::Char('d') if n > 0 => {
                        let name = app.engine.project().items[sel].name.clone();
                        app.engine.remove_item(sel);
                        state.select(Some(sel.min(n.saturating_sub(2))));
                        status = format!("(removed {name}; press s/x to persist)");
                    }
                    KeyCode::Char('x') => {
                        let out = save_to.with_extension("mfproj");
                        status = match app.engine.project().save_mfproj(&out) {
                            Ok(()) => format!("(exported {})", out.display()),
                            Err(e) => format!("(export failed: {e})"),
                        };
                    }
                    KeyCode::Char('s') => {
                        status = match app.engine.project().save_native(save_to) {
                            Ok(()) => format!("(saved {})", save_to.display()),
                            Err(e) => format!("(save failed: {e})"),
                        };
                    }
                    _ => {}
                }
            }
        }
    })();
    ratatui::restore();
    result
}
