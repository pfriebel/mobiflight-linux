//! Glue between boards, the simulator and the configuration:
//! board input events -> X-Plane writes/commands, X-Plane values -> board outputs.

use crate::board::device::Kind;
use crate::board::{BoardApi, BoardEvent};
use crate::config::expr::{self, Value, Vars};
use crate::config::{Action, Display, Input, InputKind, Item, ItemKind, Modifier, Output, Precondition, Project};
use crate::sim::xplane::SimApi;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

const OUTPUT_HZ: u32 = 10;
const LOG_CAPACITY: usize = 300;

pub struct Engine {
    project: Project,
    boards: Vec<Arc<dyn BoardApi>>,
    sim: Arc<dyn SimApi>,
    /// Item index -> board index.
    bound: HashMap<usize, usize>,
    /// Last computed output text per config guid (for config refs / preconditions).
    pub values: HashMap<String, String>,
    last_sent: HashMap<usize, String>,
    pub log: VecDeque<String>,
}

fn event_name(kind: InputKind, event: u32) -> Option<&'static str> {
    match (kind, event) {
        (InputKind::Button, 0) => Some("onPress"),
        (InputKind::Button, 1) => Some("onRelease"),
        (InputKind::Button, 2) => Some("onLongRelease"),
        (InputKind::Button, 3 | 4) => Some("onHold"),
        (InputKind::Encoder, 0) => Some("onLeft"),
        (InputKind::Encoder, 1) => Some("onLeftFast"),
        (InputKind::Encoder, 2) => Some("onRight"),
        (InputKind::Encoder, 3) => Some("onRightFast"),
        _ => None,
    }
}

fn compare(left: &str, op: &str, right: &str) -> bool {
    use std::cmp::Ordering::*;
    let ord = match (left.trim().parse::<f64>(), right.trim().parse::<f64>()) {
        (Ok(a), Ok(b)) => a.partial_cmp(&b),
        _ => left.partial_cmp(right),
    };
    match op {
        "=" | "==" => ord == Some(Equal),
        "!=" | "<>" => ord != Some(Equal),
        "<" => ord == Some(Less),
        "<=" => matches!(ord, Some(Less | Equal)),
        ">" => ord == Some(Greater),
        ">=" => matches!(ord, Some(Greater | Equal)),
        _ => false,
    }
}

fn interpolate(points: &[(f64, f64)], x: f64) -> f64 {
    let mut pts = points.to_vec();
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    match (pts.first(), pts.last()) {
        (None, _) | (_, None) => x,
        (Some(first), _) if x <= first.0 => first.1,
        (_, Some(last)) if x >= last.0 => last.1,
        _ => {
            let w = pts.windows(2).find(|w| x >= w[0].0 && x <= w[1].0).unwrap();
            let span = w[1].0 - w[0].0;
            if span == 0.0 {
                w[0].1
            } else {
                w[0].1 + (w[1].1 - w[0].1) * (x - w[0].0) / span
            }
        }
    }
}

/// Fills `$`-style placeholders from right to left, like MobiFlight's LCD output.
fn lcd_replace(line: &str, placeholder: char, value: &str) -> String {
    let v: Vec<char> = value.chars().collect();
    let mut pos = v.len() as isize - 1;
    let mut chars: Vec<char> = line.chars().collect();
    for c in chars.iter_mut().rev() {
        if *c == placeholder {
            *c = if pos < 0 { ' ' } else { v[pos as usize] };
            pos -= 1;
        }
    }
    chars.into_iter().collect()
}

pub fn render_lcd(lines: &[String], cols: usize, rows: usize, replacements: &[(char, String)]) -> String {
    let mut out = String::new();
    for row in 0..rows {
        let base: String = lines
            .get(row)
            .map(|l| l.chars().take(cols).collect())
            .unwrap_or_default();
        let mut result: Vec<char> = base.chars().collect();
        for (ph, val) in replacements {
            let replaced: Vec<char> = lcd_replace(&base, *ph, val).chars().collect();
            for (i, c) in replaced.iter().enumerate() {
                if base.chars().nth(i) != Some(*c) {
                    result[i] = *c;
                }
            }
        }
        let line: String = result.into_iter().collect();
        out.push_str(&format!("{line:<cols$}"));
    }
    out
}

