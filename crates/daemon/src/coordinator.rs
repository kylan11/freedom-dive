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
    omni::{Engine, Request, Requests},
    safety::{self, Decision, PointerTarget},
    targets::{Intent, Windows, is_handle, scroll_window_clause, self_launch_request, typing_context, window_clause},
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

#[derive(Deserialize)]
struct Action {
    op: String,
    #[serde(default)]
    args: Vec<String>,
    display: Option<String>,
    #[serde(default)]
    call: String,
    #[serde(skip)]
    request: Option<Request>,
}

impl Action {
    fn line(&self, windows: &Windows<'_>) -> String {
        let slot = self.display.as_deref();
        let reference = |s: &str| {
            let desc = slot.map_or_else(|| s.to_owned(), |d| format!("[{d}] {s}"));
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
    pointers: Vec<PointerTarget>,
}

struct Snapshot {
    state: DesktopState,
    displays: Vec<DisplayInfo>,
    frame: Option<(RawDisplayFrame, Vec<VisibleWindow>)>,
    grounder: Arc<dyn Grounder>,
}
impl Snapshot {
    fn windows(&self) -> Windows<'_> {
        Windows {
            state: &self.state,
            displays: &self.displays,
        }
    }
    fn locate(
        &self,
        slot: &str,
        desc: &str,
        scroll: bool,
        intent: &Intent<'_>,
        request: Option<&Request>,
    ) -> Result<PointerTarget, String> {
        let windows = self.windows();
        let display = self
            .displays
            .iter()
            .find(|d| d.slot(&self.displays) == slot)
            .ok_or("missing requested display")?;
        let rect = display.rect(&self.displays);
        let center = |[x, y, w, h]: Rect| [x.saturating_add(w / 2), y.saturating_add(h / 2)];
        let capture = |point, named| {
            if !contains(rect, point) {
                return Err("point outside requested display".into());
            }
            PointerTarget::capture(&self.state, point, display.id, named)
        };
        if desc == "center" {
            return capture(center(intent.window.map_or(rect, |w| w.bounds)), intent.window);
        }
        let handle = desc.strip_prefix("window ").unwrap_or(desc);
        let explicit = is_handle(handle) || self.state.visible_windows.iter().any(|w| w.handle == handle);
        let direct = if explicit || (scroll && window_clause(desc).is_some()) {
            let resolved = match windows.visible_target(desc, Some(slot)) {
                Ok(w) => Ok(w),
                Err(_) if scroll => match scroll_window_clause(desc) {
                    Some(clause) => windows.visible_target(clause, Some(slot)),
                    None => windows.visible_target(desc, Some(slot)),
                },
                Err(e) => Err(e),
            };
            Some(resolved?)
        } else if scroll {
            match windows.visible_target(desc, Some(slot)) {
                Ok(w) => Some(w),
                Err(e) if request.is_some_and(|r| !r.text.to_lowercase().contains(&desc.to_lowercase())) => {
                    return Err(e.into());
                }
                Err(_) => None,
            }
        } else {
            None
        };
        if let Some(w) = direct {
            intent.check(w)?;
            return capture(center(w.bounds), Some(w));
        }
        let named = windows.target_window(desc, slot, true)?;
        if let Some(w) = named {
            intent.check(w)?;
        }
        let named = named.or(intent.window);
        let region = named.map(|w| w.bounds);
        let (frame, captured) = self
            .frame
            .as_ref()
            .filter(|(f, _)| f.display_id == display.id && f.rect == rect)
            .ok_or("no current frame for display")?;
        let pt = self
            .grounder
            .locate(frame, desc, region)?
            .ok_or_else(|| format!("could not locate {desc:?}"))?;
        let target = capture(pt, named)?;
        target.recheck(captured)?;
        Ok(target)
    }

    fn resolve(&self, a: Action) -> Result<Plan, String> {
        let slot = a.display.as_deref();
        if a.args.iter().any(String::is_empty) {
            return Err("invalid arguments".into());
        }
        let windows = self.windows();
        let mut keyboard = None;
        let mut pointers = vec![];
        let mut lines = vec![];
        let args = a.args.iter().map(String::as_str).collect::<Vec<_>>();
        let request = a.request.as_ref();
        if request.is_some_and(|r| self_launch_request(&r.text)) {
            return Err("refusing to launch Freedom Dive".into());
        }
        let typing = matches!(a.op.as_str(), "type" | "write");
        let mut destination = None;
        let intent = if let Some(r) = request.filter(|_| a.op != "focus") {
            if typing && let Some(text) = args.last() {
                windows.intent(&typing_context(&r.text, text)?, slot)?
            } else if a.op == "drag"
                && let Some((from, to)) = r.text.split_once(" to ")
            {
                destination = Some(windows.intent(to, slot)?);
                windows.intent(from, slot)?
            } else {
                windows.intent(&r.text, slot)?
            }
        } else {
            Intent::default()
        };
        let mut locate = |slot: &str, desc: &str, scroll, requested: &Intent<'_>| {
            let target = self.locate(slot, desc, scroll, requested, request)?;
            let p = target.point;
            pointers.push(target);
            Ok::<_, String>(p)
        };
        let key_target = |w: &VisibleWindow, activate| KeyboardTarget {
            handle: w.handle.clone(),
            activate,
        };
        let bare = request.is_some() && !intent.targeted() && !intent.field;
        let raw = match (a.op.as_str(), slot, args.as_slice()) {
            ("type" | "write", None, [text]) | ("type" | "write", Some(_), [_, text]) if bare => {
                let w = windows.focused().map_err(|_| "no focused window for bare typing")?;
                if request.and_then(|r| r.focus.as_deref()) != Some(&w.handle) {
                    return Err("keyboard focus changed".into());
                }
                keyboard = Some(key_target(w, false));
                format!("type {}", quote(text))
            }
            ("type" | "write", None, [text]) => {
                let w = windows.focused()?;
                intent.check(w)?;
                if intent
                    .display
                    .is_some_and(|s| windows.monitor_window(s).ok() != Some(w))
                    || intent.field
                {
                    return Err("missing requested field or window".into());
                }
                keyboard = Some(key_target(w, false));
                format!("type {}", quote(text))
            }
            ("type" | "write", Some(slot), [desc, text]) => {
                if windows.candidates(Some(slot)).is_empty() {
                    return Err(format!("No visible window on {slot}"));
                }
                let p = locate(slot, desc, false, &intent)?;
                keyboard = Some(pointers[0].keyboard()?);
                lines.push(plan::parse(&format!("click {} {}", p[0], p[1]))?);
                format!("type {}", quote(text))
            }
            ("press" | "key" | "hotkey" | "keypress", slot, [keys]) => {
                let w = if let Some(w) = intent.window {
                    w
                } else if let Some(slot) = slot.or(intent.display) {
                    windows.monitor_window(slot)?
                } else {
                    windows.focused()?
                };
                if bare && w.focused && request.and_then(|r| r.focus.as_deref()) != Some(&w.handle) {
                    return Err("keyboard focus changed".into());
                }
                keyboard = Some(key_target(w, !w.focused && intent.targeted()));
                format!("press {keys}")
            }
            ("close", slot, [target]) => {
                let w = windows.visible_target(target, slot.or(intent.display))?;
                intent.check(w)?;
                format!("close {}", quote(&format!("window {}", w.handle)))
            }
            ("focus", None, [target]) if !target.trim().is_empty() => {
                let requested = request.map(|r| windows.intent(&r.text, None)).transpose()?;
                let slot_hint = requested.as_ref().and_then(|i| i.display);
                let name = windows.focus_on(target, slot_hint)?;
                if let Some(r) = request {
                    if let Some(req) = requested.as_ref().filter(|i| i.targeted()) {
                        let handle = name.strip_prefix("window ").ok_or("missing requested window")?;
                        req.check(windows.visible_target(handle, req.display)?)?;
                    } else if let Some((verb, wanted)) = r.text.trim().split_once(char::is_whitespace)
                        && matches!(verb.to_ascii_lowercase().as_str(), "focus" | "open" | "launch")
                        && windows.focus_on(wanted, slot_hint)? != name
                    {
                        return Err("action does not match requested window".into());
                    }
                }
                format!("open {}", quote(&name))
            }
            (op @ ("click" | "right_click" | "double_click" | "move"), Some(slot), [target]) => {
                let [x, y] = locate(slot, target, false, &intent)?;
                format!("{op} {x} {y}")
            }
            ("drag", Some(slot), [from, to]) => {
                let [x, y] = locate(slot, from, false, &intent)?;
                let [u, v] = locate(slot, to, false, destination.as_ref().unwrap_or(&intent))?;
                format!("drag {x} {y} {u} {v}")
            }
            ("scroll", Some(slot), [direction] | [_, direction]) if matches!(*direction, "up" | "down") => {
                let target = if args.len() == 1 { "center" } else { args[0] };
                let [x, y] = locate(slot, target, true, &intent)?;
                let dy = if *direction == "down" { 5 } else { -5 };
                format!("scroll {x} {y} 0 {dy}")
            }
            _ => return Err("invalid action".into()),
        };
        lines.push(plan::parse(&raw)?);
        Ok(Plan {
            lines,
            keyboard,
            pointers,
        })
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
    queued: std::collections::VecDeque<(Action, Snapshot)>,
    requests: Requests,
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
            requests: Requests::default(),
            reasoning: false,
            seq: 0,
            barrier: 0.,
        }
    }
    pub fn start(&mut self) -> Result<(), String> {
        display_slots(&self.displays)?;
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
        if self
            .state
            .visible_windows
            .iter()
            .any(|w| !self.displays.iter().any(|d| d.id == w.display))
        {
            return Err("window refers to an unknown display".into());
        }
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
    fn focused_handle(&self) -> Option<String> {
        Windows {
            state: &self.state,
            displays: &self.displays,
        }
        .focused()
        .ok()
        .map(|w| w.handle.clone())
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
        self.requests = Requests::default();
        self.audio.reset(self.audio.active);
        if self.waiting() {
            self.clear_confirmation()
        }
        if let Some(p) = self.pending.take() {
            self.events
                .emit(json!({"event":"omni_result","call":p.call,"ok":false,"cancelled":true}));
        }
        for (action, _) in self.queued.drain(..) {
            self.events
                .emit(json!({"event":"omni_result","call":action.call,"ok":false,"cancelled":true}));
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
                self.sync()?;
                self.engine.send(json!({"op":"text","text":original}))?;
                self.requests.submit(original, self.focused_handle());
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
                if v["final"] != false {
                    self.requests.heard(text);
                }
                self.events.telemetry(v.clone());
                self.events.emit(json!({"event":"user","text":text,"final":v["final"]}));
            }
            "listening" => self
                .events
                .activity("user", self.audio.active && v["active"] == true, false),
            "reasoning" => self.activity(true, false),
            "partial" | "agent" => self.events.emit(v),
            "action" if v["op"] == "idle" => {
                if self.requests.take(&v, None).is_some_and(|r| r.typed) {
                    self.events.reject("No matching action for request");
                }
                if self.reasoning && self.pending.is_none() {
                    self.activity(false, false)
                }
            }
            "action" => {
                self.sync()?;
                let request = self.requests.take(&v, self.focused_handle());
                if request.is_none() && !v["source"].is_null() && v["op"] != "say" {
                    return self.failed("unbound action", "missing original request");
                }
                let mut a = match serde_json::from_value::<Action>(v) {
                    Ok(a) => a,
                    Err(e) => return self.failed("invalid action", &e.to_string()),
                };
                a.request = request;
                a.op.make_ascii_lowercase();
                if let Some(slot) = &a.display
                    && !self.displays.iter().any(|d| d.slot(&self.displays) == slot)
                {
                    return self.failed(&a.call, &format!("display {slot:?} is not in this session"));
                }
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
                let line = a.line(&Windows {
                    state: &self.state,
                    displays: &self.displays,
                });
                self.events
                    .emit(json!({"event":"omni_action","call":a.call,"line":line}));
                let snapshot = Snapshot {
                    state: self.state.clone(),
                    displays: self.displays.clone(),
                    grounder: self.grounder.clone(),
                    frame: self
                        .frames
                        .latest
                        .values()
                        .find(|(f, _)| Some(f.slot()) == a.display.as_deref())
                        .cloned(),
                };
                if self.pending.is_some() {
                    self.queued.push_back((a, snapshot));
                } else {
                    self.begin(a, snapshot)
                }
            }
            _ => {}
        }
        Ok(())
    }
    fn begin(&mut self, a: Action, snapshot: Snapshot) {
        let call = a.call.clone();
        self.seq += 1;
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
            if let Some((action, snapshot)) = self.queued.pop_front() {
                self.begin(action, snapshot)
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
    fn perform(&mut self, cmd: &Command, plan: &Plan) -> Result<Value, String> {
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
        if matches!(verb, "click" | "double" | "move" | "drag" | "scroll") {
            let current = self.desktop.state()?;
            for pointer in &plan.pointers {
                pointer.recheck(&current.visible_windows)?;
            }
        }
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
                    input.prepare_keyboard(plan.keyboard.as_ref().ok_or("keyboard target unbound")?)?;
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
            let result = self.perform(cmd, &plan);
            if self.interrupts.cancelled() {
                self.pending = Some(Pending {
                    id,
                    call,
                    stage: Stage::Refresh { until: Instant::now() },
                });
                return Ok(());
            }
            let err = result.as_ref().err().cloned();
            self.events.emit(json!({"event":"action","result":{"cmd_id":id,"ok":result.is_ok(),"error":err,"observed":result.ok()},"completed_ms":ts_ms()}));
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
        let frames = self.desktop.frames()?;
        if !frames.is_empty()
            || self
                .last_sync
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(75))
        {
            self.sync()?
        }
        for frame in frames {
            if !self.displays.iter().any(|d| {
                d.id == frame.display_id
                    && d.slot(&self.displays) == frame.slot()
                    && d.rect(&self.displays) == frame.rect
            }) {
                return Err("frame does not match the session display layout".into());
            }
            self.events
                .telemetry(json!({"event":"frame","display":frame.slot(),"seq":frame.seq,"captured_ms":frame.ts_ms}));
            self.frames.observe(frame, &self.state.visible_windows);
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
