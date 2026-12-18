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
pub(crate) fn is_browser(w: &VisibleWindow) -> bool {
    let app = if w.app.is_empty() { &w.class } else { &w.app };
    alias("browser").iter().any(|name| app.eq_ignore_ascii_case(name))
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

fn without_preamble(request: &str) -> &str {
    static PREAMBLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:please|(?:can|could|would|will)\s+you|hey|ok(?:ay)?|per\s+(?:favore|cortesia|piacere)|puoi|potresti|mi|fammi|dai|allora|ehi|gentilmente)[\s,.!?:]+)+").unwrap()
    });
    let text = request.trim();
    PREAMBLE.find(text).map_or(text, |m| &text[m.end()..])
}

pub(crate) fn command(request: &str) -> &str {
    static COURTESY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:[\s,.!?:]+(?:please|for\s+me|thanks|thank\s+you|per\s+(?:favore|cortesia|piacere)|grazie|un\s+(?:attimo|po['’]?)))+$").unwrap()
    });
    let text = strip(without_preamble(request));
    COURTESY.find(text).map_or(text, |m| strip(&text[..m.start()]))
}

static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(?:(?:on|in)(?: the)? )?(upper|lower|top|bottom|left|right|primary|main) (?:monitor|display|screen)|sul(?:lo)? (?:monitor|schermo) (superiore|inferiore)|(upper|lower|primary))$").unwrap()
});
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:(?:on|in)(?: the)? )?(?:(upper|lower|primary)(?: (?:monitor|display|screen))?|(top|bottom|left|right|main) (?:monitor|display|screen))|(?:sul(?:lo)? )?(?:monitor|schermo) (superiore|inferiore))(?: |$)").unwrap()
});
pub(crate) fn monitor_only(name: &str) -> bool {
    PREFIX.find(name).is_some_and(|m| m.end() == name.len())
}

static CLAUSE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:in|into|of)\s+(?:the\s+)?").unwrap());
static TRAILING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:on|at)\s+(?:the\s+)?(left|right|top|bottom)$").unwrap());
static DICTATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:in|into|nel|nella|sulla) .+? )?(?:type|write|scrivi|scrivere|digita|digitare)(?:\s+|:\s*)(?:(?:the (?:word|text|phrase)|la parola) )?"
).unwrap()
});
static FIELD_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:in|into) (?:the )?(?:address bar|search (?:bar|box|field)|text (?:box|field)|field)|(?:nella|nel|sulla) (?:barra(?: degli indirizzi| di ricerca)?|campo(?: di ricerca)?))[:,]?\s+"
).unwrap()
});
static DESTINATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\s+(?:in|into|on|nel|nella|sulla|sul)\s+").unwrap());

fn unquote(s: &str) -> &str {
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(inner) = s.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
            return inner;
        }
    }
    s
}

pub(crate) fn dictation(request: &str, proposal: &str) -> Result<(String, String), String> {
    // Punctuation and courtesy words can be part of the dictated literal.
    let request = without_preamble(request);
    let verb = DICTATE.find(request).ok_or("explicit dictation required")?;
    let rest = &request[verb.end()..];
    let start = verb.end() + FIELD_FIRST.find(rest).map_or(0, |m| m.end());
    let mut rest = &request[start..];
    let mut end = rest.len();
    if rest.starts_with(['"', '\'', '“', '‘']) {
        rest = command(rest);
        let closing = match rest.chars().next().unwrap() {
            '“' => '”',
            '‘' => '’',
            c => c,
        };
        end = rest.rfind(closing).filter(|&i| i > 0).ok_or("unclosed literal")? + closing.len_utf8();
        let suffix = &rest[end..];
        if !strip(suffix).is_empty() && !DESTINATION.find(suffix).is_some_and(|m| m.start() == 0) {
            return Err("unrecognized dictation suffix".into());
        }
    } else if let Some(m) = DESTINATION.find(rest) {
        end = m.start();
    } else if verb.as_str().to_lowercase().contains("word ") {
        end = rest.trim_end_matches('.').len();
    }
    let literal = unquote(&rest[..end]);
    let proposed = unquote(proposal);
    if literal.is_empty() || literal.to_lowercase() != proposed.to_lowercase() {
        return Err("text does not match request".into());
    }
    Ok((format!("{} {}", &request[..start], &rest[end..]), literal.to_owned()))
}

