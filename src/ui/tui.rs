//! Terminal UI for editing a project offline: detected boards, item list, item details.

use crate::board::defs::{self, PortCandidate};
use crate::config::{Display, Item, ItemKind, Modifier, Project};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier as Style_, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use std::path::PathBuf;
use std::time::Duration;

/// Editing state, independent of the terminal so it can be unit tested.
pub struct Editor {
    pub project: Project,
    /// Native project file written by `s`.
    pub save_to: PathBuf,
    pub dirty: bool,
    pub status: String,
    pub ports: Vec<PortCandidate>,
    quit_armed: bool,
}

impl Editor {
    pub fn new(project: Project, save_to: PathBuf) -> Self {
        Editor {
            project,
            save_to,
            dirty: false,
            status: String::new(),
            ports: vec![],
            quit_armed: false,
        }
    }

    pub fn toggle(&mut self, i: usize) {
        if let Some(it) = self.project.items.get_mut(i) {
            it.active = !it.active;
            self.dirty = true;
        }
    }

    pub fn delete(&mut self, i: usize) {
        if i < self.project.items.len() {
            let it = self.project.items.remove(i);
            self.dirty = true;
            self.status = format!("deleted '{}'", it.name);
        }
    }

    pub fn save(&mut self) {
        self.status = match self.project.save_native(&self.save_to) {
            Ok(()) => {
                self.dirty = false;
                format!("saved {}", self.save_to.display())
            }
            Err(e) => format!("save failed: {e}"),
        };
    }

    pub fn export(&mut self) {
        let out = self.save_to.with_extension("mfproj");
        self.status = match self.project.save_mfproj(&out) {
            Ok(()) => format!("exported {}", out.display()),
            Err(e) => format!("export failed: {e}"),
        };
    }

    /// Returns true when the editor should close. With unsaved changes the first
    /// request only warns.
    pub fn request_quit(&mut self) -> bool {
        if self.dirty && !self.quit_armed {
            self.quit_armed = true;
            self.status = "unsaved changes: press q again to quit without saving, s to save".into();
            return false;
        }
        true
    }
}

fn summary(kind: &ItemKind) -> String {
    match kind {
        ItemKind::Input(i) => format!("IN  {}", i.key),
        ItemKind::Output(o) => {
            let target = match &o.display {
                Display::None => "(value only)".to_string(),
                Display::Pin { pin, .. } => pin.clone(),
                Display::Led { address, connector, .. } => format!("{address}:{connector}"),
                Display::Lcd { address, .. } => address.clone(),
            };
            format!("OUT {target}")
        }
    }
}

fn details(it: &Item) -> Vec<Line<'static>> {
    let kv = |k: &str, v: String| {
        Line::from(vec![
            Span::styled(format!("{k:<12}"), Style::default().fg(Color::DarkGray)),
            Span::raw(v),
        ])
    };
    let mut l = vec![
        kv("name", it.name.clone()),
        kv("active", it.active.to_string()),
        kv("controller", it.controller.clone()),
        kv("guid", it.guid.clone()),
    ];
    match &it.kind {
        ItemKind::Output(o) => {
            l.push(kv("dataref", o.dataref.clone()));
            l.push(kv(
                "display",
                match &o.display {
                    Display::None => "none (value only)".into(),
                    Display::Pin { pin, brightness, pwm } => {
                        format!("pin {pin} brightness {brightness}{}", if *pwm { " pwm" } else { "" })
                    }
                    Display::Led {
                        address,
                        connector,
                        digits,
                        points,
                        ..
                    } => format!("7-seg {address}:{connector} digits {digits:?} points {points:?}"),
                    Display::Lcd { address, lines } => format!("lcd {address} {lines:?}"),
                },
            ));
            for m in &o.modifiers {
                l.push(kv(
                    "modifier",
                    match m {
                        Modifier::Transformation(e) => format!("transform {e}"),
                        Modifier::Comparison {
                            operand,
                            value,
                            if_value,
                            else_value,
                        } => format!("if $ {operand} {value} then {if_value} else {else_value}"),
                        Modifier::Interpolation(p) => format!("interpolate {p:?}"),
                    },
                ));
            }
        }
        ItemKind::Input(i) => {
            l.push(kv("device", format!("{} ({:?})", i.key, i.kind)));
            for (ev, a) in &i.actions {
                let what = if a.command {
                    format!("cmd {}", a.path)
                } else {
                    format!("set {} = {}", a.path, a.expression)
                };
                l.push(kv(ev, what));
            }
        }
    }
    for p in &it.preconditions {
        l.push(kv(
            "precond",
            format!("{} {} {} {} ({})", p.kind, p.reference, p.operand, p.value, p.logic),
        ));
    }
    for r in &it.config_refs {
        l.push(kv("ref", format!("{} as '{}'", r.reference, r.placeholder)));
    }
    l
}

