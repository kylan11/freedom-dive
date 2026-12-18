//! Frame pixels to global points, and a parsed line to the OS-neutral events
//! an input backend posts. Dry-run reports these as `observed.planned`.

use std::fmt;

use freedom_dive_lines::commands::{Command, Parsed, parse_line};
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
}

pub fn parse(raw: &str) -> Result<Command, String> {
    match parse_line(raw, None, None, 0, None, false) {
        Some(Parsed::Command(mut c)) => {
            if c.verb == "press" {
                let (_, combo) = raw.trim().split_once(char::is_whitespace).ok_or("missing keys")?;
                let keys = freedom_dive_lines::keys::linux_combo(combo).ok_or("invalid keys")?;
                c.args["keys"] = serde_json::json!(keys);
            }
            Ok(c)
        }
        Some(Parsed::Rejected(r)) => Err(r.reason),
        None => Err("invalid command".into()),
    }
}
pub fn keys(c: &Command) -> Result<Vec<String>, String> {
    serde_json::from_value(c.args["keys"].clone()).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    pub region: [f64; 4],
    pub frame: [u32; 2],
}

impl Mapping {
    pub fn to_global(&self, px: i64, py: i64) -> Result<(f64, f64), String> {
        let [w, h] = self.frame;
        if px < 0 || py < 0 || px >= w as i64 || py >= h as i64 {
            return Err("bad_command: point outside the frame".into());
        }
        let sx = self.region[2] / w as f64;
        let sy = self.region[3] / h as f64;
        Ok((
            self.region[0] + (px as f64 + 0.5) * sx,
            self.region[1] + (py as f64 + 0.5) * sy,
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlannedEvent {
    MouseMove { x: f64, y: f64 },
    MouseDown { button: Button },
    MouseUp { button: Button },
    Scroll { dx: i64, dy: i64 },
    KeyDown { key: String },
    KeyUp { key: String },
    Unicode { text: String },
    Sleep { ms: u64 },
}

impl fmt::Display for PlannedEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let b = |b: &Button| match b {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        };
        match self {
            PlannedEvent::MouseMove { x, y } => write!(f, "mouse_move {x:.1} {y:.1}"),
            PlannedEvent::MouseDown { button } => write!(f, "mouse_down {}", b(button)),
            PlannedEvent::MouseUp { button } => write!(f, "mouse_up {}", b(button)),
            PlannedEvent::Scroll { dx, dy } => write!(f, "scroll {dx} {dy}"),
            PlannedEvent::KeyDown { key } => write!(f, "key_down {key}"),
            PlannedEvent::KeyUp { key } => write!(f, "key_up {key}"),
            PlannedEvent::Unicode { text } => write!(f, "unicode {} chars", text.chars().count()),
            PlannedEvent::Sleep { ms } => write!(f, "sleep {ms}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Held {
    keys: Vec<String>,
    buttons: Vec<Button>,
    pointer: Option<(f64, f64)>,
    pressed_at: Option<(f64, f64)>,
}

fn button_name(b: Button) -> &'static str {
    match b {
        Button::Left => "mouse_left",
        Button::Right => "mouse_right",
        Button::Middle => "mouse_middle",
    }
}

impl Held {
    pub fn apply(&mut self, e: &PlannedEvent) {
        match e {
            PlannedEvent::KeyDown { key } if !self.keys.contains(key) => self.keys.push(key.clone()),
            PlannedEvent::KeyUp { key } => self.keys.retain(|k| k != key),
            PlannedEvent::MouseMove { x, y } => self.pointer = Some((*x, *y)),
            PlannedEvent::MouseDown { button } if !self.buttons.contains(button) => {
                if self.buttons.is_empty() {
                    self.pressed_at = self.pointer;
                }
                self.buttons.push(*button)
            }
            PlannedEvent::MouseUp { button } => {
                self.buttons.retain(|b| b != button);
                if self.buttons.is_empty() {
                    self.pressed_at = None;
                }
            }
            _ => {}
        }
    }
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }
    pub fn button_held(&self) -> bool {
        !self.buttons.is_empty()
    }
    pub fn keys(&self) -> &[String] {
        &self.keys
    }
    pub fn names(&self) -> Vec<String> {
        self.keys
            .iter()
            .cloned()
            .chain(self.buttons.iter().map(|b| button_name(*b).to_string()))
            .collect()
    }
    pub fn release_events(&self) -> Vec<PlannedEvent> {
        self.buttons
            .iter()
            .map(|b| PlannedEvent::MouseUp { button: *b })
            .chain(self.keys.iter().rev().map(|k| PlannedEvent::KeyUp { key: k.clone() }))
            .collect()
    }
    pub fn let_go_events(&self) -> Vec<PlannedEvent> {
        let back = match self.pressed_at {
            Some((x, y)) if !self.buttons.is_empty() => Some(PlannedEvent::MouseMove { x, y }),
            _ => None,
        };
        back.into_iter().chain(self.release_events()).collect()
    }
    pub fn clear(&mut self) {
        self.keys.clear();
        self.buttons.clear();
        self.pressed_at = None;
    }
}

pub fn plan(c: &Command, map: &Mapping) -> Result<Vec<PlannedEvent>, String> {
    use PlannedEvent::*;
    let at = |x, y| map.to_global(c.int(x), c.int(y)).map(|(x, y)| MouseMove { x, y });
    let button = || match c.args.get("button").and_then(|b| b.as_str()) {
        Some("right") => Button::Right,
        Some("middle") => Button::Middle,
        _ => Button::Left,
    };
    Ok(match c.verb.as_str() {
        "move" => vec![at("x", "y")?],
        "click" | "double" => {
            let mut out = vec![at("x", "y")?];
            let n = if c.verb == "double" { 2 } else { c.int("count") };
            for _ in 0..n {
                out.extend([MouseDown { button: button() }, MouseUp { button: button() }]);
            }
            out
        }
        "drag" => vec![
            at("x1", "y1")?,
            MouseDown { button: Button::Left },
            at("x2", "y2")?,
            MouseUp { button: Button::Left },
        ],
        "scroll" => vec![
            at("x", "y")?,
            Scroll {
                dx: c.int("dx"),
                dy: c.int("dy"),
            },
        ],
        "type" => vec![Unicode {
            text: c.args["text"].as_str().ok_or("missing text")?.into(),
        }],
        "press" => {
            let keys = keys(c)?;
            keys.iter()
                .cloned()
                .map(|key| KeyDown { key })
                .chain(keys.iter().rev().cloned().map(|key| KeyUp { key }))
                .collect()
        }
        "hold" | "release" => {
            let key = c.args["key"].as_str().ok_or("missing key")?.to_owned();
            match (c.verb.as_str(), key.as_str()) {
                ("hold", "mouse") => vec![MouseDown { button: button() }],
                ("hold", _) => vec![KeyDown { key }],
                (_, "mouse") => vec![MouseUp { button: button() }],
                (_, "all") => vec![],
                _ => vec![KeyUp { key }],
            }
        }
        _ => return Err("unsupported input".into()),
    })
}

pub fn guard_path(from: [i32; 2], to: [i32; 2], protected: &[[i32; 4]]) -> Result<(), String> {
    for r in protected {
        let (mut enter, mut exit) = (0_f64, 1_f64);
        for i in 0..2 {
            let start = f64::from(from[i]) + 0.5;
            let delta = f64::from(to[i]) - f64::from(from[i]);
            let lo = f64::from(r[i]);
            let hi = lo + f64::from(r[i + 2]);
            if delta == 0. {
                if start < lo || start >= hi {
                    exit = -1.;
                }
            } else {
                let (a, b) = ((lo - start) / delta, (hi - start) / delta);
                enter = enter.max(a.min(b));
                exit = exit.min(a.max(b));
            }
        }
        if enter <= exit {
            return Err("path intersects protected surface".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: Mapping = Mapping {
        region: [100.0, 50.0, 640.0, 400.0],
        frame: [1280, 800],
    };

    #[test]
    fn maps_frame_pixels_into_the_region() {
        assert_eq!(MAP.to_global(0, 0).unwrap(), (100.25, 50.25));
        assert_eq!(MAP.to_global(1279, 799).unwrap(), (739.75, 449.75));
        assert!(MAP.to_global(1280, 0).is_err());
        assert!(MAP.to_global(-1, 0).is_err());
    }

    #[test]
    fn a_stop_lets_go_where_the_button_went_down() {
        let mut h = Held::default();
        for line in ["move 10 72", "hold mouse", "move 70 74"] {
            for e in plan(&parse(line).unwrap(), &MAP).unwrap() {
                h.apply(&e);
            }
        }
        let back = MAP.to_global(10, 72).unwrap();
        assert_eq!(
            h.let_go_events(),
            [
                PlannedEvent::MouseMove { x: back.0, y: back.1 },
                PlannedEvent::MouseUp { button: Button::Left }
            ]
        );
        // A `release all` line ends the drag where the pointer is.
        assert_eq!(h.release_events(), [PlannedEvent::MouseUp { button: Button::Left }]);
        h.apply(&PlannedEvent::MouseUp { button: Button::Left });
        assert!(h.let_go_events().is_empty());
    }

    #[test]
    fn plans_clicks_combos_and_text() {
        let click = plan(&parse("click 640 360").unwrap(), &MAP).unwrap();
        assert_eq!(
            click.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["mouse_move 420.2 230.2", "mouse_down left", "mouse_up left"]
        );
        let combo = plan(&parse("press cmd+shift+t").unwrap(), &MAP).unwrap();
        assert_eq!(
            combo.iter().map(ToString::to_string).collect::<Vec<_>>(),
            [
                "key_down cmd",
                "key_down shift",
                "key_down t",
                "key_up t",
                "key_up shift",
                "key_up cmd"
            ]
        );
        // The plan never carries typed text into logs, only its length.
        let typed = plan(&parse(r#"type "secret words""#).unwrap(), &MAP).unwrap();
        assert_eq!(typed[0].to_string(), "unicode 12 chars");
        assert!(plan(&parse("click 5000 5").unwrap(), &MAP).is_err());
    }

    #[test]
    fn held_tracks_holds_and_releases_in_reverse() {
        let mut h = Held::default();
        for line in [
            "hold control",
            "hold shift",
            "press a",
            "hold mouse",
            "hold mouse right",
            "release mouse right",
        ] {
            for e in plan(&parse(line).unwrap(), &MAP).unwrap() {
                h.apply(&e);
            }
        }
        assert_eq!(h.names(), ["control", "shift", "mouse_left"]);
        assert!(
            plan(&parse("release all").unwrap(), &MAP).unwrap().is_empty(),
            "the session releases all"
        );
        assert_eq!(
            h.release_events(),
            vec![
                PlannedEvent::MouseUp { button: Button::Left },
                PlannedEvent::KeyUp { key: "shift".into() },
                PlannedEvent::KeyUp { key: "control".into() },
            ]
        );
        h.apply(&PlannedEvent::KeyUp { key: "control".into() });
        assert_eq!(h.keys(), ["shift"]);
        h.clear();
        assert!(h.is_empty() && h.release_events().is_empty());
    }

    #[test]
    fn protected_paths_include_diagonal_and_vertical_crossings() {
        let mask = [[40, 30, 20, 20]];
        for (start, end) in [
            ([0, 5], [90, 75]),
            ([43, 0], [43, 81]),
            ([60, 49], [59, 49]),
            ([50, 23], [50, 30]),
        ] {
            assert!(guard_path(start, end, &mask).is_err());
            assert!(guard_path(end, start, &mask).is_err());
        }
        assert!(guard_path([60, 1], [60, 66], &mask).is_ok());
        assert!(guard_path([2, 10], [98, 23], &mask).is_ok());
    }
}
