use crate::{targets::command, types::*};

pub(super) const PROMPT: &str =
    "Read the full text label or URL of the UI element marked by the magenta circle. Quote only that text.";

pub(super) fn marked_crop(frame: &RawDisplayFrame, point: Point, wide: bool) -> RawDisplayFrame {
    let [x, y, ..] = buffer_crop(frame, [point[0], point[1], 1, 1]);
    let [_, _, width, height] = frame.pixel_rect();
    let (w, h) = ((if wide { 720 } else { 360 }).min(width), 96.min(height));
    let left = (x - w / 2).clamp(0, width - w);
    let top = (y - h / 2).clamp(0, height - h);
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for row in top..top + h {
        let start = 3 * (row as usize * frame.width + left as usize);
        rgb.extend_from_slice(&frame.rgb[start..start + 3 * w as usize]);
    }
    for dy in -18..=18 {
        for dx in -18..=18 {
            let (u, v) = (x + dx - left, y + dy - top);
            if !(0..w).contains(&u) || !(0..h).contains(&v) {
                continue;
            }
            let r2 = dx * dx + dy * dy;
            if (100..121).contains(&r2)
                || ((0..2).contains(&dx) && dy.abs() >= 11)
                || ((0..2).contains(&dy) && dx.abs() >= 11)
            {
                let at = (3 * (v * w + u)) as usize;
                rgb[at..at + 3].copy_from_slice(&[255, 0, 128]);
            }
        }
    }
    RawDisplayFrame {
        width: w as usize,
        height: h as usize,
        rgb: rgb.into(),
        rect: [0, 0, w, h],
        protected_rects: vec![],
        ..frame.clone()
    }
}

pub(super) fn exclusion(frame: &RawDisplayFrame, point: Point) -> Rect {
    let size = |i: usize, n: i32| ((n * frame.rect[i + 2]) as u32).div_ceil(frame.pixel_rect()[i + 2] as u32) as i32;
    let (w, h) = (size(0, 240), size(1, 44));
    [point[0] - w / 2, point[1] - h / 2, w, h]
}

pub(super) fn parse(raw: &str) -> Option<&str> {
    let line = raw.trim();
    if line.contains(['\n', '\r']) {
        return None;
    }
    let text = [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')]
        .into_iter()
        .find_map(|(open, close)| line.strip_prefix(open)?.strip_suffix(close))
        .unwrap_or(line)
        .trim();
    (!text.is_empty()).then_some(text)
}

fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect()
}

fn label_words<'a>(tokens: &[&'a str], arrow: bool) -> Vec<&'a str> {
    const UI: &str = "word phrase parola in on at of into to the a an su sul sulla nel nella il lo la l di del della degli da al alla
        left right top bottom upper lower primary destra sinistra superiore inferiore
        browser brave chrome chromium firefox window finestra monitor display screen schermo
        button pulsante bottone tab scheda page pagina bookmark segnalibro icon icona link collegamento
        bar barra address url indirizzi input field box text campo testo arrow freccia close chiudi";
    tokens
        .iter()
        .copied()
        .filter(|w| {
            !(UI.split_whitespace().any(|generic| *w == generic)
                || arrow && matches!(*w, "up" | "down" | "giù" | "giu"))
        })
        .collect()
}

fn label_matches(required: &[&str], visible: &[&str]) -> bool {
    if required.is_empty() {
        return true;
    }
    let label = required.concat();
    // Join OCR-split words, but never accept a short fragment inside another word.
    (0..visible.len()).any(|start| {
        let mut candidate = String::new();
        for (i, word) in visible.iter().enumerate().skip(start) {
            candidate.push_str(word);
            if candidate == label {
                return true;
            }
            if candidate.len() > label.len() {
                break;
            }
            if candidate.chars().count() >= 5
                && candidate.len() * 3 >= label.len() * 2
                && candidate.len() > label.len() - required.last().unwrap().len()
                && label.starts_with(&candidate)
                && i + 1 == visible.len()
            {
                return true;
            }
        }
        false
    })
}

fn looks_like_url(text: &str) -> bool {
    if text.contains(char::is_whitespace) {
        return false;
    }
    if text == "localhost"
        || text
            .strip_prefix("localhost:")
            .is_some_and(|port| port.parse::<u16>().is_ok())
    {
        return true;
    }
    ["https://", "http://", "www.", "/"].iter().any(|prefix| {
        text.strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(char::is_alphanumeric))
    }) || ['/', '.'].into_iter().any(|separator| {
        text.split_once(separator)
            .is_some_and(|(a, b)| a.ends_with(char::is_alphanumeric) && b.starts_with(char::is_alphanumeric))
    })
}

