use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Interrupts {
    pub stop: Arc<AtomicBool>,
    pub cancel_cmd: Arc<AtomicBool>,
    pending: Mutex<usize>,
}
impl Interrupts {
    pub fn request(&self) {
        let mut pending = self.pending.lock().unwrap();
        self.cancel_cmd.store(true, Ordering::Release);
        *pending += 1;
    }
    pub fn handled(&self) {
        let mut pending = self.pending.lock().unwrap();
        *pending = pending.saturating_sub(1);
        if *pending == 0 {
            self.cancel_cmd.store(false, Ordering::Release);
        }
    }
    pub fn cancelled(&self) -> bool {
        self.cancel_cmd.load(Ordering::Acquire) || self.stop.load(Ordering::Acquire)
    }
}

use crate::{
    audio::Audio,
    events::{Events, ts_ms},
    grounder::Grounder,
    hyprland::{
        DesktopBackend,
        plan::{self, Mapping},
    },
    media::Frames,
    omni::Engine,
    safety::{self, Decision},
    targets::{Windows, is_handle},
    types::*,
};
use freedom_dive_lines::commands::{Command, quote};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize, Debug)]
struct Action {
    op: String,
    #[serde(default)]
    args: Vec<String>,
    display: Option<String>,
    #[serde(default)]
    call: String,
}

impl Action {
    fn line(&self, windows: &Windows<'_>) -> String {
        let slot = self.display.as_deref();
        let reference = |s: &str| {
            let label = windows
                .displays
                .iter()
                .find(|d| Some(d.slot(windows.displays)) == slot)
                .map(|d| match d.label(windows.displays) {
                    "primary" => d.id.to_string(),
                    name => name.to_string(),
                });
            let desc = label.map_or_else(|| s.to_owned(), |d| format!("[{d}] {s}"));
            format!("@{}", quote(&desc))
        };
        match (self.op.as_str(), self.args.as_slice()) {
            (op @ ("click" | "move"), [desc]) => format!("{op} {}", reference(desc)),
            ("double_click", [desc]) => format!("double {}", reference(desc)),
            ("right_click", [desc]) => format!("click {} right", reference(desc)),
            ("drag", [from, to]) => format!("drag {} {}", reference(from), reference(to)),
            ("scroll", [direction] | [_, direction]) => {
                let mut desc = if self.args.len() == 1 {
                    "center".to_owned()
                } else {
                    self.args[0].clone()
                };
                if self.args.len() == 2
                    && let Ok(w) = windows.visible_target(&desc, slot)
                    && w.bounds[2] > 0
                    && w.bounds[3] > 0
                {
                    desc = format!("window {}", w.handle);
                }
                format!(
                    "scroll {} 0 {}",
                    reference(&desc),
                    if direction == "down" { 5 } else { -5 }
                )
            }
            ("type" | "write", [desc, text]) => format!("click {}; type {}", reference(desc), quote(text)),
            ("type" | "write", [text]) => format!("type {}", quote(text)),
            ("press" | "key" | "hotkey" | "keypress", [keys]) => format!("press {keys}"),
            ("close", [target]) => windows
                .visible_target(target, slot)
                .map(|w| format!("close {}", quote(&format!("window {}", w.handle))))
                .unwrap_or_else(|_| self.call.clone()),
            ("focus", [target]) => windows
                .focus(target)
                .map(|name| format!("open {}", quote(&name)))
                .unwrap_or_else(|_| self.call.clone()),
            _ => self.call.clone(),
        }
    }
}

struct Plan {
    lines: Vec<Command>,
    keyboard: Option<KeyboardTarget>,
    click: Option<Point>,
}