fn draw_ports(f: &mut Frame, ed: &Editor, area: Rect) {
    let mut lines: Vec<Line> = ed
        .ports
        .iter()
        .filter(|p| p.board.is_some())
        .map(|p| {
            let b = p
                .board
                .as_ref()
                .map(|b| b.info.friendly_name.clone())
                .unwrap_or_default();
            Line::from(Span::styled(
                format!("{:<16} {b}", p.port),
                Style::default().fg(Color::Green),
            ))
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            "no MobiFlight boards detected (r to rescan)",
            Style::default().fg(Color::Yellow),
        )));
    }
    f.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title("Boards")),
        area,
    );
}

fn draw(f: &mut Frame, ed: &Editor, state: &mut ListState) {
    let boards = ed.ports.iter().filter(|p| p.board.is_some()).count().clamp(1, 4) as u16;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(boards + 2),
            Constraint::Min(6),
            Constraint::Length(1),
        ])
        .split(f.area());
    draw_ports(f, ed, rows[0]);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(rows[1]);
    let items: Vec<ListItem> = ed
        .project
        .items
        .iter()
        .map(|it| {
            let style = if it.active {
                Style::default()
            } else {
                Style::default().fg(Color::DarkGray)
            };
            ListItem::new(format!(
                "{} {:<28} {}",
                if it.active { "[x]" } else { "[ ]" },
                it.name.chars().take(28).collect::<String>(),
                summary(&it.kind)
            ))
            .style(style)
        })
        .collect();
    let title = format!(
        "{}{} ({} items)",
        ed.project.name,
        if ed.dirty { " *" } else { "" },
        ed.project.items.len()
    );
    f.render_stateful_widget(
        List::new(items)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_style(Style::default().add_modifier(Style_::REVERSED)),
        cols[0],
        state,
    );
    let detail = state
        .selected()
        .and_then(|i| ed.project.items.get(i))
        .map(details)
        .unwrap_or_default();
    f.render_widget(
        Paragraph::new(detail)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title("Item")),
        cols[1],
    );

    let help = "space toggle  d delete  s save  x export .mfproj  r rescan  q quit";
    let status = if ed.status.is_empty() { help } else { ed.status.as_str() };
    f.render_widget(Paragraph::new(status), rows[2]);
}

pub fn run(mut ed: Editor) -> Result<()> {
    ed.ports = defs::discover();
    let mut terminal = ratatui::init();
    let mut state = ListState::default();
    state.select(Some(0));
    let result = (|| -> Result<()> {
        loop {
            terminal.draw(|f| draw(f, &ed, &mut state))?;
            if !event::poll(Duration::from_millis(250))? {
                continue;
            }
            let Event::Key(k) = event::read()? else { continue };
            if k.kind != KeyEventKind::Press {
                continue;
            }
            let n = ed.project.items.len();
            let sel = state.selected().unwrap_or(0);
            let last = n.saturating_sub(1);
            if !matches!(k.code, KeyCode::Char('q') | KeyCode::Esc) {
                ed.status.clear();
                ed.quit_armed = false;
            }
            match k.code {
                KeyCode::Char('q') | KeyCode::Esc => {
                    if ed.request_quit() {
                        return Ok(());
                    }
                }
                KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
                KeyCode::Down | KeyCode::Char('j') => state.select(Some((sel + 1).min(last))),
                KeyCode::Up | KeyCode::Char('k') => state.select(Some(sel.saturating_sub(1))),
                KeyCode::PageDown => state.select(Some((sel + 10).min(last))),
                KeyCode::PageUp => state.select(Some(sel.saturating_sub(10))),
                KeyCode::Home => state.select(Some(0)),
                KeyCode::End => state.select(Some(last)),
                KeyCode::Char(' ') => ed.toggle(sel),
                KeyCode::Char('d') => {
                    ed.delete(sel);
                    state.select(Some(sel.min(ed.project.items.len().saturating_sub(1))));
                }
                KeyCode::Char('s') => ed.save(),
                KeyCode::Char('x') => ed.export(),
                KeyCode::Char('r') => {
                    ed.ports = defs::discover();
                    ed.status = format!("{} serial port(s) found", ed.ports.len());
                }
                _ => {}
            }
        }
    })();
    ratatui::restore();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::author;

    fn editor() -> Editor {
        let mut p = Project::default();
        for n in ["a", "b"] {
            p.items.push(author::output_item(
                n,
                "B/ SN-1",
                "sim/x",
                author::Target::Pin {
                    pin: "LED 1".into(),
                    pwm: false,
                },
                None,
            ));
        }
        Editor::new(p, PathBuf::from("/nonexistent/x.json"))
    }

    #[test]
    fn edits_mark_dirty_and_quit_needs_confirmation() {
        let mut ed = editor();
        assert!(ed.request_quit());
        ed.toggle(0);
        assert!(!ed.project.items[0].active && ed.dirty);
        assert!(!ed.request_quit());
        assert!(ed.request_quit());
    }

    #[test]
    fn delete_out_of_range_is_ignored() {
        let mut ed = editor();
        ed.delete(5);
        assert!(!ed.dirty);
        ed.delete(1);
        assert_eq!(ed.project.items.len(), 1);
    }
}