impl Engine {
    pub fn new(project: Project, boards: Vec<Arc<dyn BoardApi>>, sim: Arc<dyn SimApi>) -> Engine {
        let mut e = Engine {
            project,
            boards,
            sim,
            bound: HashMap::new(),
            values: HashMap::new(),
            last_sent: HashMap::new(),
            log: VecDeque::new(),
        };
        e.bind();
        e
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    fn note(&mut self, msg: impl Into<String>) {
        if self.log.len() >= LOG_CAPACITY {
            self.log.pop_front();
        }
        self.log.push_back(msg.into());
    }

    /// Binds items to boards and subscribes the datarefs we need.
    fn bind(&mut self) {
        for (i, item) in self.project.items.iter().enumerate() {
            if !item.active {
                continue;
            }
            if let Some(b) = self
                .boards
                .iter()
                .position(|b| b.info().matches_controller(&item.controller))
            {
                self.bound.insert(i, b);
            }
        }
        let mut subs = Vec::new();
        for (i, item) in self.project.items.iter().enumerate().filter(|(_, it)| it.active) {
            match &item.kind {
                ItemKind::Output(o) => {
                    if !o.dataref.is_empty() && (self.bound.contains_key(&i) || matches!(o.display, Display::None)) {
                        subs.push(o.dataref.clone());
                    }
                }
                ItemKind::Input(inp) => {
                    for a in inp
                        .actions
                        .values()
                        .filter(|a| !a.command && a.expression.contains('$'))
                    {
                        subs.push(a.path.clone());
                    }
                }
            }
        }
        subs.sort();
        subs.dedup();
        for path in subs {
            if let Err(e) = self.sim.subscribe(&path, OUTPUT_HZ) {
                self.note(format!("subscribe {path}: {e}"));
            }
        }
        let unbound: Vec<String> = self
            .project
            .items
            .iter()
            .enumerate()
            .filter(|(i, it)| {
                it.active && !self.bound.contains_key(i) && !it.controller.is_empty() && it.controller != "-"
            })
            .map(|(_, it)| it.controller.clone())
            .collect();
        let mut unbound = unbound;
        unbound.sort();
        unbound.dedup();
        for c in unbound {
            self.note(format!("no connected board matches controller '{c}'"));
        }
    }

    pub fn set_active(&mut self, index: usize, active: bool) {
        if let Some(item) = self.project.items.get_mut(index) {
            item.active = active;
            self.bind();
            self.refresh();
        }
    }

    pub fn remove_item(&mut self, index: usize) {
        if index < self.project.items.len() {
            let item = self.project.items.remove(index);
            self.values.remove(&item.guid);
            self.bind();
            self.refresh();
        }
    }

    pub fn is_bound(&self, index: usize) -> bool {
        self.bound.contains_key(&index)
    }

    pub fn bound_count(&self) -> usize {
        self.bound.len()
    }

    // ------------------------------------------------------------ outputs

    /// Recomputes every output that uses `path`.
    pub fn on_sim_value(&mut self, path: &str, value: f32) {
        let idx: Vec<usize> = self
            .project
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| it.active && matches!(&it.kind, ItemKind::Output(o) if o.dataref == path))
            .map(|(i, _)| i)
            .collect();
        for i in idx {
            self.update_output(i, value as f64);
        }
    }