struct Snapshot {
    state: DesktopState,
    displays: Vec<DisplayInfo>,
    frame: Option<RawDisplayFrame>,
    grounder: Arc<dyn Grounder>,
}
impl Snapshot {
    fn windows(&self) -> Windows<'_> {
        Windows {
            state: &self.state,
            displays: &self.displays,
        }
    }
    fn locate(&self, slot: &str, desc: &str, scroll: bool) -> Result<(Point, Option<String>), String> {
        let windows = self.windows();
        let display = self
            .displays
            .iter()
            .find(|d| d.slot(&self.displays) == slot)
            .ok_or("missing requested display")?;
        let rect = display.rect(&self.displays);
        let center = |[x, y, w, h]: Rect| [x.saturating_add(w / 2), y.saturating_add(h / 2)];
        if desc == "center" {
            return Ok((center(rect), None));
        }
        let handle = desc.strip_prefix("window ").unwrap_or(desc);
        let explicit = is_handle(handle) || self.state.visible_windows.iter().any(|w| w.handle == handle);
        let direct = if explicit {
            Some(windows.visible_target(desc, Some(slot))?)
        } else if scroll {
            windows
                .visible_target(desc, Some(slot))
                .ok()
                .filter(|w| w.bounds[2] > 0 && w.bounds[3] > 0)
        } else {
            None
        };
        if let Some(w) = direct {
            let p = center(w.bounds);
            if !contains(rect, p) || !contains(w.bounds, p) {
                return Err("window outside display".into());
            }
            return Ok((p, Some(w.handle.clone())));
        }
        let named = windows.target_window(desc, slot, true)?;
        let region = named.map(|w| w.bounds).filter(|r| r[2] > 0 && r[3] > 0);
        let frame = self
            .frame
            .as_ref()
            .filter(|f| f.display_id == display.id && f.rect == rect)
            .ok_or("no current frame for display")?;
        let pt = self
            .grounder
            .locate(frame, desc, region)?
            .ok_or_else(|| format!("could not locate {desc:?}"))?;
        if !contains(rect, pt) {
            return Err("point outside requested display".into());
        }
        Ok((pt, named.map(|w| w.handle.clone())))
    }

    fn resolve(&self, a: Action) -> Result<Plan, String> {
        let slot = a.display.as_deref();
        if !matches!(slot, None | Some("upper" | "lower")) || a.args.iter().any(String::is_empty) {
            return Err("invalid arguments".into());
        }
        let windows = self.windows();
        let mut keyboard = None;
        let mut click = None;
        let mut lines = vec![];
        let args = a.args.iter().map(String::as_str).collect::<Vec<_>>();
        let key_target = |w: &VisibleWindow, activate| KeyboardTarget {
            handle: w.handle.clone(),
            activate,
        };
        let raw = match (a.op.as_str(), slot, args.as_slice()) {
            ("type" | "write", None, [text]) => {
                keyboard = Some(key_target(windows.focused()?, false));
                format!("type {}", quote(text))
            }
            ("type" | "write", Some(slot), [desc, text]) => {
                if windows.candidates(Some(slot)).is_empty() {
                    return Err(format!("No visible window on {slot}"));
                }
                let (p, bound) = self.locate(slot, desc, false)?;
                let target = safety::hit(&self.state, p, bound.as_deref())?;
                if !windows.candidates(Some(slot)).iter().any(|w| w.handle == target.handle) {
                    return Err("click outside requested display".into());
                }
                keyboard = Some(target);
                click = Some(p);
                lines.push(plan::parse(&format!("click {} {}", p[0], p[1]))?);
                format!("type {}", quote(text))
            }
            ("press" | "key" | "hotkey" | "keypress", slot, [keys]) => {
                let w = if let Some(slot) = slot {
                    windows.monitor_window(slot)?
                } else {
                    windows.focused()?
                };
                keyboard = Some(key_target(w, !w.focused));
                format!("press {keys}")
            }
            ("close", slot, [target]) => {
                let w = windows.visible_target(target, slot)?;
                format!("close {}", quote(&format!("window {}", w.handle)))
            }
            ("focus", None, [target]) if !target.trim().is_empty() => {
                format!("open {}", quote(&windows.focus(target)?))
            }
            (op @ ("click" | "right_click" | "double_click" | "move"), Some(slot), [target]) => {
                let ([x, y], _) = self.locate(slot, target, false)?;
                format!("{op} {x} {y}")
            }
            ("drag", Some(slot), [from, to]) => {
                let ([x, y], _) = self.locate(slot, from, false)?;
                let ([u, v], _) = self.locate(slot, to, false)?;
                format!("drag {x} {y} {u} {v}")
            }
            ("scroll", Some(slot), [direction] | [_, direction]) if matches!(*direction, "up" | "down") => {
                let target = if args.len() == 1 { "center" } else { args[0] };
                let ([x, y], _) = self.locate(slot, target, true)?;
                let dy = if *direction == "down" { 5 } else { -5 };
                format!("scroll {x} {y} 0 {dy}")
            }
            _ => return Err("invalid action".into()),
        };
        lines.push(plan::parse(&raw)?);
        Ok(Plan { lines, keyboard, click })
    }
}

