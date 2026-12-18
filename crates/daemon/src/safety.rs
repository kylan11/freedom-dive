use crate::{hyprland::plan, types::*};
use freedom_dive_gate::{Action, Command, Platform, Rules};
use freedom_dive_lines::commands::Command as Line;

pub fn close_label(w: &VisibleWindow) -> String {
    let clean = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(80)
            .collect::<String>()
    };
    let app = clean(if w.app.is_empty() { &w.class } else { &w.app });
    let title = clean(&w.title);
    let name = if app.is_empty() && title.is_empty() {
        "window".to_string()
    } else if app.is_empty() {
        title
    } else if title.is_empty() || app.to_lowercase() == title.to_lowercase() {
        app
    } else {
        format!("{app} {title}")
    };
    format!("Close {name} on display {} ({})?", w.display, w.handle)
}

pub(crate) struct PointerTarget {
    pub point: Point,
    window: Option<(String, u32, Rect)>,
    named: bool,
}

fn occupant(windows: &[VisibleWindow], p: Point) -> Result<Option<&VisibleWindow>, &'static str> {
    let mut hits = windows.iter().filter(|w| contains(w.bounds, p));
    let Some(w) = hits.next() else { return Ok(None) };
    if w.handle.is_empty() || hits.next().is_some() || windows.iter().filter(|v| v.handle == w.handle).count() != 1 {
        return Err("ambiguous window under target");
    }
    Ok(Some(w))
}

impl PointerTarget {
    pub fn capture(
        state: &DesktopState,
        point: Point,
        display: u32,
        named: Option<&VisibleWindow>,
    ) -> Result<Self, String> {
        if state.protected_rects.iter().any(|&r| contains(r, point)) {
            return Err("protected surface".into());
        }
        let hit = occupant(&state.visible_windows, point)?;
        if hit.is_none_or(|w| w.display != display) || named.is_some_and(|w| Some(w) != hit) {
            return Err("point outside target window".into());
        }
        Ok(Self {
            point,
            window: hit.map(|w| (w.handle.clone(), w.display, w.bounds)),
            named: named.is_some(),
        })
    }

    pub fn handle(&self) -> Option<&str> {
        self.window.as_ref().map(|(h, _, _)| h.as_str())
    }
    pub fn keyboard(&self) -> Result<KeyboardTarget, String> {
        let (handle, ..) = self
            .window
            .as_ref()
            .ok_or("click outside visible windows; refusing to type")?;
        Ok(KeyboardTarget {
            handle: handle.clone(),
            activate: false,
        })
    }

    pub fn recheck(&self, windows: &[VisibleWindow], protected: &[Rect]) -> Result<(), String> {
        if protected.iter().any(|&r| contains(r, self.point)) {
            return Err("protected surface".into());
        }
        let error = if self.named {
            "target window moved during grounding"
        } else {
            "window under target moved during grounding"
        };
        let hit = occupant(windows, self.point).map_err(|_| error)?;
        if hit.map(|w| (&w.handle, w.display, w.bounds)) != self.window.as_ref().map(|(h, d, b)| (h, *d, *b)) {
            return Err(error.into());
        }
        Ok(())
    }
}

pub fn check(cmd: &Line, keyboard: Option<&KeyboardTarget>, state: &DesktopState) -> Result<Option<String>, String> {
    let mut gate = Command {
        verb: cmd.verb.clone(),
        text: cmd.args.get("text").and_then(|v| v.as_str()).map(str::to_owned),
        ..Default::default()
    };
    match cmd.verb.as_str() {
        "type" | "press" => {
            let Some(target) = keyboard else {
                return Err("keyboard target unbound; refusing keyboard input".into());
            };
            if target.handle.is_empty()
                || state
                    .visible_windows
                    .iter()
                    .filter(|w| w.handle == target.handle)
                    .count()
                    != 1
            {
                return Err("target window is no longer unique and visible".into());
            }
            if cmd.verb == "press" {
                gate.keys = Some(
                    plan::keys(cmd)?
                        .iter()
                        .map(|k| freedom_dive_lines::keys::normalize_key(k, true).unwrap_or_else(|| k.clone()))
                        .collect(),
                )
            }
        }
        "click" | "double" | "move" | "scroll" | "drag" | "open" | "close" => {}
        _ => return Err("unsupported action".into()),
    }
    let rules = Rules::new(Platform::Linux);
    if let Some(v) = rules.rule_check(&gate, &[]) {
        match v.action {
            Action::Deny => return Err(v.reason),
            Action::Confirm if cmd.verb == "close" => {
                let handle = gate
                    .text
                    .as_deref()
                    .and_then(|s| s.strip_prefix("window "))
                    .ok_or("missing close target")?;
                let mut visible = state.visible_windows.iter().filter(|w| w.handle == handle);
                let window = visible.next().ok_or("target window is no longer visible")?;
                if visible.next().is_some() {
                    return Err("ambiguous close target".into());
                }
                return Ok(Some(close_label(window)));
            }
            Action::Confirm => return Ok(Some(format!("Allow {}?", v.reason))),
            Action::Allow => {}
        }
    }
    Ok(None)
}
pub const EVENT_TAG: i64 = 0x05C7_D1FE;