    /// Re-applies all outputs from cached simulator values (e.g. after a board reconnects).
    pub fn refresh(&mut self) {
        self.last_sent.clear();
        let items: Vec<(usize, String)> = self
            .project
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match &it.kind {
                ItemKind::Output(o) if it.active => Some((i, o.dataref.clone())),
                _ => None,
            })
            .collect();
        for (i, path) in items {
            if let Some(v) = self.sim.value(&path) {
                self.update_output(i, v as f64);
            }
        }
    }

    fn vars_for(&self, item: &Item, dollar: Value) -> Vars {
        let mut vars = Vars::new();
        vars.insert('$', dollar);
        for r in item.config_refs.iter().filter(|r| r.active) {
            if let (Some(c), Some(v)) = (r.placeholder.chars().next(), self.values.get(&r.reference)) {
                if c != '$' {
                    vars.insert(
                        c,
                        v.parse::<f64>()
                            .map(Value::Num)
                            .unwrap_or_else(|_| Value::Str(v.clone())),
                    );
                }
            }
        }
        vars
    }

    fn compute(&self, item: &Item, o: &Output, raw: f64) -> Result<String, String> {
        let mut current = Value::Num(raw);
        for m in &o.modifiers {
            current = match m {
                Modifier::Transformation(expr_src) => {
                    let vars = self.vars_for(item, current.clone());
                    let src = self.substitute_refs(item, expr_src);
                    expr::eval(&src, &vars).map_err(|e| format!("'{expr_src}': {e}"))?
                }
                Modifier::Comparison {
                    operand,
                    value,
                    if_value,
                    else_value,
                } => {
                    let cur = current.to_string();
                    let branch = if compare(&cur, operand, value) {
                        if_value
                    } else {
                        else_value
                    };
                    if branch.is_empty() {
                        current
                    } else {
                        branch
                            .parse::<f64>()
                            .map(Value::Num)
                            .unwrap_or_else(|_| Value::Str(branch.clone()))
                    }
                }
                Modifier::Interpolation(points) => Value::Num(interpolate(points, current.num())),
            };
        }
        Ok(current.to_string())
    }

    /// Placeholders other than `$`/`@` that expressions can't lex (e.g. `?`, `!`) are replaced textually.
    fn substitute_refs(&self, item: &Item, src: &str) -> String {
        let mut out = src.to_string();
        for r in item.config_refs.iter().filter(|r| r.active) {
            if let Some(c) = r.placeholder.chars().next() {
                if !matches!(c, '$' | '@' | '#') {
                    out = out.replace(c, self.values.get(&r.reference).map_or("0", String::as_str));
                }
            }
        }
        out
    }

    fn preconditions_ok(&self, preconditions: &[Precondition]) -> bool {
        let mut result: Option<bool> = None;
        for p in preconditions.iter().filter(|p| p.active && p.kind == "config") {
            let left = self.values.get(&p.reference).map(String::as_str).unwrap_or("");
            let this = compare(left, &p.operand, &p.value);
            result = Some(match result {
                None => this,
                Some(prev) if p.logic.eq_ignore_ascii_case("or") => prev || this,
                Some(prev) => prev && this,
            });
        }
        result.unwrap_or(true)
    }

    fn update_output(&mut self, i: usize, raw: f64) {
        let item = self.project.items[i].clone();
        let ItemKind::Output(o) = &item.kind else { return };
        let text = match self.compute(&item, o, raw) {
            Ok(t) => t,
            Err(e) => {
                self.note(format!("{}: {e}", item.name));
                return;
            }
        };
        self.values.insert(item.guid.clone(), text.clone());
        let Some(&b) = self.bound.get(&i) else { return };
        if !self.preconditions_ok(&item.preconditions) {
            return;
        }
        if self.last_sent.get(&i) == Some(&text) {
            return;
        }
        self.last_sent.insert(i, text.clone());
        if let Err(e) = self.apply_display(&item, &o.display, b, &text) {
            self.note(format!("{}: {e}", item.name));
        }
    }

    fn apply_display(&self, item: &Item, d: &Display, b: usize, text: &str) -> anyhow::Result<()> {
        let board = &self.boards[b];
        match d {
            Display::None => Ok(()),
            Display::Pin { pin, brightness, pwm } => {
                let n = text.parse::<f64>().unwrap_or(0.0);
                let v = if *pwm {
                    n.clamp(0.0, 255.0) as i32
                } else if n != 0.0 {
                    *brightness as i32
                } else {
                    0
                };
                for p in pin.split('|').filter(|p| !p.is_empty()) {
                    board.set_output(p, v)?;
                }
                Ok(())
            }
            Display::Led {
                address,
                connector,
                digits,
                points,
                padding,
                padding_char,
                reverse,
                brightness_ref,
            } => {
                let decimals = text.matches('.').count();
                let width = digits.len() + decimals;
                let pad = |s: &str, left: bool| {
                    let missing = width.saturating_sub(s.chars().count());
                    let fill: String = std::iter::repeat_n(*padding_char, missing).collect();
                    if left {
                        format!("{fill}{s}")
                    } else {
                        format!("{s}{fill}")
                    }
                };
                let val = pad(text, *padding);
                let mask = digits
                    .iter()
                    .fold(0u8, |m, d| m | 1u8.checked_shl(*d as u32).unwrap_or(0));
                let pts = points
                    .iter()
                    .fold(0u8, |m, d| m | 1u8.checked_shl(*d as u32).unwrap_or(0));
                if let Some(r) = brightness_ref {
                    if let Some(v) = self.values.get(r).and_then(|v| v.parse::<f64>().ok()) {
                        board.set_brightness(address, connector.saturating_sub(1) as u32, v as i32)?;
                    }
                }
                let (val, pts, mask) = if *reverse {
                    (
                        val.chars().rev().collect::<String>(),
                        pts.reverse_bits(),
                        mask.reverse_bits(),
                    )
                } else {
                    (val, pts, mask)
                };
                board.set_display(address, connector.saturating_sub(1) as u32, &val, pts, mask)
            }
            Display::Lcd { address, lines } => {
                let dev = board
                    .info()
                    .devices
                    .iter()
                    .find(|d| d.kind == Kind::Lcd && &d.name == address)
                    .ok_or_else(|| anyhow::anyhow!("LCD '{address}' not found"))?;
                let (cols, rows) = (
                    dev.pins.get(1).copied().unwrap_or(16) as usize,
                    dev.pins.get(2).copied().unwrap_or(2) as usize,
                );
                let mut reps = vec![('$', text.to_string())];
                for r in item.config_refs.iter().filter(|r| r.active) {
                    if let (Some(c), Some(v)) = (r.placeholder.chars().next(), self.values.get(&r.reference)) {
                        reps.push((c, v.clone()));
                    }
                }
                board.set_lcd(address, &render_lcd(lines, cols, rows, &reps))
            }
        }
    }

    // ------------------------------------------------------------- inputs

    pub fn on_board_event(&mut self, ev: &BoardEvent) {
        let (board, key, event, is_encoder) = match ev {
            BoardEvent::Button { board, key, event } => (*board, key, *event, false),
            BoardEvent::Encoder { board, key, event } => (*board, key, *event, true),
            BoardEvent::Debug { board, text } => {
                self.note(format!("[board {board}] {text}"));
                return;
            }
            BoardEvent::Disconnected { board } => {
                self.note(format!("board {board} disconnected"));
                return;
            }
        };
        let matches: Vec<(usize, Item, Input)> = self
            .project
            .items
            .iter()
            .enumerate()
            .filter(|(i, it)| it.active && self.bound.get(i) == Some(&board))
            .filter_map(|(i, it)| match &it.kind {
                ItemKind::Input(inp) if &inp.key == key && (inp.kind == InputKind::Encoder) == is_encoder => {
                    Some((i, it.clone(), inp.clone()))
                }
                _ => None,
            })
            .collect();
        for (_, item, inp) in matches {
            let Some(name) = event_name(inp.kind, event) else {
                continue;
            };
            let Some(action) = inp.actions.get(name) else { continue };
            if !self.preconditions_ok(&item.preconditions) {
                continue;
            }
            self.run_action(&item, action, event);
        }
    }

    fn run_action(&mut self, item: &Item, a: &Action, event: u32) {
        if a.command {
            match self.sim.command(&a.path) {
                Ok(()) => self.note(format!("{} -> CMND {}", item.name, a.path)),
                Err(e) => self.note(format!("{}: {e}", item.name)),
            }
            return;
        }
        let mut vars = self.vars_for(item, Value::Num(self.sim.value(&a.path).unwrap_or(0.0) as f64));
        vars.insert('@', Value::Num(event as f64));
        let src = self.substitute_refs(item, &a.expression);
        match expr::eval(&src, &vars) {
            Ok(v) if !a.expression.trim().is_empty() => {
                let n = v.num() as f32;
                match self.sim.write_dataref(&a.path, n) {
                    Ok(()) => self.note(format!("{} -> {} = {}", item.name, a.path, v)),
                    Err(e) => self.note(format!("{}: {e}", item.name)),
                }
            }
            Ok(_) => {}
            Err(e) => self.note(format!("{}: expression '{}': {e}", item.name, a.expression)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::device::parse_config;
    use crate::board::BoardInfo;
    use crate::config::import_mcc;
    use std::sync::Mutex;

    #[derive(Default)]
    struct MockBoard {
        info: BoardInfo,
        calls: Mutex<Vec<String>>,
    }
    impl BoardApi for MockBoard {
        fn info(&self) -> &BoardInfo {
            &self.info
        }
        fn set_output(&self, n: &str, v: i32) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("out {n}={v}"));
            Ok(())
        }
        fn set_display(&self, n: &str, s: u32, v: &str, p: u8, m: u8) -> anyhow::Result<()> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("disp {n}/{s} '{v}' p={p} m={m}"));
            Ok(())
        }
        fn set_brightness(&self, n: &str, s: u32, v: i32) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("bri {n}/{s}={v}"));
            Ok(())
        }
        fn set_lcd(&self, n: &str, t: &str) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("lcd {n} '{t}'"));
            Ok(())
        }
    }

    #[derive(Default)]
    struct MockSim {
        values: Mutex<HashMap<String, f32>>,
        calls: Mutex<Vec<String>>,
    }
    impl SimApi for MockSim {
        fn subscribe(&self, path: &str, _: u32) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("sub {path}"));
            Ok(())
        }
        fn value(&self, path: &str) -> Option<f32> {
            self.values.lock().unwrap().get(path).copied()
        }
        fn write_dataref(&self, p: &str, v: f32) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("dref {p}={v}"));
            Ok(())
        }
        fn command(&self, p: &str) -> anyhow::Result<()> {
            self.calls.lock().unwrap().push(format!("cmnd {p}"));
            Ok(())
        }
    }

    const MCC: &str = r#"<MobiflightConnector><outputs>
      <config guid="o1"><active>true</active><description>Backlight</description>
        <settings><source type="XplaneDataRef" path="sim/bl"/><modifiers>
          <transformation active="True" expression="$ * 100"/></modifiers>
          <display type="Output" serial="B/ SN-1" pin="Led" pinBrightness="200"/>
          <preconditions/><configrefs/></settings></config>
      <config guid="o2"><active>true</active><description>Track</description>
        <settings><source type="XplaneDataRef" path="sim/mode"/><modifiers/>
          <display type="" serial="-" pin=""/><preconditions/><configrefs/></settings></config>
      <config guid="o3"><active>true</active><description>Gated</description>
        <settings><source type="XplaneDataRef" path="sim/g"/><modifiers/>
          <display type="Output" serial="B/ SN-1" pin="Led2" pinBrightness="255"/>
          <preconditions><precondition type="config" active="true" ref="o2" operand="=" value="1" logic="and"/></preconditions>
          <configrefs/></settings></config>
      <config guid="o4"><active>true</active><description>Alt</description>
        <settings><source type="XplaneDataRef" path="sim/alt"/><modifiers/>
          <display type="Display Module" serial="B/ SN-1" ledAddress="MAX1" ledConnector="1" ledModuleSize="8" ledPadding="True" ledPaddingChar="0" ledDigits="0,1,2,3"/>
          <preconditions/><configrefs/></settings></config>
      </outputs><inputs>
      <config guid="i1"><active>true</active><description>Sw</description>
        <settings serial="B/ SN-1" name="Btn" type="Button"><button>
          <onPress type="XplaneInputAction" inputType="DataRef" path="sim/sw" expression="1 - $"/>
          <onRelease type="XplaneInputAction" inputType="Command" path="sim/rel" expression=""/>
        </button><preconditions/><configrefs/></settings></config>
      <config guid="i2"><active>true</active><description>Knob</description>
        <settings serial="B/ SN-1" name="Enc" type="Encoder"><encoder>
          <onRight type="XplaneInputAction" inputType="DataRef" path="sim/k" expression="$ + 1"/>
        </encoder><preconditions/><configrefs/></settings></config>
      </inputs></MobiflightConnector>"#;

    fn setup() -> (Engine, Arc<MockBoard>, Arc<MockSim>) {
        let board = Arc::new(MockBoard {
            info: BoardInfo {
                serial: "SN-1".into(),
                devices: parse_config("3.13.Led:3.12.Led2:4.2.3.4.1.15.MAX1:"),
                ..Default::default()
            },
            ..Default::default()
        });
        let sim = Arc::new(MockSim::default());
        let project = import_mcc(MCC, "t").unwrap().project;
        let engine = Engine::new(project, vec![board.clone()], sim.clone());
        (engine, board, sim)
    }

    #[test]
    fn subscribes_and_drives_outputs_with_transform_and_dedupe() {
        let (mut e, board, sim) = setup();
        let subs = sim.calls.lock().unwrap().clone();
        assert!(subs.contains(&"sub sim/bl".to_string()) && subs.contains(&"sub sim/sw".to_string()));

        e.on_sim_value("sim/bl", 0.5);
        e.on_sim_value("sim/bl", 0.5);
        e.on_sim_value("sim/bl", 0.0);
        assert_eq!(*board.calls.lock().unwrap(), ["out Led=200", "out Led=0"]);
        assert_eq!(e.values["o1"], "0");
    }

    #[test]
    fn config_precondition_gates_output() {
        let (mut e, board, _) = setup();
        e.on_sim_value("sim/g", 1.0);
        assert!(board.calls.lock().unwrap().is_empty());
        e.on_sim_value("sim/mode", 1.0);
        e.on_sim_value("sim/g", 0.0);
        e.on_sim_value("sim/g", 1.0);
        assert_eq!(*board.calls.lock().unwrap(), ["out Led2=0", "out Led2=255"]);
    }

    #[test]
    fn led_module_padding_and_mask() {
        let (mut e, board, _) = setup();
        e.on_sim_value("sim/alt", 42.0);
        assert_eq!(*board.calls.lock().unwrap(), ["disp MAX1/0 '0042' p=0 m=15"]);
    }

    #[test]
    fn button_and_encoder_events_hit_xplane() {
        let (mut e, _, sim) = setup();
        sim.values.lock().unwrap().insert("sim/sw".into(), 0.0);
        sim.values.lock().unwrap().insert("sim/k".into(), 4.0);
        e.on_board_event(&BoardEvent::Button {
            board: 0,
            key: "Btn".into(),
            event: 0,
        });
        e.on_board_event(&BoardEvent::Button {
            board: 0,
            key: "Btn".into(),
            event: 1,
        });
        e.on_board_event(&BoardEvent::Encoder {
            board: 0,
            key: "Enc".into(),
            event: 2,
        });
        e.on_board_event(&BoardEvent::Encoder {
            board: 0,
            key: "Enc".into(),
            event: 0,
        });
        let calls = sim.calls.lock().unwrap().clone();
        let acts: Vec<_> = calls.iter().filter(|c| !c.starts_with("sub")).collect();
        assert_eq!(acts, ["dref sim/sw=1", "cmnd sim/rel", "dref sim/k=5"]);
    }

    #[test]
    fn lcd_rendering() {
        let lines = vec!["ALT $$$$$".to_string(), "".to_string()];
        assert_eq!(
            render_lcd(&lines, 16, 2, &[('$', "350".into())]),
            format!("{:<16}{:<16}", "ALT   350", "")
        );
    }

    #[test]
    fn interpolation_clamps_and_interpolates() {
        let p = [(0.0, 0.0), (10.0, 100.0)];
        assert_eq!(interpolate(&p, -5.0), 0.0);
        assert_eq!(interpolate(&p, 2.5), 25.0);
        assert_eq!(interpolate(&p, 50.0), 100.0);
    }
}
