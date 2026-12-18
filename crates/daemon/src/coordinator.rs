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
    grounder::{Deadline, Grounder},
    hyprland::{
        DesktopBackend,
        plan::{self, Mapping},
    },
    media::Frames,
    omni::{Engine, Request, Requests, Turn},
    safety::{self, Decision, PointerTarget},
    targets::{self, Intent, Windows, is_handle, self_launch_request},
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
    fn line(&self, args: &[&str]) -> String {
        let slot = self.display.as_deref();
        let reference = |s: &str| {
            let desc = slot.map_or_else(|| s.to_owned(), |d| format!("[{d}] {s}"));
            format!("@{}", quote(&desc))
        };
        match (self.op.as_str(), args) {
            (op @ ("click" | "move"), [desc]) => format!("{op} {}", reference(desc)),
            ("double_click", [desc]) => format!("double {}", reference(desc)),
            ("right_click", [desc]) => format!("click {} right", reference(desc)),
            ("drag", [from, to]) => format!("drag {} {}", reference(from), reference(to)),
            ("press" | "key" | "hotkey" | "keypress", [keys]) => format!("press {keys}"),
            _ => self.call.clone(),
        }
    }
}

struct Plan {
    description: String,
    frame: Option<RawDisplayFrame>,
    submitted_frame: Option<RawDisplayFrame>,
    focus: Option<String>,
    close_tab: bool,
    until: Instant,
    lines: Vec<Command>,
    keyboard: Option<KeyboardTarget>,
    pointers: Vec<PointerTarget>,
}

struct Snapshot {
    deadline: Deadline,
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
    fn locate(&self, slot: &str, desc: &str, request: &str, intent: &Intent<'_>) -> Result<PointerTarget, String> {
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
        if explicit {
            let w = windows.visible_target(desc, Some(slot))?;
            intent.check(w)?;
            if intent.window.is_none() && !request.split_whitespace().any(|token| token == handle) {
                return Err("unrequested window center".into());
            }
            return capture(center(w.bounds), Some(w));
        }
        let named = windows.target_window(desc, slot, true)?;
        if let Some(w) = named {
            intent.check(w)?;
        }
        let named = named.or(intent.window);
        let focused = windows.monitor_window(slot).ok().filter(|w| w.focused);
        let mut search_window = intent.window.or(focused).or(named);
        if search_window.is_none()
            && crate::grounder::browser_role(request).is_some()
            && windows.candidates(Some(slot)).into_iter().any(targets::is_browser)
        {
            search_window = Some(windows.visible_target("browser", Some(slot))?);
        }
        let (frame, captured) = self
            .frame
            .as_ref()
            .filter(|(f, _)| f.display_id == display.id && f.rect == rect)
            .ok_or("no current frame for display")?;
        let pt = self
            .grounder
            .locate(frame, desc, request, search_window, &self.deadline)
            .point(desc)?;
        let target = capture(pt, named)?;
        target.recheck(captured, &frame.protected_rects)?;
        if search_window.is_some_and(|w| target.handle() != Some(&w.handle)) {
            return Err("point outside search window".into());
        }
        Ok(target)
    }