pub(crate) fn drag_parts(request: &str) -> Result<(&str, &str), String> {
    static DRAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:drag (?:from )?(.+?) to (.+)|(?:trascina|trascinare) (?:da )?(.+?) a (.+))$").unwrap()
    });
    let c = DRAG.captures(command(request)).ok_or("missing drag endpoints")?;
    let i = if c.get(1).is_some() { 1 } else { 3 };
    Ok((c.get(i).unwrap().as_str(), c.get(i + 1).unwrap().as_str()))
}

fn chord(value: &str) -> Option<Vec<String>> {
    use freedom_dive_lines::keys::{is_modifier, linux_combo};
    let mut keys = linux_combo(value)?;
    let (last, mods) = keys.split_last_mut()?;
    if is_modifier(last) || !mods.iter().all(|m| is_modifier(m)) {
        return None;
    }
    mods.sort();
    Some(keys)
}

fn shortcuts(intent: &str) -> &'static [&'static str] {
    match intent {
        "open a new tab"
        | "open new tab"
        | "new tab"
        | "aprire una nuova scheda"
        | "apri una nuova scheda"
        | "apri nuova scheda"
        | "nuova scheda" => &["ctrl+t"],
        "close this tab"
        | "close the tab"
        | "close tab"
        | "chiudere questa scheda"
        | "chiudere la scheda"
        | "chiudi questa scheda"
        | "chiudi la scheda"
        | "chiudi scheda" => &["ctrl+w"],
        "reopen tab"
        | "reopen closed tab"
        | "reopen the last closed tab"
        | "riapri scheda"
        | "riaprire la scheda"
        | "riapri la scheda"
        | "riapri la scheda chiusa" => &["ctrl+shift+t"],
        "refresh" | "reload" | "refresh the page" | "reload the page" | "aggiorna" | "ricarica"
        | "aggiorna la pagina" | "ricarica la pagina" => &["ctrl+r", "f5"],
        "go back" | "back" | "torna indietro" | "indietro" => &["alt+left"],
        "go forward" | "forward" | "vai avanti" | "avanti" => &["alt+right"],
        "focus address bar"
        | "focus the address bar"
        | "address bar"
        | "barra degli indirizzi"
        | "vai alla barra degli indirizzi" => &["ctrl+l"],
        "copy" | "copia" | "copiare" => &["ctrl+c"],
        "paste" | "incolla" | "incollare" => &["ctrl+v"],
        "cut" | "taglia" => &["ctrl+x"],
        "undo" | "annulla" => &["ctrl+z"],
        "redo" | "ripeti" => &["ctrl+shift+z", "ctrl+y"],
        "select all" | "seleziona tutto" => &["ctrl+a"],
        "find" | "cerca" => &["ctrl+f"],
        "next tab" | "scheda successiva" => &["ctrl+tab"],
        "previous tab" | "scheda precedente" => &["ctrl+shift+tab"],
        _ => &[],
    }
}

pub(crate) fn closes_tab(request: &str) -> bool {
    shortcuts(&command(request).to_lowercase()) == ["ctrl+w"]
}

