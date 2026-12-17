use crate::types::*;
use regex::Regex;
use std::sync::LazyLock;

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];
const ROLES: &[(&str, &[&str])] = &[
    ("brave", &["brave-browser"]),
    ("brave-browser", &["brave"]),
    (
        "browser",
        &["brave", "brave-browser", "firefox", "chromium", "google-chrome", "zen"],
    ),
    (
        "terminal",
        &[
            "kitty",
            "alacritty",
            "foot",
            "konsole",
            "org.kde.konsole",
            "wezterm",
            "com.mitchellh.ghostty",
        ],
    ),
    ("paint", &["kolourpaint"]),
    ("video", &["mpv", "vlc"]),
    ("player", &["mpv", "vlc"]),
];
fn alias(s: &str) -> &'static [&'static str] {
    ROLES.iter().find(|r| r.0 == s).map_or(&[], |r| r.1)
}
fn known(s: &str) -> bool {
    ROLES.iter().any(|&(role, names)| role == s || names.contains(&s))
}
fn norm(s: &str) -> String {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
fn tidy(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(64)
        .collect()
}
fn strip(s: &str) -> &str {
    s.trim().trim_end_matches(['.', ',', ';', ':', '!', '?', ' '])
}

static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(?:on|in)(?: the)? (upper|lower|top|bottom) (?:monitor|display|screen)|sul(?:lo)? (?:monitor|schermo) (superiore|inferiore)|(upper|lower)(?: (?:monitor|display|screen))?)$").unwrap()
});
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:(?:on|in)(?: the)? )?(upper|lower)(?: (?:monitor|display|screen))?|(top|bottom) (?:monitor|display|screen)|(?:sul(?:lo)? )?(?:monitor|schermo) (superiore|inferiore))(?: |$)").unwrap()
});
static CLAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:in|of)\s+(?:the\s+)?").unwrap());
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bon\s+(?:the\s+)?(left|right|top|bottom)$").unwrap());

pub fn is_handle(s: &str) -> bool {
    let hex = s
        .strip_prefix("0x")
        .filter(|h| !h.is_empty())
        .or_else(|| (s.len() == 16).then_some(s));
    hex.is_some_and(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn matches_name(w: &VisibleWindow, q: &str) -> bool {
    if q.is_empty() {
        return false;
    }
    let mut names = vec![w.app.to_lowercase(), w.class.to_lowercase()];
    for i in 0..2 {
        if let Some((_, last)) = names[i].rsplit_once('.') {
            names.push(last.to_owned());
        }
    }
    let mut app_only = true;
    for term in q
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '.' | '-'))
        .map(|s| s.trim_matches(['.', '-']))
        .filter(|s| !s.is_empty())
    {
        if known(term) {
            if !names.iter().any(|n| n == term || alias(term).contains(&n.as_str())) {
                return false;
            }
        } else {
            app_only = false
        }
    }
    if app_only && !norm(q).is_empty() {
        return true;
    }
    let normalized = norm(q);
    names.push(w.title.to_lowercase());
    names.iter().any(|n| {
        n == q || (q.chars().count() >= 2 && n.contains(q)) || (normalized.len() >= 2 && norm(n).contains(&normalized))
    })
}

pub fn window_clause(desc: &str) -> Option<&str> {
    let desc = strip(desc);
    if let Some(m) = CLAUSE.find(desc) {
        let s = strip(&desc[m.end()..]);
        let lower = s.to_lowercase();
        if is_handle(&lower)
            || lower.split_whitespace().any(known)
            || norm(&lower).split_whitespace().any(|t| {
                known(t) || SIDES.contains(&t) || matches!(t, "window" | "monitor" | "display" | "screen" | "schermo")
            })
        {
            return Some(s);
        }
    }
    if let Some(m) = TRAILING.captures(desc) {
        return m.get(1).map(|s| s.as_str());
    }
    let first = desc.split_whitespace().next()?;
    known(&first.to_lowercase()).then_some(first)
}

