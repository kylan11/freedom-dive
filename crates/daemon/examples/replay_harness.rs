mod support;
use base64::prelude::*;
use freedom_dive::{
    coordinator::{Coordinator, Options},
    events::{Events, ts_ms},
    runtime::{self, Input, Source},
    types::*,
};
use serde_json::{Value, json};
use support::FakeDesktop;

fn fail(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn op(v: &Value) -> &str {
    v["op"].as_str().or_else(|| v["cmd"].as_str()).unwrap_or_default()
}
fn decode(line: &str) -> Result<Input, String> {
    let v: Value = serde_json::from_str(line).map_err(fail)?;
    let cmd = match op(&v) {
        "stop" => "/stop".into(),
        "quit" => "/quit".into(),
        "approve" | "deny" => format!(
            "/{} {}",
            op(&v),
            v["id"]
                .as_str()
                .or_else(|| v["confirm_id"].as_str())
                .ok_or("missing id")?
        ),
        "mic" => {
            if v["active"] == true {
                "/mic on".into()
            } else {
                "/mic off".into()
            }
        }
        "text" => format!("/text {}", v["text"].as_str().ok_or("missing text")?),
        "frame_jpeg" | "layers" | "protected_rects" | "windows" | "audio_pcm" | "simulate_focus_fail" => {
            return Ok(Input::Replay(v));
        }
        _ => return Err("unknown replay command".into()),
    };
    Ok(Input::Command(cmd))
}

fn data(v: &Value, key: &str) -> Result<Vec<u8>, String> {
    if let Some(path) = v["path"].as_str() {
        return std::fs::read(path).map_err(fail);
    }
    BASE64_STANDARD
        .decode(
            v[key]
                .as_str()
                .or_else(|| v["data"].as_str())
                .ok_or("missing base64 data")?,
        )
        .map_err(fail)
}

fn frame(c: &mut Coordinator<FakeDesktop>, v: &Value, seq: u64) -> Result<(), String> {
    let jpeg = data(v, "jpeg_b64")?;
    let header = turbojpeg::read_header(&jpeg).map_err(fail)?;
    let displays = &c.desktop.displays;
    let hint = &v["display"];
    let composite = hint.is_null() || hint == "composite";
    let size = [header.width, header.height];
    let at = ts_ms();
    let mut frames = vec![];
    if !composite || displays.len() == 1 {
        let d = if composite {
            &displays[0]
        } else {
            let slot = matches!(hint.as_str(), Some("upper" | "lower" | "left" | "right" | "primary"));
            displays
                .iter()
                .find(|d| {
                    if slot {
                        hint == d.slot(displays)
                    } else {
                        hint == d.id || hint == &d.name
                    }
                })
                .ok_or("unknown display")?
        };
        if !d.matches_pixels(size) {
            return Err("JPEG dimensions do not match scaled display".into());
        }
        let img = turbojpeg::decompress(&jpeg, turbojpeg::PixelFormat::RGB).map_err(fail)?;
        frames.push(RawDisplayFrame::from_rgb(d, displays, size, img.pixels, seq, at)?);
    } else {
        if header.width.saturating_mul(header.height) > 2 * MAX_OUTPUT_PIXELS {
            return Err("composite replay frame exceeds 34 MP".into());
        }
        if displays[0].scale != displays[1].scale {
            return Err("use per-display JPEGs for mixed scales".into());
        }
        let img = turbojpeg::decompress(&jpeg, turbojpeg::PixelFormat::RGB).map_err(fail)?;
        for d in displays {
            let [x, y, ..] = d.rect(displays);
            let [x, y] = [x, y].map(|n| (f64::from(n) * d.scale).round() as usize);
            let [w, h] = d.pixel_size();
            if x + w > img.width || y + h > img.height {
                return Err("composite JPEG does not cover the layout".into());
            }
            let mut rgb = Vec::with_capacity(w * h * 3);
            for row in y..y + h {
                let begin = row * img.pitch + 3 * x;
                rgb.extend_from_slice(&img.pixels[begin..begin + 3 * w]);
            }
            frames.push(RawDisplayFrame::new(d, displays, rgb, seq, at)?);
        }
    }
    c.desktop.frames = frames;
    Ok(())
}
fn run() -> Result<(), String> {
    let interrupts = runtime::signals()?;
    let events = Events::stdout(true, interrupts.stop.clone())?;
    let mut desktop = FakeDesktop::new(events.clone());
    let mut args = std::env::args().skip(1);
    let mut options = Options {
        drive: true,
        mic: true,
        ..Default::default()
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--preview" => options.drive = false,
            "--displays" => {
                desktop.displays = serde_json::from_str(&args.next().ok_or("missing display array")?).map_err(fail)?;
                display_slots(&desktop.displays)?;
                if desktop.displays.iter().any(|d| !d.matches_pixels(d.pixel_size())) {
                    return Err("invalid replay resolution or output exceeds 17 MP".into());
                }
            }
            _ => return Err("usage: replay_harness [--preview] [--displays JSON]".into()),
        }
    }
    let mut seq = 0;
    runtime::run(
        desktop,
        options,
        Source::Replay,
        events,
        interrupts,
        decode,
        move |c, v| {
            match op(&v) {
                "frame_jpeg" => {
                    seq += 1;
                    frame(c, &v, seq)?
                }
                "layers" | "protected_rects" => {
                    let rects = v
                        .get("protected_rects")
                        .or_else(|| v.get("layers"))
                        .or_else(|| v.get("rects"))
                        .ok_or("missing protected_rects")?;
                    c.desktop.state.protected_rects = if rects.is_object() {
                        freedom_dive::hyprland::protected_layers(&c.desktop.displays, rects)?
                    } else {
                        serde_json::from_value(rects.clone()).map_err(fail)?
                    };
                    c.sync()?;
                }
                "windows" => {
                    let mut s: DesktopState = serde_json::from_value(v.clone()).map_err(fail)?;
                    if !v["windows"].is_null() {
                        s.visible_windows = serde_json::from_value(v["windows"].clone()).map_err(fail)?
                    }
                    if s.visible_windows
                        .iter()
                        .any(|w| !c.desktop.displays.iter().any(|d| d.id == w.display))
                    {
                        return Err("window refers to an unknown display".into());
                    }
                    if v.get("protected_rects").is_none() {
                        s.protected_rects.clone_from(&c.desktop.state.protected_rects);
                    }
                    c.desktop.state = s;
                    c.sync()?;
                }
                "audio_pcm" => {
                    let rate = v["rate"].as_u64().unwrap_or(24000);
                    if !matches!(rate, 16000 | 24000) {
                        return Err("expected 16 or 24 kHz mono PCM16LE".into());
                    }
                    c.pcm(&data(&v, "pcm_b64")?, rate as u32, ts_ms())?;
                }
                "simulate_focus_fail" => c.desktop.fail_focus = v["enabled"].as_bool().unwrap_or(true),
                _ => return Err("unexpected replay event".into()),
            }
            c.events.emit(json!({"event":"replay","op":op(&v),"seq":seq}));
            Ok(())
        },
    )
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