#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    window_s: f64,
    last_escape: Option<f64>,
    reason: Option<String>,
}

impl KillSwitch {
    pub fn new() -> Self {
        KillSwitch {
            window_s: 1.0,
            last_escape: None,
            reason: None,
        }
    }
    pub fn stopped(&self) -> bool {
        self.reason.is_some()
    }
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
    /// Returns true when this Esc is the second within the window.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if let Some(last) = self.last_escape
            && t - last >= 0.0
            && t - last <= self.window_s
        {
            self.trigger("Esc pressed twice");
            self.last_escape = None;
            return true;
        }
        self.last_escape = Some(t);
        false
    }
    pub fn trigger(&mut self, why: &str) {
        if self.reason.is_none() {
            self.reason = Some(why.to_string());
        }
    }
    pub fn reset(&mut self) {
        self.reason = None;
        self.last_escape = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEventKind {
    KeyDown {
        escape: bool,
    },
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove,
    /// A backend saw the pointer leave its commanded position during input.
    PointerTakeover,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserEvent {
    pub kind: UserEventKind,
    /// The tag the OS reports for the event (`EVENT_TAG` for agent input).
    pub tag: i64,
    pub t: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    /// The user took over: NACK pending commands, release held input.
    Interrupt,
    /// Esc twice: stop everything, end Live, release everything.
    KillAll,
}

#[derive(Debug, Clone, Default)]
pub struct InputArbiter {
    pub kill: KillSwitch,
    moves: Vec<f64>,
}

impl InputArbiter {
    pub fn new() -> Self {
        InputArbiter {
            kill: KillSwitch::new(),
            moves: Vec::new(),
        }
    }
    pub fn observe(&mut self, e: UserEvent, agent_busy: bool) -> Decision {
        if e.tag == EVENT_TAG {
            return Decision::Ignore;
        }
        if let UserEventKind::KeyDown { escape: true } = e.kind {
            if self.kill.on_escape(e.t) {
                return Decision::KillAll;
            }
            return if agent_busy {
                Decision::Interrupt
            } else {
                Decision::Ignore
            };
        }
        if !agent_busy {
            return Decision::Ignore;
        }
        match e.kind {
            UserEventKind::KeyDown { .. }
            | UserEventKind::MouseDown
            | UserEventKind::Scroll
            | UserEventKind::PointerTakeover => Decision::Interrupt,
            UserEventKind::MouseMove => {
                self.moves.retain(|t| e.t - t <= 0.25);
                self.moves.push(e.t);
                if self.moves.len() >= 3 {
                    Decision::Interrupt
                } else {
                    Decision::Ignore
                }
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(escape: bool, t: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::KeyDown { escape },
            tag: 0,
            t,
        }
    }

    #[test]
    fn escape_twice_within_a_second_kills() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(key(true, 0.0), false), Decision::Ignore);
        assert_eq!(a.observe(key(true, 1.5), false), Decision::Ignore); // too slow: starts again
        assert_eq!(a.observe(key(true, 2.2), true), Decision::KillAll);
        assert!(a.kill.stopped());
    }

    #[test]
    fn agent_input_is_ignored_and_user_input_interrupts() {
        let mut a = InputArbiter::new();
        let ours = UserEvent {
            kind: UserEventKind::MouseDown,
            tag: EVENT_TAG,
            t: 0.0,
        };
        assert_eq!(a.observe(ours, true), Decision::Ignore);
        assert_eq!(
            a.observe(
                UserEvent {
                    kind: UserEventKind::MouseDown,
                    tag: 0,
                    t: 0.1
                },
                true
            ),
            Decision::Interrupt
        );
        assert_eq!(a.observe(key(false, 0.2), false), Decision::Ignore);
        let mv = |t| UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
        };
        assert_eq!(a.observe(mv(1.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.1), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.2), true), Decision::Interrupt);
    }
}
