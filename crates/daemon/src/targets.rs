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
    Regex::new(r"\b(?:(?:(?:on|in)(?: the)? )?(upper|lower|top|bottom|left|right|primary|main) (?:monitor|display|screen)|sul(?:lo)? (?:monitor|schermo) (superiore|inferiore)|(upper|lower|primary))$").unwrap()
});
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:(?:on|in)(?: the)? )?(?:(upper|lower|primary)(?: (?:monitor|display|screen))?|(top|bottom|left|right|main) (?:monitor|display|screen))|(?:sul(?:lo)? )?(?:monitor|schermo) (superiore|inferiore))(?: |$)").unwrap()
});
static CLAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:in|into|of)\s+(?:the\s+)?").unwrap());
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:on|at)\s+(?:the\s+)?(left|right|top|bottom)$").unwrap());
static DICTATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:type|write|scrivi|digita)\s+(?:the (?:word|text|phrase) |la parola )?["'“‘]?"#).unwrap()
});

pub(crate) fn typing_context(request: &str, text: &str) -> Result<String, String> {
    // The literal cannot authorize a window, and a window name cannot replace the literal.
    let start = match DICTATE.find(request) {
        Some(m) => m.end(),
        None => request.find(text).ok_or("text does not match request")?,
    };
    let after = request[start..]
        .strip_prefix(text)
        .ok_or("text does not match request")?;
    if after.starts_with(char::is_alphanumeric) {
        return Err("text does not match request".into());
    }
    Ok(format!("{} {after}", &request[..start]))
}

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
            || norm(&lower)
                .split_whitespace()
                .any(|t| known(t) || matches!(t, "window" | "monitor" | "display" | "screen" | "schermo"))
            || SIDES.contains(&lower.as_str())
            || TRAILING.is_match(s)
        {
            return Some(s);
        }
    }
    let first = desc.split_whitespace().next()?;
    let lower = desc.to_lowercase();
    if lower.split_whitespace().any(known)
        && (TRAILING.is_match(desc)
            || SIDES.contains(&first.to_lowercase().as_str())
            || lower.contains(" - ")
            || SUFFIX.is_match(&lower)
            || PREFIX.is_match(&lower))
    {
        return Some(desc);
    }
    if let Some(m) = TRAILING.captures(desc) {
        return m.get(1).map(|s| s.as_str());
    }
    known(&first.to_lowercase()).then_some(first)
}

pub(crate) fn self_app(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.strip_suffix(".desktop").unwrap_or(&lower),
        "freedom-dive" | "freefall-live" | "freedom dive" | "freefall live"
    )
}

pub(crate) fn self_launch_request(text: &str) -> bool {
    let trimmed = text.trim();
    let Some((verb, rest)) = trimmed.split_once(char::is_whitespace) else {
        return false;
    };
    let verb = verb.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    if !matches!(
        verb.as_str(),
        "open" | "launch" | "start" | "run" | "focus" | "apri" | "avvia" | "lancia"
    ) {
        return false;
    }
    let mut target = rest
        .trim()
        .trim_matches(|c: char| matches!(c, '.' | ',' | '!' | '?' | '"' | '\'' | '`'))
        .trim()
        .to_ascii_lowercase();
    for prefix in ["the ", "app ", "application ", "l'", "il ", "la "] {
        if let Some(stripped) = target.strip_prefix(prefix) {
            target = stripped.trim().to_string();
        }
    }
    for suffix in [" app", " application", " window"] {
        if let Some(stripped) = target.strip_suffix(suffix) {
            target = stripped.trim().to_string();
        }
    }
    self_app(&target)
}

pub(crate) fn scroll_window_clause(desc: &str) -> Option<&str> {
    let clause = window_clause(desc)?;
    let lower_desc = desc.to_ascii_lowercase();
    let lower_clause = clause.to_ascii_lowercase();
    if lower_desc == lower_clause {
        return Some(clause);
    }
    let remainder = lower_desc.replacen(&lower_clause, "", 1);
    let generic = remainder.split_whitespace().all(|w| {
        matches!(
            w.trim_matches(|c: char| !c.is_alphanumeric()),
            "" | "content"
                | "contents"
                | "area"
                | "pane"
                | "page"
                | "view"
                | "window"
                | "body"
                | "document"
                | "screen"
                | "panel"
                | "the"
                | "in"
                | "on"
                | "of"
        )
    });
    generic.then_some(clause)
}