pub fn sides(w: &VisibleWindow, windows: &[VisibleWindow]) -> Vec<&'static str> {
    let peers: Vec<_> = windows
        .iter()
        .filter(|v| v.display == w.display)
        .map(|v| v.bounds)
        .collect();
    if peers.len() < 2 || peers.iter().any(|b| b[2] <= 0 || b[3] <= 0) {
        return vec![];
    }
    let mut sides = vec![];
    for (i, lo, hi) in [(0, "left", "right"), (1, "top", "bottom")] {
        let before = peers.iter().any(|b| b[i].saturating_add(b[i + 2]) <= w.bounds[i]);
        let after = peers
            .iter()
            .any(|b| w.bounds[i].saturating_add(w.bounds[i + 2]) <= b[i]);
        if before != after {
            sides.push(if before { hi } else { lo })
        }
    }
    sides
}

#[derive(Debug, PartialEq)]
pub enum MatchError {
    Missing(String),
    Ambiguous(String),
}
impl std::fmt::Display for MatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(s) => write!(f, "No visible window matches {s:?}"),
            Self::Ambiguous(s) => write!(f, "Ambiguous window {s:?}"),
        }
    }
}
impl From<MatchError> for String {
    fn from(e: MatchError) -> String {
        e.to_string()
    }
}

fn unique<'a>(mut hits: impl Iterator<Item = &'a VisibleWindow>, q: &str) -> Result<&'a VisibleWindow, MatchError> {
    let w = hits.next().ok_or_else(|| MatchError::Missing(q.into()))?;
    if w.handle.is_empty() || hits.next().is_some() {
        return Err(MatchError::Ambiguous(q.into()));
    }
    Ok(w)
}