    fn resolve(self, a: Action) -> Result<Plan, String> {
        if Instant::now() >= self.deadline.until {
            return Err("request expired".into());
        }
        let slot = a.display.as_deref();
        if a.args.iter().any(String::is_empty) {
            return Err("invalid arguments".into());
        }
        let windows = self.windows();
        let mut keyboard = None;
        let mut close_tab = false;
        let mut pointers = vec![];
        let mut lines = vec![];
        let r = a.request.as_ref().ok_or("missing original request")?;
        if self_launch_request(&r.text) {
            return Err("refusing to launch Freedom Dive".into());
        }
        let mut args = a.args.iter().map(String::as_str).collect::<Vec<_>>();
        let literal;
        let field_context;
        let mut visual = r.text.as_str();
        let mut destination = None;
        let mut description = None;
        let mut intent = match (a.op.as_str(), args.as_slice()) {
            ("type" | "write", [.., text]) => {
                let (context, original) = targets::dictation(&r.text, text)?;
                literal = original;
                *args.last_mut().unwrap() = &literal;
                field_context = context;
                visual = &field_context;
                windows.intent(visual, slot)?
            }
            ("press" | "key" | "hotkey" | "keypress", [keys]) => {
                let context = targets::key_context(&r.text, keys)?;
                let intent = windows.intent(&context, slot)?;
                if !context.is_empty() && !intent.targeted() {
                    return Err("missing requested keyboard target".into());
                }
                intent
            }
            ("drag", [from, to]) => {
                let (first, last) = targets::drag_parts(&r.text)?;
                if *from == "center" || *to == "center" {
                    return Err("drag requires two distinct controls".into());
                }
                visual = first;
                destination = Some((last, windows.intent(last, slot)?));
                windows.intent(first, slot)?
            }
            ("scroll", [.., direction]) => {
                let context = targets::scroll_context(&r.text, direction)?;
                let mut i = windows.intent(&context, slot)?;
                if !matches!(context.as_str(), "" | "here" | "qui" | "the page" | "la pagina") {
                    let mut name = context.as_str();
                    for prefix in ["in ", "on ", "the ", "nel ", "nella "] {
                        name = name.strip_prefix(prefix).unwrap_or(name);
                    }
                    let name = name.strip_suffix(" content").unwrap_or(name);
                    if !targets::monitor_only(name) {
                        let recipient = windows.visible_target(name, i.display)?;
                        i.check(recipient)?;
                        i.window = Some(recipient);
                    }
                }
                i
            }
            ("focus", _) => Intent::default(),
            ("close", [_]) => {
                let object = targets::close_object(&r.text)?;
                let wanted = object.as_str();
                let mut i = windows.intent(wanted, slot)?;
                let recipient = if matches!(wanted, "this window" | "the window" | "questa finestra") {
                    windows.focused()?
                } else {
                    windows.visible_target(wanted, i.display)?
                };
                i.check(recipient)?;
                i.window = Some(recipient);
                i
            }
            (op @ ("click" | "double_click" | "right_click" | "move"), [desc]) => {
                if let Some(arrow) = targets::visual_request(&r.text, op, desc)? {
                    args[0] = arrow;
                }
                windows.intent(&r.text, slot)?
            }
            _ => return Err("invalid action".into()),
        };
        let mut locate = |slot: &str, desc: &str, request: &str, requested: &Intent<'_>| {
            let target = self.locate(slot, desc, request, requested)?;
            let p = target.point;
            pointers.push(target);
            Ok::<_, String>(p)
        };
        let key_target = |w: &VisibleWindow, activate| KeyboardTarget {
            handle: w.handle.clone(),
            activate,
        };
        let bare = !intent.targeted() && !intent.field;
        let raw = match (a.op.as_str(), slot, args.as_slice()) {
            ("type" | "write", None, [text]) | ("type" | "write", Some(_), [_, text]) if bare => {
                let w = windows.focused().map_err(|_| "no focused window for bare typing")?;
                if r.focus.as_deref() != Some(&w.handle) {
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
                if *desc == "center" || is_handle(desc.strip_prefix("window ").unwrap_or(desc)) {
                    return Err("missing requested field".into());
                }
                if !intent.targeted()
                    && r.focus.is_some()
                    && windows.focused().ok().map(|w| w.handle.as_str()) != r.focus.as_deref()
                {
                    return Err("initial focus changed".into());
                }
                let p = locate(slot, desc, visual, &intent)?;
                keyboard = Some(pointers[0].keyboard()?);
                lines.push(plan::parse(&format!("click {} {}", p[0], p[1]))?);
                format!("type {}", quote(text))
            }
            ("press" | "key" | "hotkey" | "keypress", _, [keys]) => {
                let w = if let Some(w) = intent.window {
                    w
                } else if let Some(slot) = intent.display {
                    windows.monitor_window(slot)?
                } else {
                    windows.focused()?
                };
                if bare && r.focus.as_deref() != Some(&w.handle) {
                    return Err("keyboard focus changed".into());
                }
                close_tab = bare && w.focused && targets::is_browser(w) && targets::closes_tab(&r.text);
                keyboard = Some(key_target(w, !w.focused && intent.targeted()));
                format!("press {keys}")
            }
            ("close", slot, [target]) => {
                let w = windows.visible_target(target, slot.or(intent.display))?;
                intent.check(w)?;
                format!("close {}", quote(&format!("window {}", w.handle)))
            }
            ("focus", None, [target]) if !target.trim().is_empty() => {
                let wanted = targets::focus_object(&r.text)?;
                let q = target.to_lowercase();
                if targets::self_app(&wanted) || targets::self_app(&q) {
                    return Err("refusing to launch Freedom Dive".into());
                }
                let monitor = matches!(q.as_str(), "upper" | "lower" | "left" | "right" | "primary");
                if monitor && wanted != q {
                    return Err("monitor switch not requested".into());
                }
                let requested = windows.focus_on(&wanted, None);
                let name = if monitor {
                    format!("window {}", windows.monitor_window(&q)?.handle)
                } else if wanted == q {
                    windows.focus(target)?
                } else {
                    let req = windows.intent(&wanted, None)?;
                    let name = windows.focus_on(target, req.display)?;
                    if let Some(w) = req.window {
                        if name.strip_prefix("window ") != Some(&w.handle) {
                            return Err("wrong requested window".into());
                        }
                    } else if let Some(d) = req.display {
                        if name.strip_prefix("window ") != Some(&windows.monitor_window(d)?.handle) {
                            return Err("wrong monitor".into());
                        }
                    } else if requested? != name {
                        return Err("action does not match requested window".into());
                    }
                    name
                };
                if !name.starts_with("window ")
                    && !name.starts_with("workspace ")
                    && !self.state.applications.iter().any(|app| app.id == name)
                {
                    if !targets::visual_fallback(&q) || !targets::visual_fallback(&wanted) || wanted != q {
                        return Err("no matching window or installed app".into());
                    }
                    let w = windows.focused()?;
                    if r.focus.as_deref() != Some(&w.handle) {
                        return Err("focus changed".into());
                    }
                    let display = self
                        .displays
                        .iter()
                        .find(|d| d.id == w.display)
                        .ok_or("missing display")?;
                    intent.window = Some(w);
                    let [x, y] = locate(display.slot(&self.displays), target, visual, &intent)?;
                    description = Some(format!(
                        "click @{}",
                        quote(&format!("[{}] {target}", display.slot(&self.displays)))
                    ));
                    format!("click {x} {y}")
                } else {
                    if let Some(space) = name.strip_prefix("workspace ")
                        && !self.state.workspaces.iter().any(|w| w.name == space)
                        && !space.parse::<u32>().is_ok_and(|n| (1..=20).contains(&n))
                    {
                        return Err("unknown workspace".into());
                    }
                    format!("open {}", quote(&name))
                }
            }
            (op @ ("click" | "right_click" | "double_click" | "move"), Some(slot), [target]) => {
                let [x, y] = locate(slot, target, visual, &intent)?;
                match op {
                    "right_click" => format!("click {x} {y} right"),
                    "double_click" => format!("double {x} {y}"),
                    _ => format!("{op} {x} {y}"),
                }
            }
            ("drag", Some(slot), [from, to]) => {
                let [x, y] = locate(slot, from, visual, &intent)?;
                let (last, end) = destination.as_ref().ok_or("missing drag destination")?;
                let [u, v] = locate(slot, to, last, end)?;
                plan::guard_path([x, y], [u, v], &self.state.protected_rects)?;
                format!("drag {x} {y} {u} {v}")
            }
            ("scroll", Some(slot), [direction] | [_, direction]) if matches!(*direction, "up" | "down") => {
                let w = if let Some(w) = intent.window {
                    w
                } else if let Some(d) = intent.display {
                    windows.monitor_window(d)?
                } else if let Some(handle) = r.focus.as_deref() {
                    let w = windows.focused()?;
                    if w.handle != handle {
                        return Err("scroll focus changed".into());
                    }
                    w
                } else {
                    let candidates = windows.candidates(Some(slot));
                    if candidates.len() != 1 || self.state.visible_windows.iter().any(|w| w.focused) {
                        return Err("no unique scroll recipient".into());
                    }
                    candidates[0]
                };
                let display = self
                    .displays
                    .iter()
                    .find(|d| d.id == w.display)
                    .ok_or("missing display")?;
                let [left, top, width, height] =
                    intersection(w.bounds, display.rect(&self.displays)).ok_or("invisible scroll recipient")?;
                let [x, y] = [left + width / 2, top + height / 2];
                pointers.push(PointerTarget::capture(&self.state, [x, y], w.display, Some(w))?);
                let dy = if *direction == "down" { 5 } else { -5 };
                description = Some(format!(
                    "scroll @{} 0 {dy}",
                    quote(&format!("[{}] window {}", display.slot(&self.displays), w.handle))
                ));
                format!("scroll {x} {y} 0 {dy}")
            }
            _ => return Err("invalid action".into()),
        };
        let description = description.unwrap_or_else(|| match a.op.as_str() {
            "type" | "write" if pointers.is_empty() => raw.clone(),
            "type" | "write" => format!("click @{}; {raw}", quote(&format!("[{}] {}", slot.unwrap(), args[0]))),
            "focus" | "close" => raw.clone(),
            _ => a.line(&args),
        });
        let focus = if !intent.targeted() && (a.op == "scroll" || keyboard.is_some())
            || (a.op == "focus" && !pointers.is_empty())
        {
            r.focus.clone()
        } else {
            None
        };
        let frame = if pointers.is_empty() || a.op == "scroll" {
            None
        } else {
            self.frame.map(|(frame, _)| frame)
        };
        let submitted_frame = frame
            .as_ref()
            .and_then(|used| r.frames.iter().find(|f| f.display_id == used.display_id).cloned());
        lines.push(plan::parse(&raw)?);
        Ok(Plan {
            description,
            frame,
            submitted_frame,
            focus,
            close_tab,
            until: self.deadline.until,
            lines,
            keyboard,
            pointers,
        })
    }
}