pub(crate) fn key_context(request: &str, proposed: &str) -> Result<String, String> {
    let lower = command(request).to_lowercase();
    let end = DESTINATION.find(&lower).map_or(lower.len(), |m| m.start());
    let proposal = chord(proposed).ok_or("invalid key combination")?;
    let semantic = shortcuts(&lower[..end]);
    if !semantic.is_empty() {
        if semantic.iter().any(|key| chord(key).as_ref() == Some(&proposal)) {
            return Ok(lower[end..].to_string());
        }
        return Err("shortcut does not match request".into());
    }
    let (verb, rest) = lower[..end].split_once(' ').ok_or("missing key")?;
    if !matches!(verb, "press" | "premi" | "premere" | "hotkey" | "key" | "keypress") {
        return Err("explicit key request required".into());
    }
    let key = rest
        .trim_start_matches("the ")
        .trim_start_matches("il tasto ")
        .trim_end_matches(" key");
    let key = key
        .trim_start_matches("freccia ")
        .trim_start_matches("arrow ")
        .trim_end_matches(" arrow");
    let key = match key {
        "destra" => "right",
        "sinistra" => "left",
        "su" => "up",
        "giù" | "giu" => "down",
        "invio" => "enter",
        "spazio" | "barra spaziatrice" => "space",
        "canc" => "delete",
        k => k,
    };
    if chord(key).as_ref() != Some(&proposal) {
        return Err("key does not match request".into());
    }
    Ok(lower[end..].to_string())
}