struct Pending {
    id: String,
    call: String,
    stage: Stage,
}
enum Stage {
    Resolving(Receiver<Result<Plan, String>>),
    Confirm {
        plan: Plan,
        until: Instant,
        summary: String,
    },
    Refresh {
        until: Instant,
    },
}

pub struct Options {
    pub drive: bool,
    pub mic: bool,
    pub chunk_ms: usize,
    pub gap_s: f64,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            drive: false,
            mic: false,
            chunk_ms: 350,
            gap_s: 0.35,
        }
    }
}

#[derive(PartialEq)]
enum CancelSource {
    User,
    Engine,
    Mic,
}

pub struct Coordinator<D: DesktopBackend> {
    pub desktop: D,
    pub events: Events,
    pub interrupts: Arc<Interrupts>,
    drive: bool,
    audio: Audio,
    engine: Arc<dyn Engine>,
    grounder: Arc<dyn Grounder>,
    frames: Frames,
    state: DesktopState,
    displays: Vec<DisplayInfo>,
    summary: String,
    last_sync: Option<Instant>,
    pending: Option<Pending>,
    queued: std::collections::VecDeque<(Action, DesktopState)>,
    reasoning: bool,
    seq: u64,
    barrier: f64,
}
impl<D: DesktopBackend> Coordinator<D> {
    pub fn new(
        desktop: D,
        engine: Arc<dyn Engine>,
        grounder: Arc<dyn Grounder>,
        events: Events,
        interrupts: Arc<Interrupts>,
        opt: Options,
    ) -> Self {
        let displays = desktop.displays();
        Self {
            desktop,
            engine,
            grounder,
            events,
            interrupts,
            drive: opt.drive,
            audio: Audio::new(opt.chunk_ms, opt.mic),
            frames: Frames::new(opt.gap_s),
            state: DesktopState::default(),
            displays,
            summary: String::new(),
            last_sync: None,
            pending: None,
            queued: Default::default(),
            reasoning: false,
            seq: 0,
            barrier: 0.,
        }
    }
    pub fn start(&mut self) -> Result<(), String> {
        self.events.emit(json!({"event":"live","mode":if self.drive{"drive"}else{"preview"},"provider":"omni:qwen3-omni-30b-a3b","mic":self.audio.active,"displays":self.displays,"session_start_ms":ts_ms()}));
        self.tick()
    }
    pub fn busy(&self) -> bool {
        self.reasoning || self.pending.is_some()
    }
    pub fn mic(&self) -> bool {
        self.audio.active
    }
    pub fn waiting(&self) -> bool {
        matches!(self.pending.as_ref().map(|p| &p.stage), Some(Stage::Confirm { .. }))
    }
    pub fn sync(&mut self) -> Result<(), String> {
        self.state = self.desktop.state()?;
        self.last_sync = Some(Instant::now());
        let next = Windows {
            state: &self.state,
            displays: &self.displays,
        }
        .summary();
        if next != self.summary && !(self.summary.is_empty() && self.state.visible_windows.is_empty()) {
            self.engine.send(json!({"op":"state","text":next}))?;
            self.summary = next;
        }
        Ok(())
    }
    pub fn pcm(&mut self, pcm: &[u8], rate: u32, captured: f64) -> Result<(), String> {
        if self.interrupts.cancelled() || captured <= self.barrier || !self.audio.active {
            return Ok(());
        }
        self.events
            .telemetry(json!({"event":"audio","captured_ms":captured,"rate":rate,"samples":pcm.len()/2}));
        self.audio.push(pcm, rate, &*self.engine)
    }
    fn activity(&mut self, active: bool, interrupted: bool) {
        self.reasoning = active;
        self.events.activity("agent", active, interrupted)
    }
    fn clear_confirmation(&self) {
        self.events.emit(json!({"event":"confirmation","request":null}))
    }
    fn cancel(&mut self, source: CancelSource) -> Result<(), String> {
        if source == CancelSource::Engine && !self.busy() {
            return Ok(());
        }
        let busy = self.busy();
        self.barrier = ts_ms();
        self.audio.reset(self.audio.active);
        if self.waiting() {
            self.clear_confirmation()
        }
        if let Some(p) = self.pending.take() {
            self.events
                .emit(json!({"event":"omni_result","call":p.call,"ok":false,"error":"cancelled"}));
        }
        for (action, _) in self.queued.drain(..) {
            self.events
                .emit(json!({"event":"omni_result","call":action.call,"ok":false,"error":"cancelled"}));
        }
        if self.drive
            && let Some(input) = self.desktop.input()
        {
            input.release_all()?
        }
        self.engine.send(json!({"op":"cancel"}))?;
        self.events.activity("user", false, false);
        if busy || source == CancelSource::User {
            self.activity(false, true)
        }
        Ok(())
    }
    pub fn command(&mut self, line: &str) -> Result<(), String> {
        let original = line;
        let line = line.trim();
        match line {
            "/stop" => self.cancel(CancelSource::User),
            "/quit" => {
                self.interrupts.stop.store(true, Ordering::Release);
                Ok(())
            }
            "/mic on" | "/mic off" => {
                let active = line == "/mic on";
                self.cancel(CancelSource::Mic)?;
                self.audio.reset(active);
                self.events.emit(json!({"event":"mic","active":active}));
                Ok(())
            }
            "" => Ok(()),
            _ if line.starts_with("/approve ") || line.starts_with("/deny ") => {
                let (op, id) = line.split_once(' ').unwrap();
                self.answer(id.trim(), op == "/approve")
            }
            _ if line.starts_with('/') => {
                self.events.reject("unknown command");
                Ok(())
            }
            _ => {
                if self.interrupts.cancelled() {
                    return Ok(());
                }
                self.engine.send(json!({"op":"text","text":original}))?;
                self.events.emit(json!({"event":"user","text":original}));
                self.activity(true, false);
                Ok(())
            }
        }
    }