#[derive(Default)]
pub(crate) struct Intent<'a> {
    pub window: Option<&'a VisibleWindow>,
    pub display: Option<&'static str>,
    pub field: bool,
}

impl Intent<'_> {
    pub fn targeted(&self) -> bool {
        self.window.is_some() || self.display.is_some()
    }

    pub fn check(&self, w: &VisibleWindow) -> Result<(), String> {
        if self.window.is_some_and(|expected| expected.handle != w.handle) {
            return Err("action does not match requested window".into());
        }
        Ok(())
    }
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
    fn has_slot(&self, slot: &str) -> bool {
        self.displays.iter().any(|d| d.slot(self.displays) == slot)
    }

    pub(crate) fn intent(&self, request: &str, slot: Option<&str>) -> Result<Intent<'a>, String> {
        let lower = strip(request).to_lowercase();
        let words: Vec<_> = lower
            .split_whitespace()
            .map(|s| s.trim_matches(|c: char| !c.is_alphanumeric()))
            .collect();
        let mut intent = Intent::default();
        let mut apps = Vec::new();
        let mut side = None;
        for (i, &word) in words.iter().enumerate() {
            let next = words.get(i + 1).copied().unwrap_or_default();
            let prev = words[..i].last().copied().unwrap_or_default();
            let monitor = matches!(next, "screen" | "display" | "monitor");
            let display = match word {
                "upper" | "superiore" => Some("upper"),
                "lower" | "inferiore" => Some("lower"),
                "top" if monitor => Some("upper"),
                "bottom" if monitor => Some("lower"),
                "left" if monitor => Some("left"),
                "right" if monitor => Some("right"),
                "primary" | "main" if monitor => Some("primary"),
                _ => None,
            };
            if let Some(d) = display {
                if !self.has_slot(d) || slot.is_some_and(|s| s != d) || intent.display.is_some_and(|s| s != d) {
                    return Err("action does not match requested display".into());
                }
                intent.display = Some(d);
            } else if let Some(direction) = SIDES.into_iter().find(|s| *s == word)
                && (matches!(prev, "on" | "at")
                    || (prev == "the" && i >= 2 && matches!(words[i - 2], "on" | "at"))
                    || known(next)
                    || next == "window")
            {
                side = Some(direction);
            } else if matches!(word, "sinistra" | "destra") {
                side = Some(if word == "sinistra" { "left" } else { "right" });
            } else if word == "terminale" {
                apps.push("terminal");
            } else if known(word)
                || is_handle(word)
                || self.state.visible_windows.iter().any(|w| {
                    !word.is_empty() && (w.app.eq_ignore_ascii_case(word) || w.class.eq_ignore_ascii_case(word))
                })
            {
                apps.push(word);
            } else if !word.is_empty()
                && (next == "window"
                    || matches!(prev, "in" | "into" | "of")
                    || (prev == "the" && i >= 2 && matches!(words[i - 2], "in" | "into" | "of")))
                && self.state.applications.iter().any(|app| {
                    app.name.eq_ignore_ascii_case(word)
                        || app.class.eq_ignore_ascii_case(word)
                        || app.id.trim_end_matches(".desktop").eq_ignore_ascii_case(word)
                })
            {
                return Err(format!("No visible window matches {word:?}"));
            }
            intent.field |= matches!(word, "field" | "box" | "input" | "bar" | "campo" | "barra");
        }
        if apps.is_empty() && intent.display.is_none() && side.is_some_and(|s| self.has_slot(s)) {
            if slot.is_some() && slot != side {
                return Err("action does not match requested display".into());
            }
            intent.display = side;
        } else if let Some(side) = side {
            apps.push(side);
        }
        if !apps.is_empty() {
            intent.window =
                Some(self.resolve_target(&apps.join(" "), slot.or(intent.display), intent.display.is_some())?);
        }
        Ok(intent)
    }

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
        self.resolve_target(target, slot, false)
    }

    fn resolve_target(
        &self,
        target: &str,
        slot: Option<&str>,
        mut qualified: bool,
    ) -> Result<&'a VisibleWindow, MatchError> {
        let mut v = self.candidates(slot);
        let clean = target.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        let mut q = strip(&clean);
        for pattern in [&*SUFFIX, &*PREFIX] {
            if let Some(m) = pattern.captures(q) {
                let label = match m.iter().skip(1).flatten().next().unwrap().as_str() {
                    "upper" | "top" | "superiore" => "upper",
                    "lower" | "bottom" | "inferiore" => "lower",
                    "main" => "primary",
                    name => name,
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
            match words.as_slice() {
                [.., "on" | "at", "the"] => words.truncate(words.len() - 2),
                [.., "on" | "at"] => words.truncate(words.len() - 1),
                _ => {}
            }
            side
        } else {
            None
        };
        let wanted = words.join(" ");
        q = wanted.strip_prefix("the ").unwrap_or(&wanted);
        q = q.strip_suffix(" window").unwrap_or(q).trim();
        let matches = |w: &&VisibleWindow| match q {
            "" => side.is_some(),
            "focused" | "current" => w.focused,
            _ => matches_name(w, q),
        };
        if let Some(side) = side.filter(|s| !qualified && self.has_slot(s)) {
            // Resolve the user's direction before applying the model's choice of monitor.
            v = self.state.visible_windows.iter().filter(matches).collect();
            if v.iter().any(|w| self.slot(w) == Some(side)) {
                v.retain(|w| self.slot(w) == Some(side));
            } else if v.len() < 2 {
                return Err(MatchError::Missing(target.into()));
            }
            if v.len() > 1 {
                v.retain(|w| self.window_sides(w).contains(&side));
            }
            v.retain(|w| slot.is_none() || self.slot(w) == slot);
        } else {
            v.retain(matches);
            if let Some(side) = side {
                v.retain(|w| self.window_sides(w).contains(&side));
            }
        }
        unique(v.into_iter(), target)
    }

    fn window_sides(&self, w: &VisibleWindow) -> Vec<&'static str> {
        let peers = &self.state.visible_windows;
        if self.has_slot("upper") || peers.iter().filter(|v| v.display == w.display).count() != 1 {
            return sides(w, peers);
        }
        let Some(display) = self.displays.iter().find(|d| d.id == w.display) else {
            return vec![];
        };
        let rect = display.rect(self.displays);
        let [x, y, width, height] = w.bounds;
        if width <= 0
            || height <= 0
            || !contains(rect, [x, y])
            || !contains(rect, [x.saturating_add(width - 1), y.saturating_add(height - 1)])
        {
            return vec![];
        }
        let mut result = vec![];
        for (i, lo, hi) in [(0, "left", "right"), (1, "top", "bottom")] {
            let start = w.bounds[i] - rect[i];
            if 2 * (start + w.bounds[i + 2]) <= rect[i + 2] {
                result.push(lo);
            } else if 2 * start >= rect[i + 2] {
                result.push(hi);
            }
        }
        result
    }
    pub fn target_window(&self, desc: &str, slot: &str, strict: bool) -> Result<Option<&'a VisibleWindow>, MatchError> {
        let Some(q) = window_clause(desc) else { return Ok(None) };
        match self.visible_target(q, Some(slot)) {
            Err(_) if !strict => Ok(None),
            result => result.map(Some),
        }
    }
    pub fn focus(&self, target: &str) -> Result<String, MatchError> {
        self.focus_on(target, None)
    }
    pub fn focus_on(&self, target: &str, slot: Option<&str>) -> Result<String, MatchError> {
        let q = strip(target).to_lowercase();
        if self_app(&q) {
            return Err(MatchError::Missing(target.into()));
        }
        if let Some(name) = q.strip_prefix("workspace ") {
            let space = self.state.workspaces.iter().find(|w| w.name.to_lowercase() == name);
            return Ok(format!(
                "workspace {}",
                space.map_or_else(|| strip(target).split_once(' ').unwrap().1, |s| &s.name)
            ));
        }
        if self.has_slot(&q) {
            return Ok(format!("window {}", self.monitor_window(&q)?.handle));
        }
        if let Some(s) = slot
            && matches!(q.as_str(), "window" | "monitor" | "display" | "screen" | "schermo")
        {
            return Ok(format!("window {}", self.monitor_window(s)?.handle));
        }
        match self.visible_target(target, slot) {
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
        let launchable = self.state.applications.iter().filter(|a| !self_app(&a.id));
        for app in launchable.clone() {
            if [&app.id, &app.name, &app.class]
                .into_iter()
                .chain(&app.defaults)
                .any(|s| s.to_lowercase() == q)
            {
                return Ok(app.id.clone());
            }
        }
        let mut apps = launchable.filter(|a| {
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
            fields.extend(self.window_sides(w).into_iter().map(str::to_owned));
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