pub(crate) fn scroll_context(request: &str, direction: &str) -> Result<String, String> {
    let lower = command(request).to_lowercase();
    static CLIPPED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:[a-z]?orr[iy]|rri|ri)\s*)?(verso (?:l['’]alto|il basso)|in (?:alto|basso))$").unwrap()
    });
    static DIRECTION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:(?:(?:in|verso)(?: (?:il|la))? )?(?:l['’])?(alto|basso)|up|down|su|giù|giu|sopra|sotto|sali|scendi)\b").unwrap()
    });
    let (verb, rest) = lower.split_once(' ').unwrap_or((&lower, ""));
    let phrase = match verb {
        "scroll" | "scrolla" | "scrollare" | "scorri" | "scorrere" => rest,
        "sali" | "scendi" => &lower,
        _ => CLIPPED
            .captures(&lower)
            .and_then(|c| c.get(1))
            .ok_or("scroll not requested")?
            .as_str(),
    };
    let mut found = false;
    for m in DIRECTION.captures_iter(phrase) {
        let d = match m.get(1).unwrap_or_else(|| m.get(0).unwrap()).as_str() {
            "up" | "su" | "alto" | "sopra" | "sali" => "up",
            _ => "down",
        };
        if d != direction {
            return Err("scroll direction does not match request".into());
        }
        found = true;
    }
    if !found {
        return Err("missing scroll direction".into());
    }
    Ok(DIRECTION
        .replace_all(phrase, "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" "))
}

pub(crate) fn close_object(request: &str) -> Result<String, String> {
    let lower = command(request).to_lowercase();
    let object = ["close ", "chiudi ", "chiudere "]
        .iter()
        .find_map(|p| lower.strip_prefix(p))
        .ok_or("close not requested")?;
    if object
        .split_whitespace()
        .any(|w| matches!(w, "tab" | "tabs" | "scheda" | "schede"))
    {
        return Err("a tab is not a window".into());
    }
    Ok(window_name(object))
}

fn workspace_number(word: &str) -> &str {
    match word {
        "one" | "uno" => "1",
        "two" | "due" => "2",
        "three" | "tre" => "3",
        "four" | "quattro" => "4",
        "five" | "cinque" => "5",
        "six" | "sei" => "6",
        "seven" | "sette" => "7",
        "eight" | "otto" => "8",
        "nine" | "nove" => "9",
        "ten" | "dieci" => "10",
        _ => word,
    }
}

fn window_name(object: &str) -> String {
    let object = ["the ", "il ", "la ", "lo ", "l'"]
        .iter()
        .find_map(|p| object.strip_prefix(p))
        .unwrap_or(object)
        .trim();
    let mut words: Vec<&str> = object
        .split_whitespace()
        .map(|w| match w {
            "terminale" => "terminal",
            "sulla" | "sul" => "on",
            "destra" => "right",
            "sinistra" => "left",
            _ => w,
        })
        .collect();
    if words.len() == 2 && words[0] == "workspace" {
        words[1] = workspace_number(words[1]);
    }
    words.join(" ")
}

pub(crate) fn focus_object(request: &str) -> Result<String, String> {
    let lower = command(request).to_lowercase();
    let (verb, object) = [
        "focus ",
        "switch to ",
        "open ",
        "launch ",
        "start ",
        "apri ",
        "aprire ",
        "avvia ",
        "vai sulla ",
        "vai sullo ",
        "vai sul ",
        "vai su ",
        "vai alla ",
        "vai al ",
        "vai a ",
        "go to ",
        "passa alla ",
        "passa allo ",
        "passa al ",
        "passa a ",
        "passa sulla ",
        "passa sul ",
        "passa su ",
    ]
    .into_iter()
    .find_map(|p| lower.strip_prefix(p).map(|s| (p, s)))
    .ok_or("focus not requested")?;
    let object = window_name(object);
    let monitor = match object.as_str() {
        "schermo sotto" | "monitor sotto" | "schermo inferiore" | "monitor inferiore" | "bottom monitor" => "lower",
        "schermo sopra" | "monitor sopra" | "schermo superiore" | "monitor superiore" | "top monitor" => "upper",
        name => name
            .strip_suffix(" monitor")
            .or_else(|| name.strip_suffix(" screen"))
            .or_else(|| name.strip_suffix(" display"))
            .unwrap_or(name),
    };
    if matches!(monitor, "upper" | "lower" | "primary" | "left" | "right") {
        if matches!(verb, "focus " | "switch to " | "passa a ")
            || (monitor != object && matches!(verb, "vai sullo " | "vai sul " | "go to " | "passa allo " | "passa al "))
        {
            return Ok(monitor.into());
        }
        return Err("monitor switch not requested".into());
    }
    Ok(object)
}

pub(crate) fn visual_request(request: &str, op: &str, desc: &str) -> Result<Option<&'static str>, String> {
    let lower = command(request).to_lowercase();
    let (family, label) = [
        ("double click ", "double_click"),
        ("double-click ", "double_click"),
        ("doppio clic ", "double_click"),
        ("right click ", "right_click"),
        ("right-click ", "right_click"),
        ("clic destro ", "right_click"),
        ("move to ", "move"),
        ("move ", "move"),
        ("spostati su ", "move"),
        ("sposta ", "move"),
        ("click on ", "click"),
        ("click ", "click"),
        ("clicca sulla ", "click"),
        ("clicca sullo ", "click"),
        ("clicca sul ", "click"),
        ("clicca su ", "click"),
        ("clicca ", "click"),
        ("cliccare ", "click"),
        ("clic ", "click"),
        ("premi sulla ", "click"),
        ("premi sul ", "click"),
        ("premi su ", "click"),
        ("premi ", "click"),
        ("seleziona ", "click"),
        ("select ", "click"),
        ("tocca ", "click"),
        ("schiaccia ", "click"),
        ("open ", "click"),
        ("apri ", "click"),
        ("aprire ", "click"),
        ("vai sulla ", "click"),
        ("vai sullo ", "click"),
        ("vai sul ", "click"),
        ("vai sulle ", "click"),
        ("vai sugli ", "click"),
        ("vai sui ", "click"),
        ("vai su ", "click"),
        ("vai alla ", "click"),
        ("vai allo ", "click"),
        ("vai al ", "click"),
        ("vai a ", "click"),
        ("vai nella ", "click"),
        ("vai nel ", "click"),
        ("vai in ", "click"),
        ("passa sulla ", "click"),
        ("passa sul ", "click"),
        ("passa su ", "click"),
        ("passa alla ", "click"),
        ("passa allo ", "click"),
        ("passa al ", "click"),
        ("passa a ", "click"),
        ("switch to ", "click"),
        ("go to ", "click"),
    ]
    .into_iter()
    .find_map(|(p, f)| lower.strip_prefix(p).map(|s| (f, s)))
    .ok_or("pointer action not requested")?;
    if family != op {
        return Err("pointer action does not match request".into());
    }
    let desc = desc.to_lowercase();
    if desc == "center" {
        return if matches!(label, "center" | "centre" | "centro") {
            Ok(None)
        } else {
            Err("unspecified control".into())
        };
    }
    if desc.split_whitespace().any(|w| matches!(w, "terminate" | "pill")) || self_app(&desc) {
        return Err("unsafe visual target".into());
    }
    let label = label
        .trim_start_matches("on ")
        .trim_start_matches("the ")
        .trim_start_matches("sulla ")
        .trim_start_matches("sullo ")
        .trim_start_matches("sul ")
        .trim_start_matches("su ")
        .trim_start_matches("alla ")
        .trim_start_matches("al ")
        .trim_start_matches("la ")
        .trim_start_matches("lo ")
        .trim_start_matches("il ");
    let label = CLAUSE.find(label).map_or(label, |m| &label[..m.start()]);
    let label = label
        .replace("freccia a destra", "right arrow")
        .replace("freccia destra", "right arrow")
        .replace("freccia a sinistra", "left arrow")
        .replace("freccia sinistra", "left arrow")
        .replace("scheda di ", "scheda ")
        .replace("tab di ", "tab ")
        .replace("scheda del browser", "scheda")
        .replace("browser tab", "tab")
        .replace("page tab", "tab")
        .replace("barra degli indirizzi", "address bar");
    let proposed = norm(&desc);
    let matches = |word: &str| proposed.split_whitespace().any(|v| v == word);
    for (arrow, opposite) in [("right arrow", "left"), ("left arrow", "right")] {
        if label == arrow && matches("arrow") && !matches(opposite) {
            return Ok(Some(arrow));
        }
    }
    let label = norm(&label);
    let mut required = label
        .split_whitespace()
        .map(|w| match w {
            "scheda" => "tab",
            "segnalibro" => "bookmark",
            "collegamento" => "link",
            "pulsante" | "bottone" => "button",
            "icona" => "icon",
            "chiudi" => "close",
            w => w,
        })
        .filter(|w| {
            !matches!(
                *w,
                "the"
                    | "button"
                    | "icon"
                    | "on"
                    | "a"
                    | "an"
                    | "to"
                    | "of"
                    | "in"
                    | "di"
                    | "del"
                    | "della"
                    | "dello"
                    | "dei"
                    | "degli"
                    | "delle"
                    | "su"
                    | "sul"
                    | "sulla"
                    | "sullo"
                    | "sui"
                    | "sugli"
                    | "sulle"
                    | "il"
                    | "lo"
                    | "la"
                    | "i"
                    | "gli"
                    | "le"
                    | "un"
                    | "una"
                    | "al"
                    | "alla"
                    | "allo"
            )
        });
    // The original request supplies the role even if the description omits it.
    let role_word = |w: &str| matches!(w, "tab" | "bookmark" | "link" | "item" | "entry" | "option");
    let named = required.clone().any(|w| !role_word(w));
    if required.any(|w| !(matches(w) || named && role_word(w))) {
        return Err("visual label does not match request".into());
    }
    Ok(None)
}

pub(crate) fn visual_fallback(target: &str) -> bool {
    !self_app(target)
        && !is_handle(target)
        && !target.ends_with(".desktop")
        && !target.split_whitespace().any(|w| {
            known(w)
                || SIDES.contains(&w)
                || matches!(
                    w,
                    "upper"
                        | "lower"
                        | "primary"
                        | "window"
                        | "workspace"
                        | "monitor"
                        | "display"
                        | "screen"
                        | "schermo"
                        | "destra"
                        | "sinistra"
                )
        })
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
    (known(&first.to_lowercase()) && !matches!(lower.as_str(), "video" | "player" | "paint")).then_some(first)
}

pub(crate) fn self_app(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.strip_suffix(".desktop").unwrap_or(&lower),
        "freedom-dive" | "freefall-live" | "freedom dive" | "freefall live"
    )
}