struct Call {
    name: String,
    turn: Turn,
    success: &'static str,
}
struct Pending {
    id: String,
    call: Call,
    stage: Stage,
}
enum Stage {
    Resolving(Receiver<Result<Plan, String>>),
    Confirm {
        plan: Box<Plan>,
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
    editing: bool,
    cancelled: Arc<AtomicBool>,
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
            editing: false,
            cancelled: Arc::default(),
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
        self.audio.active && !self.editing && !self.waiting()
    }
    pub fn waiting(&self) -> bool {
        matches!(self.pending.as_ref().map(|p| &p.stage), Some(Stage::Confirm { .. }))
    }
    pub fn sync(&mut self) -> Result<(), String> {
        let previous = std::mem::take(&mut self.state.visible_windows);
        self.state = self.desktop.state()?;
        self.state.protected_rects = self.frames.protect(&self.state.protected_rects);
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
        if next != self.summary && !self.state.visible_windows.is_empty() || previous != self.state.visible_windows {
            self.engine
                .send(json!({"op":"state","text":next,"windows":self.state.visible_windows}))?;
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
    fn current_frames(&self) -> Vec<RawDisplayFrame> {
        self.frames.latest.values().map(|(f, _)| f.clone()).collect()
    }
    pub fn pcm(&mut self, pcm: &[u8], rate: u32, captured: f64) -> Result<(), String> {
        if self.interrupts.cancelled() || captured <= self.barrier || !self.mic() {
            return Ok(());
        }
        self.events
            .telemetry(json!({"event":"audio","captured_ms":captured,"rate":rate,"samples":pcm.len()/2}));
        let focus = self.focused_handle();
        self.audio.push(pcm, rate, &*self.engine, &mut self.requests, focus)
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
        self.requests.reset();
        self.cancelled.store(true, Ordering::Release);
        self.cancelled = Arc::default();
        self.audio.reset(self.audio.active);
        if self.waiting() {
            self.clear_confirmation()
        }
        if let Some(p) = self.pending.take() {
            self.events
                .emit(json!({"event":"omni_result","call":p.call.name,"turn_id":p.call.turn.turn_id,"epoch":p.call.turn.epoch,"ok":false,"cancelled":true}));
        }
        for (action, _) in self.queued.drain(..) {
            let turn = action.request.as_ref().unwrap().turn;
            self.events
                .emit(json!({"event":"omni_result","call":action.call,"turn_id":turn.turn_id,"epoch":turn.epoch,"ok":false,"cancelled":true}));
        }
        if self.drive
            && let Some(input) = self.desktop.input()
        {
            input.release_all()?
        }
        self.engine
            .send(json!({"op":"cancel","epoch":self.requests.epoch,"turn_id":0,"source":"control"}))?;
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
            "/edit on" => {
                if self.busy() {
                    self.cancel(CancelSource::User)?
                }
                self.editing = true;
                self.audio.reset(self.audio.active);
                Ok(())
            }
            "/edit off" => {
                self.sync()?;
                self.barrier = ts_ms();
                self.editing = false;
                Ok(())
            }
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
            _ if line.starts_with('/') && !line.starts_with("/text ") => {
                self.events.reject("unknown command");
                Ok(())
            }
            _ => {
                if self.interrupts.cancelled() {
                    return Ok(());
                }
                self.sync()?;
                let original = original.strip_prefix("/text ").unwrap_or(original);
                if self.editing || self.queued.len() >= 8 {
                    self.events.reject("input unavailable");
                    return Ok(());
                }
                let turn = match self
                    .requests
                    .submit(Some(original), self.focused_handle(), self.current_frames())
                {
                    Ok(turn) => turn,
                    Err(e) => {
                        self.events.reject(&e);
                        return Ok(());
                    }
                };
                self.engine.send(
                    json!({"op":"text","text":original,"turn_id":turn.turn_id,"epoch":turn.epoch,"source":"text"}),
                )?;
                self.events.emit(
                    json!({"event":"user","text":original,"source":"text","turn_id":turn.turn_id,"epoch":turn.epoch}),
                );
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
            _ if self.requests.bind(&v).is_none() => {
                if v["event"] == "action" && v["op"] != "idle" {
                    self.events
                        .telemetry(json!({"event":"unbound","turn_id":v["turn_id"],"epoch":v["epoch"]}));
                }
            }
            "action" if v["op"] == "cancel" => {
                if self.requests.take(&v).is_some() {
                    self.cancel(CancelSource::Engine)?
                }
            }
            _ if self.interrupts.cancelled() || self.editing => {}
            "heard" if self.audio.active && v["source"] == "media" && !text.is_empty() => {
                let frames = self.current_frames();
                let r = self.requests.bind(&v).unwrap();
                if r.frames.is_empty() {
                    r.frames = frames;
                }
                if !r.text.is_empty() {
                    return Ok(());
                }
                if v["final"] == true {
                    r.text = text.into();
                }
                if !self.mic() {
                    return Ok(());
                }
                self.events.telemetry(v.clone());
                self.events
                    .emit(json!({"event":"user","text":text,"final":v["final"],"source":"media",
                    "epoch":v["epoch"],"turn_id":v["turn_id"]}));
            }
            "listening" => {
                let active = self.mic() && v["active"] == true;
                if active {
                    let frames = self.current_frames();
                    if let Some(r) = self.requests.bind(&v)
                        && r.frames.is_empty()
                    {
                        r.frames = frames;
                    }
                }
                self.events.activity("user", active, false);
            }
            "reasoning" => self.activity(true, false),
            "partial" | "agent" => self.events.emit(v),
            "action" if v["op"] == "idle" => {
                if let Some(request) = self.requests.take(&v) {
                    if request.turn.source == "text" {
                        self.events.reject("No matching action for request");
                    }
                    self.events.telemetry(json!({"event":"idle","turn":request.turn}));
                }
                if self.reasoning && self.pending.is_none() {
                    self.activity(false, false)
                }
            }
            "action" => {
                let Some(request) = self.requests.take(&v) else {
                    return Ok(());
                };
                let invalid = Call {
                    name: "invalid action".into(),
                    turn: request.turn,
                    success: "sent",
                };
                if self.queued.len() >= 8 {
                    return self.failed(&invalid, "request queue full");
                }
                self.sync()?;
                let mut a = match serde_json::from_value::<Action>(v) {
                    Ok(a) => a,
                    Err(e) => return self.failed(&invalid, &e.to_string()),
                };
                a.request = Some(request);
                a.op.make_ascii_lowercase();
                if let Some(slot) = &a.display
                    && !self.displays.iter().any(|d| d.slot(&self.displays) == slot)
                {
                    return self.failed(&invalid, &format!("display {slot:?} is not in this session"));
                }
                if a.op == "say" && a.args.len() == 1 {
                    let turn = invalid.turn;
                    self.events
                        .emit(json!({"event":"omni_action","call":"say","line":"say","turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source}));
                    self.events.emit(json!({"event":"agent","text":a.args[0],"turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source}));
                    self.events.emit(json!({"event":"omni_result","call":"say","ok":true,"status":"done","error":null,"turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source}));
                    self.engine.send(json!({"op":"note","text":"[done]","turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source}))?;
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
                self.events
                    .telemetry(json!({"event":"proposal","turn":invalid.turn,"call":a.call}));
                let snapshot = Snapshot {
                    deadline: Deadline {
                        turn_id: invalid.turn.turn_id,
                        epoch: invalid.turn.epoch,
                        until: Instant::now() + Duration::from_secs(15),
                        cancelled: self.cancelled.clone(),
                    },
                    state: self.state.clone(),
                    displays: self.displays.clone(),
                    grounder: self.grounder.clone(),
                    frame: self
                        .frames
                        .latest
                        .values()
                        .find(|(f, _)| {
                            Some(f.slot()) == a.display.as_deref()
                                || (a.op == "focus"
                                    && self
                                        .state
                                        .visible_windows
                                        .iter()
                                        .any(|w| w.focused && w.display == f.display_id))
                        })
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
        let call = Call {
            name: a.call.clone(),
            turn: a.request.as_ref().unwrap().turn,
            success: "sent",
        };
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
    fn finish(&mut self, call: &Call, error: Option<&str>) -> Result<(), String> {
        let turn = call.turn;
        let status = if error.is_some() {
            "blocked"
        } else if !self.drive {
            "preview"
        } else {
            call.success
        };
        self.events.emit(
            json!({"event":"omni_result","call":call.name,"ok":error.is_none(),"error":error,"status":status,
            "turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source}),
        );
        let note = if matches!(status, "sent" | "done") {
            "[done]"
        } else {
            "[failed]"
        };
        self.engine
            .send(json!({"op":"note","text":note,"epoch":turn.epoch,"turn_id":turn.turn_id,"source":turn.source}))?;
        if self.pending.is_none() {
            if let Some((action, snapshot)) = self.queued.pop_front() {
                self.begin(action, snapshot)
            } else {
                self.activity(false, false)
            }
        }
        Ok(())
    }
    fn failed(&mut self, call: &Call, error: &str) -> Result<(), String> {
        self.events.reject(error);
        self.finish(call, Some(error))
    }
    fn authorize(&self, plan: &Plan) -> Result<Option<String>, String> {
        let mut prompt = None;
        let confirm_all = self.desktop.requires_approval();
        for c in &plan.lines {
            if let Some(summary) = safety::check(c, plan.keyboard.as_ref(), &self.state)? {
                if self.drive
                    && !confirm_all
                    && plan.close_tab
                    && c.verb == "press"
                    && plan::keys(c)? == ["control", "w"]
                    && self
                        .state
                        .visible_windows
                        .iter()
                        .any(|w| w.focused && plan.focus.as_ref() == Some(&w.handle) && targets::is_browser(w))
                {
                    continue;
                }
                prompt = Some(summary)
            }
        }
        if confirm_all && prompt.is_none() {
            let recipient = plan
                .keyboard
                .as_ref()
                .map(|k| k.handle.as_str())
                .or_else(|| plan.pointers.first()?.handle());
            let suffix = recipient.map(|h| format!(" on {h}")).unwrap_or_default();
            prompt = Some(format!("Allow {}{suffix}?", plan.description));
        }
        Ok(prompt)
    }
    fn ready(&mut self, id: String, mut call: Call, plan: Plan) -> Result<(), String> {
        self.sync()?;
        if Instant::now() >= plan.until {
            return self.failed(&call, "request expired");
        }
        call.name.clone_from(&plan.description);
        let turn = call.turn;
        self.events.emit(
            json!({"event":"omni_action","call":call.name,"line":plan.description,"turn_id":turn.turn_id,
            "epoch":turn.epoch,"source":turn.source}),
        );
        if self.drive
            && plan.lines.iter().any(|cmd| {
                cmd.verb == "open"
                    && cmd.args["text"].as_str().is_some_and(|target| {
                        self.state
                            .visible_windows
                            .iter()
                            .any(|w| w.focused && target.strip_prefix("window ") == Some(&w.handle))
                    })
            })
        {
            call.success = "already_focused";
            return self.finish(&call, None);
        }
        if plan.lines.last().is_some_and(|c| {
            c.verb == "close"
                || c.verb == "open"
                    && c.args["text"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("window ") || t.starts_with("workspace "))
        }) {
            call.success = "done";
        }
        match self.authorize(&plan) {
            Err(e) => self.failed(&call, &e),
            Ok(Some(summary)) if self.drive => {
                self.events
                    .emit(json!({"event":"confirmation","request":{"confirm_id":id,"summary":summary,"timeout_s":60}}));
                self.pending = Some(Pending {
                    id,
                    call,
                    stage: Stage::Confirm {
                        plan: Box::new(plan),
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
        let result = if Instant::now() >= until {
            self.failed(&call, "confirmation expired")
        } else if !allow {
            self.failed(&call, "not confirmed")
        } else {
            self.sync()?;
            if Instant::now() >= until || self.authorize(&plan) != Ok(Some(summary)) {
                self.failed(&call, "confirmation target changed")
            } else {
                self.execute(id, call, *plan)
            }
        };
        self.clear_confirmation();
        result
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
            if let Some(frame) = &plan.frame {
                let latest = &self
                    .frames
                    .latest
                    .get(&frame.display_id)
                    .ok_or("waiting for a clean frame")?
                    .0;
                if let [a, b] = plan.pointers.as_slice() {
                    plan::guard_path(a.point, b.point, &frame.protected_rects)?;
                    plan::guard_path(a.point, b.point, &latest.protected_rects)?;
                }
                for pointer in &plan.pointers {
                    pointer.recheck(&current.visible_windows, &latest.protected_rects)?;
                    if !crate::media::same_region(frame, latest, pointer.point) {
                        return Err("target changed during grounding".into());
                    }
                    if let Some(submitted) = &plan.submitted_frame
                        && !crate::media::same_region(submitted, latest, pointer.point)
                    {
                        return Err("target changed since request".into());
                    }
                }
            }
            if let [a, b] = plan.pointers.as_slice() {
                plan::guard_path(a.point, b.point, &current.protected_rects)?;
                plan::guard_path(a.point, b.point, &self.state.protected_rects)?;
            }
            for pointer in &plan.pointers {
                pointer.recheck(&current.visible_windows, &current.protected_rects)?;
                pointer.recheck(&current.visible_windows, &self.state.protected_rects)?;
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
        // Focus and editable-field checks still have to run again after the click.
        if verb == "click"
            && let [_, typing] = plan.lines.as_slice()
            && typing.verb == "type"
        {
            input.check_field_click(typing.args["text"].as_str().ok_or("missing field text")?)?;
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
    fn execute(&mut self, id: String, call: Call, plan: Plan) -> Result<(), String> {
        if let Some(focus) = &plan.focus
            && self.focused_handle().as_ref() != Some(focus)
        {
            return self.failed(&call, "initial focus changed");
        }
        for cmd in &plan.lines {
            self.events
                .telemetry(json!({"event":"action_dispatch","cmd_id":id,"verb":cmd.verb,"turn_id":call.turn.turn_id,"epoch":call.turn.epoch}));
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
            self.events.emit(json!({"event":"action","turn_id":call.turn.turn_id,"epoch":call.turn.epoch,"result":{"cmd_id":id,"ok":result.is_ok(),"error":err,"observed":result.ok()},"completed_ms":ts_ms()}));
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
        let busy = self.busy() && !self.waiting();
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