pub(super) fn address_requested(request: &str) -> bool {
    let lower = request.to_lowercase();
    let tokens = words(&lower);
    tokens.contains(&"url")
        || tokens.contains(&"address") && tokens.contains(&"bar")
        || tokens.contains(&"indirizzi") && tokens.contains(&"barra")
}

pub(super) fn field_requested(request: &str) -> bool {
    let lower = request.to_lowercase();
    let tokens = words(&lower);
    tokens
        .iter()
        .any(|w| matches!(*w, "field" | "input" | "campo" | "box" | "url" | "barra"))
        || tokens.contains(&"bar") && (tokens.contains(&"address") || tokens.contains(&"search"))
}

pub(super) fn check(request: &str, desc: &str, text: &str) -> Result<(), &'static str> {
    let request = command(request).to_lowercase();
    let desc = desc.to_lowercase();
    let text = text.trim().to_lowercase();
    let tokens = words(&request);
    let user = match tokens.as_slice() {
        ["right" | "double", "click", rest @ ..] | ["doppio", "clic", rest @ ..] | ["clic", "destro", rest @ ..] => {
            rest
        }
        [
            "click" | "clic" | "clicca" | "cliccare" | "move" | "sposta" | "open" | "apri" | "aprire" | "go" | "vai"
            | "focus" | "switch" | "passa" | "type" | "write" | "scrivi" | "scrivere" | "digita" | "digitare",
            rest @ ..,
        ] => rest,
        all => all,
    };
    let visible = words(&text);
    if matches!(text.as_str(), "" | "none" | "scrollbar" | "scroll bar") {
        return Err("empty or scrollbar");
    }
    if address_requested(&request) {
        let placeholder = matches!(
            visible.as_slice(),
            ["search" | "address" | "cerca" | "indirizzo"]
                | ["address", "bar"]
                | ["barra", "degli", "indirizzi"]
                | ["search", "or", ..]
                | ["cerca", "o", ..]
        ) || matches!(visible.first(), Some(&("search" | "cerca")))
            && visible.iter().any(|w| matches!(*w, "url" | "address" | "indirizzo"));
        return (looks_like_url(&text) || placeholder)
            .then_some(())
            .ok_or("expected address bar");
    }
    let asks = |names: &[&str]| names.iter().any(|w| user.contains(w));
    let arrow = asks(&["arrow", "freccia"]);
    let close = asks(&["close", "chiudi"]);
    let label = label_words(user, arrow);
    if label.is_empty() && !arrow && !close {
        return Err("unspecified control");
    }
    // A containing page or window is not part of the text inside the ring.
    let proposed = words(desc.split_once(" in ").map_or(desc.as_str(), |(name, _)| name));
    let mut description = label_words(&proposed, arrow);
    const MODIFIERS: &str = "profile feed item entry site website app menu toolbar header strip new nuova open apri";
    description.retain(|w| label.contains(w) || !MODIFIERS.split_whitespace().any(|m| m == *w));
    if !label_matches(&label, &visible) || !label_matches(&description, &visible) {
        return Err("label mismatch");
    }
    if arrow {
        let mut matched = false;
        for (en, it, glyphs) in [
            ("right", "destra", "→▶›>➡"),
            ("left", "sinistra", "←◀‹<⬅"),
            ("up", "su", "↑▲⬆"),
            ("down", "giù", "↓▼⬇"),
        ] {
            let wants = asks(&[en, it]) || (en == "down" && asks(&["giu"]));
            let points = glyphs.chars().any(|c| text == c.to_string())
                || ((visible.contains(&en) || visible.contains(&it))
                    && visible.iter().any(|v| matches!(*v, "arrow" | "chevron" | "freccia")));
            if wants != points || (points && matched) {
                return Err("wrong arrow");
            }
            matched |= points;
        }
        if !matched {
            return Err("missing arrow direction");
        }
    }
    if close && !matches!(text.as_str(), "x" | "×" | "✕" | "✖" | "close" | "chiudi") {
        return Err("wrong close control");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_is_one_line_with_optional_matching_quotes() {
        for raw in ["Notes", "  \" Notes \" \n", "'Notes'", "“Notes”", "‘Notes’"] {
            assert_eq!(parse(raw), Some("Notes"));
        }
        assert_eq!(parse("  Today's news  "), Some("Today's news"));
        for raw in ["", "  ", "\"\"", "“ ”", "Notes\nlink", "Notes\rbookmark", "one\n\ntwo"] {
            assert_eq!(parse(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn named_targets_require_the_users_words_despite_description_modifiers() {
        for (request, desc, text) in [
            ("vai su reddit", "Reddit tab in Brave browser", "Reddit - Home"),
            ("Please click Reddit", "Reddit bookmark", "REDDIT"),
            ("Mi apri Svapomaxi?", "Svapomaxi tab", "Svapo Maxi"),
            ("Mi apri Glovo, per cortesia?", "Glovo profile page", "Glovo"),
            ("Open Issue Tracker", "Issue Tracker link", "IssueTracker"),
            ("Could you open Documentation?", "Documentation tab", "Documentat…"),
            ("Click the Security page tab", "Security tab", "Security"),
            ("Clicca la scheda Sicurezza", "apri nuova scheda Sicurezza", "Sicurezza"),
            ("Clicca il segnalibro Notes", "Notes tab", "Notes"),
            (
                "Click the Contributing link",
                "Contributing link in a browser",
                "CONTRIBUTING",
            ),
            ("Double-click README", "README tab", "README.md"),
            ("Right click Libero Mail", "Libero Mail item", "Libero Mail"),
            ("Click the Open button", "Open button", "Open"),
            ("Type in the email field", "email input", "Email"),
            ("Move to the Save button", "Save button", "Save"),
        ] {
            assert_eq!(check(request, desc, text), Ok(()), "{request}");
            for bad in [
                "Other title",
                "decoding audio",
                "scrollbar",
                "NONE",
                "control: browser_tab",
                "input",
            ] {
                assert!(check(request, desc, bad).is_err(), "{request} {bad}");
            }
        }
        for modifier in [
            "tab",
            "bookmark",
            "link",
            "button",
            "page",
            "bar",
            "in Brave browser",
            "profile",
            "feed",
            "item",
            "entry",
            "site",
            "website",
            "app",
            "menu",
            "toolbar",
            "header",
            "strip",
            "new",
            "nuova",
            "open",
            "apri",
        ] {
            let desc = format!("Archive {modifier}");
            assert!(check("Click Archive", &desc, "Archive").is_ok());
            assert!(check("Click Archive", &desc, "ArchiveX").is_err());
        }
        for (request, desc, text) in [
            ("Click Reddit", "Reddit tab", "Svapomaxi"),
            ("Click Reddit", "Svapomaxi", "Svapomaxi"),
            ("Click Reddit", "Svapomaxi", "Reddit"),
            ("Click Reddit", "Reddit", "Red"),
            ("Click Profile", "Profile menu", "Settings"),
            ("Apri Progetto Alfa", "Progetto Alfa", "Progetto"),
            ("Click Edit", "Edit", "Credit"),
            ("Apri Progetto Alfa", "Progetto Alfa", "Progetto Beta"),
            ("Open Notes", "address bar", "example.org"),
        ] {
            assert!(check(request, desc, text).is_err(), "{request} {text}");
        }
    }

    #[test]
    fn address_bar_requires_a_host_path_or_placeholder() {
        for request in [
            "Click the address bar",
            "Scrivi nella barra degli indirizzi",
            "Type into the address bar of the browser on the left",
            "In the address bar type",
            "Click URL",
        ] {
            for text in [
                "Search or type",
                "Search",
                "Address",
                "Search Google or type a URL",
                "Cerca o digita un indirizzo",
                "example.org",
                "https://example.org/",
                "http://intranet",
                "www.example.org",
                "owner/repository",
                "example.org/path",
                "localhost",
                "localhost:8080",
                "/docs",
            ] {
                assert_eq!(
                    check(request, "address bar in Brave browser", text),
                    Ok(()),
                    "{request} {text}"
                );
            }
            for text in [
                "some body text",
                "some text.",
                "Search results",
                "Address book",
                "Reddit",
                "Security",
                "add_text: upper:",
                "NONE",
                "scrollbar",
                ".",
                "/",
                " ",
                "",
            ] {
                assert!(check(request, "address bar", text).is_err(), "{request} {text}");
            }
        }
    }

    #[test]
    fn icons_require_specific_visual_evidence() {
        for (request, desc, good, bad) in [
            ("Click the right arrow icon", "right arrow", "right arrow", "left arrow"),
            ("Clicca la freccia a destra", "right arrow", "→", "add_text: upper:"),
            ("Click the left arrow", "left arrow", "left chevron", "right arrow"),
            ("Right-click the left arrow", "left arrow", "←", "right arrow"),
            ("Click the up arrow", "up arrow", "↑", "down arrow"),
            ("Clicca la freccia giù", "down arrow", "↓", "up arrow"),
            ("Click the close button", "close button", "×", "close file"),
            ("Clicca il pulsante Chiudi", "close button", "Close", "Open"),
        ] {
            assert_eq!(check(request, desc, good), Ok(()), "{request}");
            for text in [bad, "decoding audio", "scrollbar", "NONE", ""] {
                assert!(check(request, desc, text).is_err(), "{request} {text}");
            }
        }
        for text in ["decoding audio", "scrollbar", "Home", ""] {
            assert!(check("Click the icon", "icon", text).is_err());
        }
    }
}