    pub fn engine_event(&mut self, v: Value) -> Result<(), String> {
        let text = v["text"].as_str().unwrap_or("").trim();
        match v["event"].as_str().unwrap_or("") {
            "error" => return Err(v["message"].as_str().unwrap_or("Omni error").into()),
            "media_in" | "ingest_done" | "first_token" => self.events.telemetry(v),
            _ if v["ts_ms"].as_f64().is_some_and(|at| at <= self.barrier) => {}
            "action" if v["op"] == "cancel" => self.cancel(CancelSource::Engine)?,
            _ if self.interrupts.cancelled() => {}
            "heard" if self.audio.active && !text.is_empty() => {
                self.events.telemetry(v.clone());
                self.events.emit(json!({"event":"user","text":text,"final":v["final"]}));
            }
            "listening" => self
                .events
                .activity("user", self.audio.active && v["active"] == true, false),
            "reasoning" => self.activity(true, false),
            "partial" | "agent" => self.events.emit(v),
            "action" if v["op"] == "idle" => {
                if self.reasoning && self.pending.is_none() {
                    self.activity(false, false)
                }
            }
            "action" => {
                let mut a = match serde_json::from_value::<Action>(v) {
                    Ok(a) => a,
                    Err(e) => return self.failed("invalid action", &e.to_string()),
                };
                a.op.make_ascii_lowercase();
                if a.op == "say" && a.args.len() == 1 {
                    self.events
                        .emit(json!({"event":"omni_action","call":"say","line":"say"}));
                    self.events.emit(json!({"event":"agent","text":a.args[0]}));
                    self.events
                        .emit(json!({"event":"omni_result","call":"say","ok":true,"error":null}));
                    if self.pending.is_none() {
                        self.activity(false, false)
                    }
                    return Ok(());
                }
                if a.call.is_empty() {
                    a.call = format!(
                        "{}({})",
                        a.op,
                        a.args.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", ")
                    )
                }
                self.sync()?;
                let line = a.line(&Windows {
                    state: &self.state,
                    displays: &self.displays,
                });
                self.events
                    .emit(json!({"event":"omni_action","call":a.call,"line":line}));
                if self.pending.is_some() {
                    self.queued.push_back((a, self.state.clone()));
                } else {
                    self.begin(a, self.state.clone())
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn begin(&mut self, a: Action, state: DesktopState) {
        let call = a.call.clone();
        self.seq += 1;
        let snapshot = Snapshot {
            state,
            displays: self.displays.clone(),
            grounder: self.grounder.clone(),
            frame: self
                .frames
                .latest
                .values()
                .find(|f| Some(f.slot()) == a.display.as_deref())
                .cloned(),
        };
        let (send, recv) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(snapshot.resolve(a));
        });
        self.pending = Some(Pending {
            id: format!("omni-{}", self.seq),
            call,
            stage: Stage::Resolving(recv),
        });
        self.activity(true, false);
    }
    fn finish(&mut self, call: &str, error: Option<&str>) -> Result<(), String> {
        self.events
            .emit(json!({"event":"omni_result","call":call,"ok":error.is_none(),"error":error}));
        let status = if error.is_none() { "done" } else { "failed" };
        let note = format!("[{status}] {call} {}", error.unwrap_or(""));
        let note = note
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect::<String>();
        self.engine.send(json!({"op":"note","text":note}))?;
        if self.pending.is_none() {
            if let Some((action, state)) = self.queued.pop_front() {
                self.begin(action, state)
            } else {
                self.activity(false, false)
            }
        }
        Ok(())
    }
    fn failed(&mut self, call: &str, error: &str) -> Result<(), String> {
        self.events.reject(error);
        self.finish(call, Some(error))
    }
    fn authorize(&self, plan: &Plan) -> Result<Option<String>, String> {
        if let Some(pt) = plan.click {
            safety::hit(&self.state, pt, plan.keyboard.as_ref().map(|k| k.handle.as_str()))?;
        }
        let mut prompt = None;
        for c in &plan.lines {
            if let Some(summary) = safety::check(c, plan.keyboard.as_ref(), &self.state)? {
                prompt = Some(summary)
            }
        }
        Ok(prompt)
    }
    fn ready(&mut self, id: String, call: String, plan: Plan) -> Result<(), String> {
        self.sync()?;
        match self.authorize(&plan) {
            Err(e) => self.failed(&call, &e),
            Ok(Some(summary)) if self.drive => {
                self.events
                    .emit(json!({"event":"confirmation","request":{"confirm_id":id,"summary":summary,"timeout_s":60}}));
                self.pending = Some(Pending {
                    id,
                    call,
                    stage: Stage::Confirm {
                        plan,
                        until: Instant::now() + Duration::from_secs(60),
                        summary,
                    },
                });
                Ok(())
            }
            _ => self.execute(id, call, plan),
        }
    }
    fn answer(&mut self, id: &str, allow: bool) -> Result<(), String> {
        if self.interrupts.cancelled() || !self.waiting() || self.pending.as_ref().is_none_or(|p| p.id != id) {
            self.events.reject("Confirmation expired or cancelled");
            return Ok(());
        }
        let Pending {
            call,
            id,
            stage: Stage::Confirm { plan, until, summary },
        } = self.pending.take().unwrap()
        else {
            unreachable!()
        };
        self.clear_confirmation();
        if Instant::now() >= until {
            return self.failed(&call, "confirmation expired");
        }
        if !allow {
            return self.failed(&call, "not confirmed");
        }
        self.sync()?;
        if self.authorize(&plan) != Ok(Some(summary)) {
            return self.failed(&call, "confirmation target changed");
        }
        self.execute(id, call, plan)
    }
    fn perform(&mut self, cmd: &Command, keyboard: Option<&KeyboardTarget>) -> Result<Value, String> {
        let [ox, oy] = origin(&self.displays);
        let [w, h] = [0, 1].map(|i| {
            self.displays
                .iter()
                .map(|d| {
                    let r = d.rect(&self.displays);
                    r[i] + r[i + 2]
                })
                .max()
                .unwrap_or(0)
        });
        let map = Mapping {
            region: [ox as f64, oy as f64, w as f64, h as f64],
            frame: [w as u32, h as u32],
        };
        let verb = cmd.verb.as_str();
        let events = if matches!(verb, "open" | "close") {
            vec![]
        } else {
            plan::plan(cmd, &map)?
        };
        if !self.drive {
            let planned = if events.is_empty() {
                vec![cmd.raw.clone()]
            } else {
                events.iter().map(ToString::to_string).collect()
            };
            return Ok(json!({"planned":planned}));
        }
        let input = self.desktop.input().ok_or("no Drive seat")?;
        if self.interrupts.cancelled() {
            return Err("cancelled".into());
        }
        let via = match verb {
            "close" => {
                input.close_window(
                    cmd.args["text"]
                        .as_str()
                        .and_then(|t| t.strip_prefix("window "))
                        .ok_or("invalid handle")?,
                )?;
                "close"
            }
            "open" => {
                input.open(cmd.args["text"].as_str().ok_or("missing app")?)?;
                "open"
            }
            _ => {
                if matches!(verb, "type" | "press") {
                    input.prepare_keyboard(keyboard.ok_or("keyboard target unbound")?)?;
                }
                if self.interrupts.cancelled() {
                    return Err("cancelled".into());
                }
                input.post(&events)?
            }
        };
        Ok(json!({"via":via}))
    }
    fn execute(&mut self, id: String, call: String, plan: Plan) -> Result<(), String> {
        for cmd in &plan.lines {
            self.events
                .telemetry(json!({"event":"action_dispatch","cmd_id":id,"verb":cmd.verb}));
            let result = self.perform(cmd, plan.keyboard.as_ref());
            let err = result.as_ref().err().cloned();
            self.events.emit(json!({"event":"action","result":{"cmd_id":id,"ok":result.is_ok(),"error":err,"observed":result.ok()},"completed_ms":ts_ms()}));
            if self.interrupts.cancelled() {
                self.pending = Some(Pending {
                    id,
                    call,
                    stage: Stage::Refresh { until: Instant::now() },
                });
                return Ok(());
            }
            if let Some(e) = err {
                return self.failed(&call, &e);
            }
        }
        if self.drive && plan.lines.last().is_some_and(|c| c.verb != "type") {
            self.frames.expedite();
            self.pending = Some(Pending {
                id,
                call,
                stage: Stage::Refresh {
                    until: Instant::now() + Duration::from_millis(220),
                },
            });
            Ok(())
        } else {
            self.finish(&call, None)
        }
    }
    pub fn tick(&mut self) -> Result<(), String> {
        let busy = self
            .pending
            .as_ref()
            .is_some_and(|p| matches!(p.stage, Stage::Resolving(_)));
        if self.drive
            && let Some(input) = self.desktop.input()
        {
            match input.poll_user(busy)? {
                Decision::KillAll => {
                    self.interrupts.stop.store(true, Ordering::Release);
                    return Ok(());
                }
                Decision::Interrupt => self.cancel(CancelSource::User)?,
                Decision::Ignore => {}
            }
        }
        if self.interrupts.cancelled() {
            return Ok(());
        }
        if self
            .last_sync
            .is_none_or(|last| last.elapsed() >= Duration::from_millis(75))
        {
            self.sync()?
        }
        for frame in self.desktop.frames()? {
            self.events
                .telemetry(json!({"event":"frame","display":frame.slot(),"seq":frame.seq,"captured_ms":frame.ts_ms}));
            self.frames.observe(frame);
        }
        let sent = self.frames.flush(ts_ms(), |m| self.engine.send(m))?;
        if self.interrupts.cancelled() {
            return Ok(());
        }
        let Some(p) = self.pending.take() else { return Ok(()) };
        match &p.stage {
            Stage::Resolving(rx) => match rx.try_recv() {
                Ok(Ok(plan)) => self.ready(p.id, p.call, plan)?,
                Ok(Err(e)) => self.failed(&p.call, &e)?,
                Err(TryRecvError::Disconnected) => self.failed(&p.call, "resolver stopped")?,
                Err(TryRecvError::Empty) => self.pending = Some(p),
            },
            Stage::Confirm { until, .. } if Instant::now() >= *until => {
                self.clear_confirmation();
                self.failed(&p.call, "confirmation expired")?;
            }
            Stage::Refresh { until } if sent || Instant::now() >= *until => {
                self.sync()?;
                self.finish(&p.call, None)?;
            }
            _ => self.pending = Some(p),
        }
        Ok(())
    }
}
impl<D: DesktopBackend> Drop for Coordinator<D> {
    fn drop(&mut self) {
        if self.drive
            && let Some(input) = self.desktop.input()
        {
            let _ = input.release_all();
        }
    }
}