pub struct Windows<'a> {
    pub state: &'a DesktopState,
    pub displays: &'a [DisplayInfo],
}
impl<'a> Windows<'a> {
    fn slot(&self, w: &VisibleWindow) -> Option<&'static str> {
        self.displays
            .iter()
            .find(|d| d.id == w.display)
            .map(|d| d.slot(self.displays))
    }
    pub fn candidates(&self, slot: Option<&str>) -> Vec<&'a VisibleWindow> {
        self.state
            .visible_windows
            .iter()
            .filter(|w| slot.is_none() || self.slot(w) == slot)
            .collect()
    }
    pub fn focused(&self) -> Result<&'a VisibleWindow, MatchError> {
        unique(
            self.state.visible_windows.iter().filter(|w| w.focused),
            "focused window",
        )
    }
    pub fn monitor_window(&self, slot: &str) -> Result<&'a VisibleWindow, MatchError> {
        let v = self.candidates(Some(slot));
        let focused = v.iter().any(|w| w.focused);
        unique(v.into_iter().filter(|w| !focused || w.focused), slot)
    }
    pub fn visible_target(&self, target: &str, slot: Option<&str>) -> Result<&'a VisibleWindow, MatchError> {
        let mut v = self.candidates(slot);
        let clean = target.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        let mut q = strip(&clean);
        let mut qualified = false;
        for pattern in [&*SUFFIX, &*PREFIX] {
            if let Some(m) = pattern.captures(q) {
                let label = match m.iter().skip(1).flatten().next().unwrap().as_str() {
                    "upper" | "top" | "superiore" => "upper",
                    _ => "lower",
                };
                v.retain(|w| self.slot(w) == Some(label));
                let span = m.get(0).unwrap();
                q = if span.start() == 0 {
                    &q[span.end()..]
                } else {
                    &q[..span.start()]
                }
                .trim();
                qualified = true;
            }
        }
        q = q.strip_prefix("the ").unwrap_or(q);
        if qualified && matches!(q, "" | "window") {
            return unique(v.into_iter(), target);
        }
        let handle = q.strip_prefix("window ").unwrap_or(q);
        if handle != q || is_handle(handle) || v.iter().any(|w| w.handle == handle) {
            return unique(v.into_iter().filter(|w| w.handle == handle), target);
        }
        q = q.strip_suffix(" window").unwrap_or(q);
        let mut words = q.split_whitespace().collect::<Vec<_>>();
        let side = if words.first().is_some_and(|t| SIDES.contains(t)) {
            Some(words.remove(0))
        } else if words.last().is_some_and(|t| SIDES.contains(t)) {
            let side = words.pop();
            if words.ends_with(&["on", "the"]) {
                words.truncate(words.len() - 2)
            } else if words.last() == Some(&"on") {
                words.pop();
            }
            side
        } else {
            None
        };
        let wanted = words.join(" ");
        q = wanted.strip_prefix("the ").unwrap_or(&wanted);
        q = q.strip_suffix(" window").unwrap_or(q).trim();
        if let Some(side) = side {
            v.retain(|w| sides(w, &self.state.visible_windows).contains(&side));
            if q.is_empty() {
                return unique(v.into_iter(), target);
            }
        }
        unique(
            v.into_iter().filter(|w| {
                if matches!(q, "focused" | "current") {
                    w.focused
                } else {
                    matches_name(w, q)
                }
            }),
            target,
        )
    }
    pub fn target_window(&self, desc: &str, slot: &str, strict: bool) -> Result<Option<&'a VisibleWindow>, MatchError> {
        let Some(q) = window_clause(desc) else { return Ok(None) };
        match self.visible_target(q, Some(slot)) {
            Err(_) if !strict => Ok(None),
            result => result.map(Some),
        }
    }
    pub fn focus(&self, target: &str) -> Result<String, MatchError> {
        let q = strip(target).to_lowercase();
        if let Some(name) = q.strip_prefix("workspace ") {
            let space = self.state.workspaces.iter().find(|w| w.name.to_lowercase() == name);
            return Ok(format!(
                "workspace {}",
                space.map_or_else(|| strip(target).split_once(' ').unwrap().1, |s| &s.name)
            ));
        }
        if matches!(q.as_str(), "upper" | "lower") {
            return Ok(format!("window {}", self.monitor_window(&q)?.handle));
        }
        match self.visible_target(target, None) {
            Ok(w) => return Ok(format!("window {}", w.handle)),
            Err(e @ MatchError::Ambiguous(_)) => return Err(e),
            Err(e)
                if PREFIX.is_match(&q)
                    || SUFFIX.is_match(&q)
                    || q.starts_with("window ")
                    || is_handle(&q)
                    || q.split_whitespace().filter(|term| known(term)).count() > 1
                    || q.split_whitespace().any(|w| SIDES.contains(&w)) =>
            {
                return Err(e);
            }
            _ => {}
        }
        for exact in [true, false] {
            let mut candidates = self
                .state
                .workspaces
                .iter()
                .flat_map(|w| &w.windows)
                .filter(|(app, _)| {
                    let app = app.to_lowercase();
                    if exact {
                        q == app
                    } else {
                        q.len() >= 2 && app.contains(&q)
                    }
                });
            if let Some((_, handle)) = candidates.next() {
                if handle.is_empty() || candidates.next().is_some() {
                    return Err(MatchError::Ambiguous(target.into()));
                }
                return Ok(format!("window {handle}"));
            }
        }
        for app in &self.state.applications {
            if [&app.id, &app.name, &app.class]
                .into_iter()
                .chain(&app.defaults)
                .any(|s| s.to_lowercase() == q)
            {
                return Ok(app.id.clone());
            }
        }
        let mut apps = self.state.applications.iter().filter(|a| {
            q.len() >= 2
                && [&a.id, &a.name, &a.class, &a.generic]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&q))
        });
        if let Some(a) = apps.next()
            && apps.next().is_none()
        {
            return Ok(a.id.clone());
        }
        Ok(target.to_owned())
    }
    pub fn summary(&self) -> String {
        let mut parts = vec![];
        for w in &self.state.visible_windows {
            let slot = self
                .slot(w)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("display {}", w.display));
            let (app, title) = (tidy(&w.app), tidy(&w.title));
            let label = match (app.is_empty(), title.is_empty()) {
                (true, true) => "unnamed".into(),
                (true, false) => title,
                (false, false) if app.to_lowercase() != title.to_lowercase() => format!("{app} ({title})"),
                _ => app,
            };
            let mut fields = vec![format!("{slot}: {label}"), format!("handle={}", w.handle)];
            fields.extend(sides(w, &self.state.visible_windows).into_iter().map(str::to_owned));
            let [x, y, width, height] = w.bounds;
            if width > 0 && height > 0 {
                fields.push(format!("xywh={x},{y},{width},{height}"))
            }
            if w.focused {
                fields.push("(focused)".into())
            }
            parts.push(fields.join(" "));
        }
        if parts.is_empty() {
            "[windows] none".into()
        } else {
            format!("[windows] {}", parts.join(" | "))
        }
    }
}