pub(crate) fn self_launch_request(text: &str) -> bool {
    let trimmed = command(text);
    let Some((verb, rest)) = trimmed.split_once(char::is_whitespace) else {
        return false;
    };
    let verb = verb.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    if !matches!(
        verb.as_str(),
        "open" | "launch" | "start" | "run" | "focus" | "apri" | "aprire" | "avvia" | "lancia"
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
        let lower = command(request).to_lowercase();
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
            } else if next == "arrow"
                || matches!(prev, "arrow" | "freccia")
                || (prev == "a" && i >= 2 && words[i - 2] == "freccia")
                || (matches!(word, "player" | "paint" | "video")
                    && next != "window"
                    && matches!(prev, "click" | "the" | "clicca"))
            {
                continue;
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
            intent.window = Some(self.resolve_target(&apps.join(" "), intent.display, intent.display.is_some())?);
        }
        if let Some(w) = intent.window
            && slot.is_some()
            && self.slot(w) != slot
        {
            return Err("action does not match requested display".into());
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
            let norm_name = workspace_number(name.trim());
            let space = self
                .state
                .workspaces
                .iter()
                .find(|w| w.name.to_lowercase() == norm_name);
            return Ok(format!("workspace {}", space.map_or(norm_name, |s| s.name.as_str())));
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

#[cfg(test)]
mod visual_tests {
    use super::*;
    #[test]
    fn arrow_direction_is_part_of_the_control_label() {
        assert_eq!(
            visual_request("click on the right arrow", "click", "arrow").unwrap(),
            Some("right arrow")
        );
        assert!(visual_request("click on the right arrow", "click", "left arrow").is_err());
    }
}

#[cfg(test)]
mod command_tests {
    use super::*;

    #[test]
    fn courtesy_clauses_leave_only_the_original_command() {
        for (request, expected) in [
            ("Scorri verso l'alto, per favore", "Scorri verso l'alto"),
            ("Mi apri Svapomaxi, per cortesia?", "apri Svapomaxi"),
            (
                "Could you click the Amazon bookmark for me?",
                "click the Amazon bookmark",
            ),
            ("Per cortesia, mi puoi aprire Note, per piacere, grazie!", "aprire Note"),
            ("Please, would you scroll down for me? Thank you.", "scroll down"),
            (
                "Fammi, per piacere, scorri in basso un po', un attimo.",
                "scorri in basso",
            ),
            ("Potresti scorrere in alto un po", "scorrere in alto"),
            ("Click Help please, thanks", "Click Help"),
            ("Click Thank You Notes", "Click Thank You Notes"),
            ("Click Displease", "Click Displease"),
            ("Press space in Terminal, please", "Press space in Terminal"),
        ] {
            assert_eq!(command(request), expected, "{request}");
        }
        for (request, desc) in [
            ("Mi apri Svapomaxi, per cortesia?", "Svapomaxi"),
            ("Could you click the Amazon bookmark for me?", "Amazon bookmark"),
            ("Clicca la scheda di Wikipedia", "Wikipedia tab"),
            ("Click the Notes browser tab", "Notes tab"),
            ("Click the Notes page tab", "Notes tab"),
            ("Clicca la scheda del browser Notes", "Notes tab"),
            ("Click the Notes browser tab", "Notes"),
            ("Clicca il segnalibro Notes", "Notes"),
        ] {
            assert!(visual_request(request, "click", desc).is_ok());
            assert!(visual_request(request, "click", "Another bookmark").is_err());
        }
        for text in ["Thanks", "for me", "Ciao!", "Yes, please", "un po'"] {
            let request = format!("Could you type {text}");
            assert_eq!(dictation(&request, text).unwrap().1, text);
            assert!(dictation(&request, "substitute").is_err());
            let quoted = format!("Could you type “{text}”, please?");
            assert_eq!(dictation(&quoted, text).unwrap().1, text);
            assert!(dictation(&format!("Type “{text}” and press Enter"), text).is_err());
        }
        assert!(visual_request("Click the bookmark", "click", "Notes").is_err());
        assert!(visual_request("Click the Notes tab", "click", "tab").is_err());
    }

    #[test]
    fn conversational_directions_and_contradictions() {
        for (expected, phrases) in [
            (
                "up",
                &[
                    "Could you scroll up?",
                    "Scorri verso l’alto",
                    "Scorri verso l'alto, per favore",
                    "verso l'alto",
                    "in alto",
                    "vorriverso l'alto",
                    "rri verso l’alto",
                    "Per favore, scorri verso l'alto!",
                    "scrolla su",
                    "puoi scorrere in alto?",
                    "sali",
                    "scrollare sopra",
                    "scrolla alto",
                ][..],
            ),
            (
                "down",
                &[
                    "Can you scroll down?",
                    "Scorri verso il basso",
                    "verso il basso",
                    "in basso",
                    "corri verso il basso",
                    "scorri in basso",
                    "dai, scendi",
                    "scrolla giù",
                    "scorri giu",
                    "ok, scrolla sotto",
                    "scorri basso",
                ][..],
            ),
        ] {
            for &phrase in phrases {
                assert_eq!(scroll_context(phrase, expected).unwrap(), "", "{phrase}");
                assert!(
                    scroll_context(phrase, if expected == "up" { "down" } else { "up" }).is_err(),
                    "{phrase}"
                );
            }
        }
        for bad in [
            "Scroll",
            "scrolla",
            "scorri",
            "please scroll up or down",
            "scendi su",
            "don't scroll up",
            "non scorrere giù",
            "guarda verso l'alto",
            "in alto a destra",
            "verso il basso e in alto",
            "vai in basso",
            "non verso l'alto",
            "up",
        ] {
            for d in ["up", "down"] {
                assert!(scroll_context(bad, d).is_err(), "{bad}");
            }
        }
        assert_eq!(
            scroll_context("Hey, could you scroll the browser on the right down?", "down").unwrap(),
            "the browser on the right"
        );
        assert_eq!(
            scroll_context("Potresti scorrere verso il basso nel browser?", "down").unwrap(),
            "nel browser"
        );
    }

    #[test]
    fn semantic_shortcuts_accept_only_the_requested_chord() {
        for (en, it, allowed) in [
            ("open a new tab", "apri una nuova scheda", &["ctrl+t"][..]),
            ("open new tab", "puoi aprire una nuova scheda", &["ctrl+t"]),
            ("close the tab", "potresti chiudere la scheda", &["ctrl+w"]),
            ("reopen closed tab", "puoi riaprire la scheda", &["ctrl+shift+t"]),
            ("copy", "potresti copiare", &["ctrl+c"]),
            ("paste", "puoi incollare", &["ctrl+v"]),
            ("new tab", "nuova scheda", &["ctrl+t"]),
            ("close this tab", "chiudi questa scheda", &["ctrl+w"]),
            ("close tab", "chiudi la scheda", &["ctrl+w"]),
            ("reopen tab", "riapri scheda", &["ctrl+shift+t"]),
            ("refresh", "aggiorna", &["f5", "ctrl+r"]),
            ("reload", "ricarica", &["ctrl+r", "f5"]),
            ("go back", "torna indietro", &["alt+left"]),
            ("back", "indietro", &["alt+left"]),
            ("go forward", "avanti", &["alt+right"]),
            ("focus address bar", "barra degli indirizzi", &["ctrl+l"]),
            ("copy", "copia", &["ctrl+c"]),
            ("paste", "incolla", &["ctrl+v"]),
            ("cut", "taglia", &["ctrl+x"]),
            ("undo", "annulla", &["ctrl+z"]),
            ("redo", "ripeti", &["ctrl+shift+z", "ctrl+y"]),
            ("select all", "seleziona tutto", &["ctrl+a"]),
            ("find", "cerca", &["ctrl+f"]),
            ("next tab", "scheda successiva", &["ctrl+tab"]),
            ("previous tab", "scheda precedente", &["ctrl+shift+tab"]),
            ("press enter", "premi invio", &["enter"]),
            ("press space", "premi il tasto spazio", &["space"]),
            ("press right arrow", "premi freccia destra", &["right"]),
            ("press ctrl+shift+p", "premi ctrl+shift+p", &["shift+ctrl+p"]),
        ] {
            for text in [
                format!("Hey, can you please {en}?"),
                format!("Allora, per favore, {it}!"),
            ] {
                for &k in allowed {
                    assert_eq!(key_context(&text, k).unwrap(), "", "{text} => {k}");
                }
                for k in [
                    "ctrl",
                    "alt+shift",
                    "ctrl+q",
                    "ctrl+v",
                    "ctrl+w",
                    "ctrl+t",
                    "ctrl+shift+t",
                    "left",
                    "alt+right",
                    "delete",
                ] {
                    if !allowed.contains(&k) {
                        assert!(key_context(&text, k).is_err(), "{text} => {k}");
                    }
                }
            }
        }
        for (request, k) in [
            ("Do not paste", "ctrl+v"),
            ("copy that and paste", "ctrl+c"),
            ("chiudi la finestra", "ctrl+w"),
            ("press ctrl", "ctrl"),
            ("premi alt+shift", "alt+shift"),
            ("what time is it?", "space"),
            ("riapri scheda", "ctrl+t"),
        ] {
            assert!(key_context(request, k).is_err(), "{request}");
        }
    }

    #[test]
    fn polite_wrappers_preserve_action_scope_and_literal_contents() {
        for (text, op, desc) in [
            ("Would you please click Orchard?", "click", "Orchard tab"),
            ("Mi apri Orchard?", "click", "Orchard bookmark"),
            ("Puoi cliccare il segnalibro Orchard?", "click", "Orchard bookmark"),
            ("Click the Contributing link", "click", "Contributing"),
            ("Clicca il collegamento Contributing", "click", "Contributing"),
            ("Click the Settings option", "click", "Settings"),
            ("Hey, please double click Notes", "double_click", "Notes"),
            ("Per favore, clic destro Notes", "right_click", "Notes"),
            ("Could you move to Settings?", "move", "Settings button"),
        ] {
            assert!(visual_request(text, op, desc).is_ok(), "{text}");
            assert!(visual_request(text, op, "unrelated").is_err());
            assert!(visual_request(text, op, "pill").is_err());
            assert!(visual_request(text, op, "center").is_err());
        }
        assert!(visual_request("Click the link", "click", "Contributing").is_err());
        assert!(visual_request("Click the option", "click", "Settings").is_err());
        for s in ["Please drag from A to B", "Per favore, trascina da A a B"] {
            assert_eq!(drag_parts(s).unwrap(), ("A", "B"));
        }
        for s in ["Please move A to B", "non trascinare da A a B", "drag A"] {
            assert!(drag_parts(s).is_err());
        }
        for s in ["Can you type “Please Stop!”?", "Puoi scrivere “Please Stop!”?"] {
            assert_eq!(dictation(s, "please stop!").unwrap().1, "Please Stop!");
            assert!(dictation(s, "Stop!").is_err());
        }
        for s in [
            "Please open Freedom Dive",
            "Potresti aprire Freedom Dive?",
            "Mi avvia Freedom Dive!",
        ] {
            assert!(self_launch_request(s), "{s}");
        }
        for s in ["Please open Terminal", "scrivi Freedom Dive", "Mi apri il browser?"] {
            assert!(!self_launch_request(s), "{s}");
        }
        for (req, desc) in [
            ("vai sulla tab di Netflix", "Netflix"),
            ("Vai su la tab di Netflix.", "Netflix"),
            ("passa alla scheda di GitHub", "GitHub"),
            ("clicca sul pulsante Accedi", "Accedi"),
        ] {
            assert_eq!(visual_request(req, "click", desc).unwrap(), None, "{req}");
        }
        assert_eq!(focus_object("Vai su workspace uno.").unwrap(), "workspace 1");
        assert_eq!(focus_object("Switch to workspace two").unwrap(), "workspace 2");
        assert_eq!(focus_object("Vai su workspace 3").unwrap(), "workspace 3");
    }
}
