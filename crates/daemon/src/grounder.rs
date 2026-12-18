mod verify;

use crate::{
    config::Config,
    events::Events,
    media::jpeg,
    omni::{spawn, terminate},
    types::*,
};
use base64::prelude::*;
use gio::prelude::SocketExt;
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const GROUNDER_GBNF: &str = r#"root ::= "{\"action\":\"left_click\",\"coordinate\":[" coord "," coord "]}" | "{\"action\":\"terminate\",\"status\":\"failure\"}"
coord ::= "1000" | [1-9][0-9][0-9] | [1-9][0-9] | [0-9]
"#;
const SYSTEM: &str = r#"Locate the requested element in this screenshot. Use its center, with x and y each scaled to 0..1000. Return only {"action":"left_click","coordinate":[x,y]}. If absent or uncertain, return {"action":"terminate","status":"failure"}."#;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum Outcome {
    Point(Point),
    Abstained,
    VisualMismatch,
    Malformed,
    NoIntersection,
    Timeout,
    TransportError(String),
    Protected,
    Cancelled,
}

impl Outcome {
    pub fn point(self, desc: &str) -> Result<Point, String> {
        match self {
            Self::Point(p) => Ok(p),
            Self::Abstained => Err(format!("could not locate {desc:?}")),
            Self::TransportError(e) => Err(e),
            other => Err(format!("grounding {desc:?}: {other:?}")),
        }
    }
}

pub struct Deadline {
    pub turn_id: u64,
    pub epoch: u64,
    pub until: Instant,
    pub cancelled: Arc<AtomicBool>,
}

pub trait Grounder: Send + Sync {
    fn locate(
        &self,
        frame: &RawDisplayFrame,
        desc: &str,
        request_text: &str,
        window: Option<&VisibleWindow>,
        deadline: &Deadline,
    ) -> Outcome;
}

pub struct LocalVLMGrounder {
    child: Child,
    _dir: TempDir,
    socket: PathBuf,
    stop: Arc<AtomicBool>,
}

impl LocalVLMGrounder {
    pub fn start(config: &Config, stop: Arc<AtomicBool>) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix("freedom-dive-grounder-")
            .tempdir_in(env::var_os("XDG_RUNTIME_DIR").ok_or("missing XDG_RUNTIME_DIR")?)
            .map_err(err)?;
        let socket = dir.path().join("grounder.sock");
        let child = spawn(
            Command::new(&config.llama_server)
                .arg("--host")
                .arg(&socket)
                .arg("-m")
                .arg(&config.grounder_model)
                .arg("--mmproj")
                .arg(&config.grounder_mmproj)
                .args([
                    "-ngl",
                    "99",
                    "-fa",
                    "on",
                    "-c",
                    "1536",
                    "-b",
                    "512",
                    "-ub",
                    "512",
                    "-np",
                    "1",
                    "-ctk",
                    "q8_0",
                    "-ctv",
                    "q8_0",
                    "-t",
                    "4",
                    "--image-min-tokens",
                    "256",
                    "--image-max-tokens",
                    "1024",
                    "--offline",
                    "--fit",
                    "off",
                    "--reasoning",
                    "off",
                    "--no-webui",
                    "--no-warmup",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )?;
        let mut server = Self {
            child,
            _dir: dir,
            socket,
            stop,
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline && !server.stop.load(Ordering::Acquire) {
            server.check()?;
            if server.socket.exists()
                && request(
                    &server.socket,
                    None,
                    &Deadline {
                        turn_id: 0,
                        epoch: 0,
                        until: Instant::now() + Duration::from_millis(100),
                        cancelled: server.stop.clone(),
                    },
                )
                .is_ok_and(|v| v["status"] == "ok")
            {
                return Ok(server);
            }
            thread::sleep(Duration::from_millis(40));
        }
        Err("local grounder startup interrupted or timed out".into())
    }
    pub fn check(&mut self) -> Result<(), String> {
        if let Some(status) = self.child.try_wait().map_err(err)? {
            return Err(format!("llama-server exited ({status})"));
        }
        Ok(())
    }
    pub fn client(&self, events: Events) -> Arc<dyn Grounder> {
        Arc::new(Client {
            socket: self.socket.clone(),
            events,
        })
    }
}
impl Drop for LocalVLMGrounder {
    fn drop(&mut self) {
        terminate(&mut self.child, Duration::from_secs(2), &self.stop)
    }
}

fn err(e: impl std::fmt::Display) -> String {
    format!("grounder: {e}")
}
const LIMIT: usize = 1024 * 1024;
fn response(mut reader: impl BufRead) -> Result<Value, String> {
    let mut line = String::new();
    reader.read_line(&mut line).map_err(err)?;
    if line.split_whitespace().nth(1) != Some("200") {
        return Err(err(line.trim()));
    }
    let mut length = None;
    let mut chunked = false;
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(err)? == 0 {
            return Err(err("truncated headers"));
        }
        if line == "\r\n" {
            break;
        }
        let (key, value) = line
            .strip_suffix("\r\n")
            .and_then(|s| s.split_once(':'))
            .ok_or("invalid HTTP header")?;
        if key.trim() != key {
            return Err(err("invalid HTTP header name"));
        }
        if key.eq_ignore_ascii_case("content-length") {
            if length.is_some() || chunked {
                return Err(err("ambiguous HTTP length"));
            }
            length = Some(value.trim().parse::<usize>().map_err(err)?)
        }
        if key.eq_ignore_ascii_case("transfer-encoding") {
            if chunked || length.is_some() || !value.trim().eq_ignore_ascii_case("chunked") {
                return Err(err("ambiguous or unsupported HTTP encoding"));
            }
            chunked = true;
        }
    }
    let mut body = Vec::new();
    loop {
        let n = if chunked {
            line.clear();
            reader.read_line(&mut line).map_err(err)?;
            let size = line.strip_suffix("\r\n").ok_or("truncated HTTP chunk size")?;
            usize::from_str_radix(size.split(';').next().unwrap(), 16).map_err(err)?
        } else {
            length.ok_or("missing HTTP length")?
        };
        if n > LIMIT - body.len() {
            return Err(err("response too large"));
        }
        let at = body.len();
        body.resize(at + n, 0);
        reader.read_exact(&mut body[at..]).map_err(err)?;
        if !chunked {
            break;
        }
        let mut crlf = [0; 2];
        reader.read_exact(&mut crlf).map_err(err)?;
        if crlf != *b"\r\n" {
            return Err(err("malformed HTTP chunk"));
        }
        if n == 0 {
            break;
        }
    }
    serde_json::from_slice(&body).map_err(err)
}

struct TimedStream {
    stream: UnixStream,
    deadline: Instant,
    cancelled: Arc<AtomicBool>,
}

impl TimedStream {
    fn remaining(&self) -> io::Result<Duration> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            self.stream
                .set_read_timeout(Some(self.remaining()?.min(Duration::from_millis(50))))?;
            match self.stream.read(buf) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                result => return result,
            }
        }
    }
}

impl Write for TimedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        loop {
            self.stream
                .set_write_timeout(Some(self.remaining()?.min(Duration::from_millis(50))))?;
            match self.stream.write(buf) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => continue,
                result => return result,
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn request(socket: &Path, payload: Option<&Value>, deadline: &Deadline) -> Result<Value, String> {
    // A full Unix listen queue must not block connect before the I/O deadline starts.
    let conn = gio::Socket::new(
        gio::SocketFamily::Unix,
        gio::SocketType::Stream,
        gio::SocketProtocol::Default,
    )
    .map_err(err)?;
    conn.set_blocking(false);
    conn.connect(&gio::UnixSocketAddress::new(socket), gio::Cancellable::NONE)
        .map_err(err)?;
    let stream = UnixStream::from(conn.as_fd().try_clone_to_owned().map_err(err)?);
    stream.set_nonblocking(false).map_err(err)?;
    let mut s = TimedStream {
        stream,
        deadline: deadline.until,
        cancelled: deadline.cancelled.clone(),
    };
    let (line, body) = match payload {
        Some(p) => ("POST /v1/chat/completions", serde_json::to_vec(p).map_err(err)?),
        None => ("GET /health", vec![]),
    };
    write!(s,"{line} HTTP/1.1\r\nHost: local\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).map_err(err)?;
    s.write_all(&body).map_err(err)?;
    let reply = response(BufReader::new((&mut s).take((LIMIT * 2) as u64)))?;
    s.remaining().map_err(err)?;
    Ok(reply)
}

fn parse_point(raw: &str) -> Option<Point> {
    let obj: Value = serde_json::from_str(raw).ok()?;
    if obj["action"] != "left_click" {
        return None;
    }
    let p: [f64; 2] = serde_json::from_value(obj["coordinate"].clone()).ok()?;
    p.iter()
        .all(|n| (0.0..=1000.).contains(n))
        .then(|| p.map(|n| n.round_ties_even() as i32))
}

fn pixels(p: Point, rect: Rect) -> Point {
    [0, 1]
        .map(|i| rect[i] + ((f64::from(p[i] * rect[i + 2]) / 1000.).round_ties_even() as i32).clamp(0, rect[i + 2] - 1))
}
fn crop_size(p: Point, [x, y, w, h]: Rect, max_w: i32, max_h: i32) -> Rect {
    let (cw, ch) = (w.min(max_w), h.min(max_h));
    [
        (p[0] - cw / 2).clamp(x, x + w - cw),
        (p[1] - ch / 2).clamp(y, y + h - ch),
        cw,
        ch,
    ]
}
fn crop(p: Point, bounds: Rect) -> Rect {
    crop_size(p, bounds, 800, 480)
}

fn pass_result(raw: &str) -> Outcome {
    if let Some(p) = parse_point(raw) {
        return Outcome::Point(p);
    }
    if serde_json::from_str::<Value>(raw).is_ok_and(|v| v == json!({"action":"terminate","status":"failure"})) {
        Outcome::Abstained
    } else {
        Outcome::Malformed
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Passes {
    Anchor,
    Field,
    Normal,
}

fn resolve_passes(
    frame: &RawDisplayFrame,
    region: Option<Rect>,
    passes: Passes,
    timing: &mut Value,
    mut query: impl FnMut(Vec<u8>, &mut Value) -> Outcome,
) -> Outcome {
    let Some(bounds) = intersection(frame.rect, region.unwrap_or(frame.rect)) else {
        return Outcome::NoIntersection;
    };
    let protected = |point| frame.protected_rects.iter().any(|&r| contains(r, point));
    let image = buffer_crop(frame, bounds);
    let [_, _, w, _] = image;
    let scale = if w > 2000 && passes != Passes::Anchor { 2 } else { 1 };
    let mut run = |timing: &mut Value, index, rect: Rect, scale: i32, quality| {
        let entry = &mut timing[format!("pass{index}")];
        *entry = json!({"crop":rect,"scale":scale,"raw":null});
        let start = Instant::now();
        let result = match jpeg(
            frame,
            rect,
            (rect[2] / scale).max(1) as usize,
            (rect[3] / scale).max(1) as usize,
            quality,
        ) {
            Ok(jpeg) => query(jpeg, entry),
            Err(e) => Outcome::TransportError(e),
        };
        entry["elapsed_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
        entry["outcome"] = json!(result);
        result
    };
    let first = match run(timing, 1, image, scale, 88) {
        Outcome::Point(p) => p,
        other => return other,
    };
    let initial = pixels(first, bounds);
    if protected(initial) {
        return Outcome::Protected;
    }
    if w <= 1200 || passes == Passes::Anchor {
        timing["reason"] = json!("native");
        return Outcome::Point(initial);
    }
    let coarse = pixels(first, image);
    let rect = crop(coarse, image);
    let second = match run(timing, 2, rect, 1, 92) {
        Outcome::Point(p) => p,
        Outcome::Abstained if passes == Passes::Field => {
            timing["reason"] = json!("field refinement abstained");
            return Outcome::Point(initial);
        }
        other => return other,
    };
    let map_point = |normalized: Point, sub: Rect| {
        let p = pixels(normalized, sub);
        let point = [0, 1].map(|i| {
            let size = frame.pixel_rect()[i + 2];
            let extent = frame.rect[i + 2];
            let offset = if size == extent {
                p[i]
            } else {
                let px = f64::from(sub[i]) + f64::from(normalized[i] * sub[i + 2]) / 1000.;
                (px * f64::from(extent) / f64::from(size)).round_ties_even() as i32
            };
            (frame.rect[i] + offset).clamp(bounds[i], bounds[i] + bounds[i + 2] - 1)
        });
        (p, point)
    };
    let distance = |a: Point, b: Point| {
        [0, 1]
            .into_iter()
            .map(|i| {
                let dp = f64::from(a[i] - b[i]) * f64::from(frame.rect[i + 2]) / f64::from(frame.pixel_rect()[i + 2]);
                dp * dp
            })
            .sum::<f64>()
            .sqrt()
    };
    let (p, point) = map_point(second, rect);
    if protected(point) {
        return Outcome::Protected;
    }
    let max_shift = if scale == 1 { 96. } else { 140. };
    let shift = distance(p, coarse);
    timing["shift_pt"] = json!(shift);
    if second.iter().any(|v| !(16..985).contains(v)) {
        timing["reason"] = json!("edge");
    } else if shift > max_shift {
        timing["reason"] = json!("shift_limit");
    } else {
        // When pass 1 drifted far and pass 2 landed near the crop margin, re-center a tight crop.
        if shift > 32. && second.iter().any(|&v| !(120..=880).contains(&v)) && rect[2] > 400 && rect[3] > 240 {
            let tight = crop_size(p, image, 400, 240);
            match run(timing, 3, tight, 1, 92) {
                Outcome::Point(third) => {
                    let (p3, pt3) = map_point(third, tight);
                    if protected(pt3) {
                        return Outcome::Protected;
                    }
                    let shift3 = distance(p3, p);
                    timing["shift3_pt"] = json!(shift3);
                    if third.iter().all(|v| (16..985).contains(v)) && shift3 <= 64. {
                        timing["reason"] = json!("recentered");
                        return Outcome::Point(pt3);
                    }
                }
                err @ (Outcome::Cancelled | Outcome::Timeout | Outcome::TransportError(_)) => return err,
                _ => {}
            }
        }
        timing["reason"] = json!("refined");
        return Outcome::Point(point);
    }
    Outcome::Point(initial)
}

fn payload(image: Vec<u8>, description: Option<&str>) -> Value {
    let user = json!({"role":"user","content":[
        {"type":"image_url","image_url":{"url":format!("data:image/jpeg;base64,{}",BASE64_STANDARD.encode(image))}},
        {"type":"text","text":description.unwrap_or(verify::PROMPT)}]});
    match description {
        Some(_) => json!({"temperature":0.0,"max_tokens":32,"cache_prompt":true,"grammar":GROUNDER_GBNF,
            "messages":[{"role":"system","content":SYSTEM},user]}),
        None => json!({"temperature":0.0,"max_tokens":24,"cache_prompt":true,"messages":[user]}),
    }
}

fn locate_candidate(
    frame: &RawDisplayFrame,
    region: Option<Rect>,
    passes: Passes,
    desc: &str,
    timing: &mut Value,
    mut query: impl FnMut(Vec<u8>, Option<&str>) -> Result<String, Outcome>,
) -> Outcome {
    let bounds = region.unwrap_or(frame.rect);
    let (crop, target) = if passes == Passes::Anchor {
        let [x, y, w, h] = bounds;
        ([x, y, w.min(1600), h.min(300)], "URL address bar")
    } else {
        (bounds, desc)
    };
    let hit = resolve_passes(frame, Some(crop), passes, timing, |bytes, pass| {
        match query(bytes, Some(target)) {
            Ok(raw) => {
                pass["raw"] = json!(raw);
                pass_result(&raw)
            }
            Err(failure) => failure,
        }
    });
    if passes == Passes::Anchor
        && let Outcome::Point([_, url_y]) = hit
    {
        timing["url_y"] = json!(url_y);
        if !(36..220).contains(&url_y.saturating_sub(bounds[1])) {
            timing["reason"] = json!("implausible address bar height");
            return Outcome::VisualMismatch;
        }
    }
    hit
}

fn verified_point(
    frame: &RawDisplayFrame,
    region: Option<Rect>,
    passes: Passes,
    desc: &str,
    request_text: &str,
    timing: &mut Value,
    mut query: impl FnMut(Vec<u8>, Option<&str>) -> Result<String, Outcome>,
) -> Outcome {
    let mut search = frame.clone();
    let mut excluded = None;
    for retry in [false, true] {
        let candidate = locate_candidate(&search, region, passes, desc, timing, &mut query);
        let Outcome::Point(point) = candidate else {
            return candidate;
        };
        if excluded.is_some_and(|rect| contains(rect, point)) {
            timing["verify_reason"] = json!("repeated rejected point");
            return Outcome::VisualMismatch;
        }
        let start = Instant::now();
        let crop = verify::marked_crop(frame, point, passes == Passes::Anchor);
        let reply = jpeg(&crop, crop.pixel_rect(), crop.width, crop.height, 98)
            .map_err(Outcome::TransportError)
            .and_then(|bytes| query(bytes, None));
        timing["verify_elapsed_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
        timing["verify_point"] = json!(point);
        timing["verify_retry"] = json!(retry);
        let raw = match reply {
            Ok(raw) => raw,
            Err(e) => {
                timing["verify_reason"] = json!(e);
                return e;
            }
        };
        let Some(text) = verify::parse(&raw) else {
            timing["verify_reason"] = json!("malformed read");
            return Outcome::Malformed;
        };
        timing["verify_text"] = json!(text);
        match verify::check(request_text, desc, text) {
            Ok(()) => {
                timing["verify_reason"] = json!("verified");
                return candidate;
            }
            Err(reason) => timing["verify_reason"] = json!(reason),
        }
        if !retry {
            let exclude = verify::exclusion(frame, point);
            crate::media::mask(&mut search, &[exclude]);
            search.protected_rects.truncate(frame.protected_rects.len());
            excluded = Some(exclude);
            timing["excluded"] = json!(exclude);
            let first = std::mem::replace(timing, json!({"verify_retry":true}));
            timing["first_attempt"] = first;
        }
    }
    Outcome::VisualMismatch
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BrowserRole {
    Bookmark,
    Tab,
    BrowserTab,
}

pub(crate) fn browser_role(request: &str) -> Option<BrowserRole> {
    let lower = request.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if words
        .windows(2)
        .any(|p| p == ["page", "tab"] || p == ["scheda", "pagina"])
    {
        return None;
    }
    if words.iter().any(|w| matches!(*w, "bookmark" | "segnalibro")) {
        Some(BrowserRole::Bookmark)
    } else if words
        .windows(2)
        .any(|p| p == ["browser", "tab"] || p == ["scheda", "browser"])
        || words.windows(3).any(|p| p == ["scheda", "del", "browser"])
    {
        Some(BrowserRole::BrowserTab)
    } else if words.iter().any(|w| matches!(*w, "tab" | "scheda")) {
        Some(BrowserRole::Tab)
    } else {
        None
    }
}

fn browser_regions([x, y, w, h]: Rect, url_y: i32, role: BrowserRole) -> (Rect, Option<Rect>) {
    let chrome_h = (url_y - y).max(36);
    let below = |offset| {
        let start = url_y.saturating_add(offset).min(y.saturating_add(h));
        [x, start, w, y.saturating_add(h) - start]
    };
    match role {
        BrowserRole::Bookmark => (below(14), None),
        BrowserRole::Tab | BrowserRole::BrowserTab => {
            let top = [x, y, w, (chrome_h - 14).max(24)];
            (top, (role == BrowserRole::Tab).then(|| below(chrome_h + 10)))
        }
    }
}

fn locate_target(
    frame: &RawDisplayFrame,
    window: Option<&VisibleWindow>,
    desc: &str,
    request: &str,
    timing: &mut Value,
    mut query: impl FnMut(Vec<u8>, Option<&str>) -> Result<String, Outcome>,
) -> Outcome {
    let region = window.map(|w| w.bounds);
    let browser = window.filter(|w| crate::targets::is_browser(w));
    let passes = if browser.is_some() && verify::address_requested(request) {
        Passes::Anchor
    } else if verify::field_requested(request) {
        Passes::Field
    } else {
        Passes::Normal
    };
    let (Some(w), Some(role)) = (browser, browser_role(request)) else {
        return verified_point(frame, region, passes, desc, request, timing, query);
    };
    let mut anchor = json!({});
    let url = locate_candidate(frame, region, Passes::Anchor, desc, &mut anchor, &mut query);
    let Outcome::Point([_, url_y]) = url else {
        timing["address_bar"] = anchor;
        return url;
    };
    let (first, page) = browser_regions(w.bounds, url_y, role);
    let mut hit = if role != BrowserRole::Bookmark && intersection(first, frame.rect).is_none_or(|r| r[3] < 24) {
        Outcome::NoIntersection
    } else {
        verified_point(frame, Some(first), Passes::Normal, desc, request, timing, &mut query)
    };
    if let Some(page) = page
        && matches!(
            hit,
            Outcome::Abstained | Outcome::VisualMismatch | Outcome::NoIntersection
        )
    {
        let top = std::mem::replace(timing, json!({}));
        hit = verified_point(frame, Some(page), Passes::Normal, desc, request, timing, query);
        timing["tab_strip"] = top;
    }
    timing["address_bar"] = anchor;
    if role != BrowserRole::Bookmark
        && let Outcome::Point([_, y]) = hit
        && (url_y - 12..=url_y + (url_y - w.bounds[1]) + 6).contains(&y)
    {
        timing["reason"] = json!("tab inside bookmarks band");
        return Outcome::VisualMismatch;
    }
    hit
}

struct Client {
    socket: PathBuf,
    events: Events,
}
impl Grounder for Client {
    fn locate(
        &self,
        frame: &RawDisplayFrame,
        desc: &str,
        request_text: &str,
        window: Option<&VisibleWindow>,
        deadline: &Deadline,
    ) -> Outcome {
        let start = Instant::now();
        let mut timing = json!({});
        let result = locate_target(frame, window, desc, request_text, &mut timing, |bytes, description| {
            if deadline.cancelled.load(Ordering::Acquire) {
                return Err(Outcome::Cancelled);
            }
            if Instant::now() >= deadline.until {
                return Err(Outcome::Timeout);
            }
            match request(&self.socket, Some(&payload(bytes, description)), deadline) {
                Ok(reply) => reply["choices"][0]["message"]["content"]
                    .as_str()
                    .map(str::to_owned)
                    .ok_or(Outcome::Malformed),
                Err(_) if deadline.cancelled.load(Ordering::Acquire) => Err(Outcome::Cancelled),
                Err(_) if Instant::now() >= deadline.until => Err(Outcome::Timeout),
                Err(e) => Err(Outcome::TransportError(e)),
            }
        });
        timing["frame"] = json!(frame.seq);
        timing["scale"] = json!([
            frame.width as f64 / frame.rect[2] as f64,
            frame.height as f64 / frame.rect[3] as f64
        ]);
        timing["total_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
        if timing["reason"].is_null() {
            timing["reason"] = json!(result)
        }
        self.events
            .telemetry(json!({"event":"grounder","turn_id":deadline.turn_id,"epoch":deadline.epoch,"target":format!("[{}] {desc}",frame.slot()),
            "outcome":result,"timing":timing}));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn locate_with(
        frame: &RawDisplayFrame,
        region: Option<Rect>,
        mut query: impl FnMut(Vec<u8>) -> Result<Option<Point>, String>,
    ) -> Result<(Option<Point>, bool), String> {
        let mut trace = json!({});
        let outcome = resolve_passes(frame, region, Passes::Normal, &mut trace, |data, _| match query(data) {
            Ok(Some(p)) => Outcome::Point(p),
            Ok(None) => Outcome::Abstained,
            Err(e) => Outcome::TransportError(e),
        });
        let point = match outcome {
            Outcome::Point(p) => Some(p),
            Outcome::Abstained | Outcome::NoIntersection => None,
            other => return Err(format!("{other:?}")),
        };
        Ok((point, trace["reason"] == "refined"))
    }
    fn screen() -> RawDisplayFrame {
        RawDisplayFrame {
            protected_rects: vec![],
            display_id: 2,
            name: "DP-3".into(),
            label: "lower".into(),
            rect: [0, 1080, 3440, 1440],
            rgb: vec![0; 3440 * 1440 * 3].into(),
            width: 3440,
            height: 1440,
            seq: 1,
            ts_ms: 0.,
        }
    }
    #[test]
    fn disjoint_region_does_not_query() {
        for r in [[0, 100, 1500, 980], [3440, 1200, 1, 1], [0, 2000, 0, 20]] {
            assert_eq!(locate_with(&screen(), Some(r), |_| panic!()).unwrap(), (None, false));
        }
    }
    #[test]
    fn strict_normalized_coordinates_and_edges() {
        assert_eq!(
            parse_point(r#"{"action":"left_click","coordinate":[999.5,2.5]}"#),
            Some([1000, 2])
        );
        for v in ["[0,1001]", "[0,-1]", "[1]", "[1,true]", "[1,2,3]"] {
            assert!(parse_point(&format!(r#"{{"action":"left_click","coordinate":{v}}}"#)).is_none());
        }
        assert_eq!(pixels([1000, 1000], [760, 0, 1920, 1080]), [2679, 1079]);
        assert_eq!(crop([0, 1080], [0, 1080, 3440, 1440]), [0, 1080, 800, 480]);
    }
    #[test]
    fn scaled_windows_crop_the_right_pixels_and_return_logical_points() {
        for (scale, w, h) in [(0.5, 80, 48), (1.25, 200, 120), (1.5, 240, 144), (2., 320, 192)] {
            let d = DisplayInfo {
                id: 1,
                name: "test".into(),
                origin: [-160, 0],
                width_pt: 160,
                height_pt: 96,
                scale,
            };
            let mut rgb = vec![0; w * h * 3];
            for row in rgb.chunks_exact_mut(w * 3).skip(h / 2) {
                row[w * 3 / 2..].fill(255);
            }
            let mut f = RawDisplayFrame::new(&d, std::slice::from_ref(&d), rgb, 1, 0.).unwrap();
            f.rect = [20, 200, 160, 96];
            let window = [100, 248, 140, 90];
            for (norm, expected) in [
                ([0, 0], [100, 248]),
                ([250, 500], [120, 272]),
                ([1000, 1000], [179, 295]),
            ] {
                let result = locate_with(&f, Some(window), |jpeg| {
                    let img = turbojpeg::decompress(&jpeg, turbojpeg::PixelFormat::RGB).unwrap();
                    assert_eq!((img.width, img.height), (w / 2, h / 2));
                    assert!(img.pixels.iter().all(|v| *v == 255));
                    Ok(Some(norm))
                })
                .unwrap();
                assert_eq!(result, (Some(expected), false));
            }
            let last = buffer_crop(&f, [179, 295, 1, 1]);
            assert_eq!(last[0] + last[2], w as i32);
            assert_eq!(last[1] + last[3], h as i32);
            assert!(last[2] > 0 && last[3] > 0);
        }
    }

    #[test]
    fn scaled_refinement_returns_points_relative_to_the_display() {
        let mut f = screen();
        f.rect = [120, 60, 1720, 720];
        let mut replies = [[500, 500], [750, 250]].into_iter();
        let result = locate_with(&f, Some([320, 160, 1280, 600]), |j| {
            let h = turbojpeg::read_header(&j).unwrap();
            assert_eq!(
                (h.width, h.height),
                if replies.len() == 2 { (1280, 600) } else { (800, 480) }
            );
            Ok(replies.next())
        })
        .unwrap();
        assert_eq!(result, (Some([1060, 400]), true));
    }

    #[test]
    fn two_pass_ultrawide_and_clipped_window() {
        let f = screen();
        let mut sizes = vec![];
        let p = locate_with(&f, None, |j| {
            let h = turbojpeg::read_header(&j).unwrap();
            sizes.push((h.width, h.height));
            Ok(Some([500, 500]))
        })
        .unwrap();
        assert_eq!(sizes, [(1720, 720), (800, 480)]);
        assert_eq!(p, (Some([1720, 1800]), true));
        let p = locate_with(&f, Some([100, 1000, 1200, 300]), |j| {
            let h = turbojpeg::read_header(&j).unwrap();
            assert_eq!((h.width, h.height), (1200, 220));
            Ok(Some([500, 500]))
        })
        .unwrap();
        assert_eq!(p, (Some([700, 1190]), false));
    }
    #[test]
    fn edge_or_large_shift_keeps_first_and_terminate_fails() {
        let f = screen();
        for (next, expected) in [
            (Some([15, 500]), Some([1000, 1500])),
            (Some([500, 985]), Some([1000, 1500])),
            (Some([700, 500]), Some([1000, 1500])),
            (Some([600, 500]), Some([1080, 1500])),
            (None, None),
        ] {
            let mut replies = [Some([500, 500]), next].into_iter();
            let result = locate_with(&f, Some([200, 1200, 1600, 600]), |_| Ok(replies.next().unwrap())).unwrap();
            assert_eq!(result.0, expected);
            assert!(replies.next().is_none());
        }
    }
    #[test]
    fn clamped_crop_center_cannot_authorize_a_large_shift_from_pass_one() {
        let mut replies = [[0, 0], [875, 500]].into_iter();
        let result = locate_with(&screen(), None, |_| Ok(replies.next())).unwrap();
        assert_eq!(result, (Some([0, 1080]), false));
        assert!(replies.next().is_none());
    }

    #[test]
    fn reads_and_writes_share_one_deadline_even_with_data_waiting() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        let mut client = TimedStream {
            stream,
            deadline: Instant::now() + Duration::from_secs(1),
            cancelled: Arc::default(),
        };
        peer.write_all(b"ab").unwrap();
        client.read_exact(&mut [0]).unwrap();
        client.deadline = Instant::now();
        assert_eq!(client.read(&mut [0]).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert_eq!(client.write(b"more").unwrap_err().kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn ambiguous_framing_and_truncated_final_chunks_are_rejected() {
        for headers in [
            "Content-Length: 2\r\ncontent-length: 2",
            "Content-Length: 3\r\nContent-Length: 2",
            "Content-Length: 2\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: chunked\r\nContent-Length: 2",
            "Transfer-Encoding: gzip\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
        ] {
            let body = if headers.contains("chunked") {
                "2\r\n{}\r\n0\r\n\r\n"
            } else {
                "{}"
            };
            let response_bytes = format!("HTTP/1.1 200 OK\r\n{headers}\r\n\r\n{body}");
            assert!(response(response_bytes.as_bytes()).is_err(), "{headers}");
        }
        for tail in ["", "\r", "\n", "xx"] {
            let bytes = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{{}}\r\n0\r\n{tail}");
            assert!(response(bytes.as_bytes()).is_err());
        }
    }

    #[test]
    fn http_length_and_chunked_framing() {
        for msg in [
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3;x=y\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n",
        ] {
            assert_eq!(response(msg.as_bytes()).unwrap(), json!({"a":1}));
        }
        for msg in [
            "HTTP/1.1 503 Busy\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{}",
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\n{}",
        ] {
            assert!(response(msg.as_bytes()).is_err())
        }
    }

    #[test]
    fn typed_failures_and_second_pass_abstention_are_distinct() {
        assert_eq!(
            pass_result(r#"{"action":"terminate","status":"failure"}"#),
            Outcome::Abstained
        );
        assert_eq!(
            pass_result(r#"{"action":"left_click","coordinate":[0,1051]}"#),
            Outcome::Malformed
        );
        assert_eq!(pass_result(""), Outcome::Malformed);
        let frame = screen();
        let mut trace = json!({});
        assert_eq!(
            resolve_passes(&frame, Some([0, 2, 4, 4]), Passes::Normal, &mut trace, |_, _| panic!()),
            Outcome::NoIntersection
        );
        for failure in [
            Outcome::Abstained,
            Outcome::Malformed,
            Outcome::Timeout,
            Outcome::TransportError("broken".into()),
        ] {
            let mut first = true;
            let result = resolve_passes(&frame, None, Passes::Normal, &mut trace, |_, entry| {
                entry["raw"] = json!("diagnostic");
                if std::mem::take(&mut first) {
                    Outcome::Point([500, 500])
                } else {
                    failure.clone()
                }
            });
            assert_eq!(result, failure);
            assert_eq!(trace["pass1"]["scale"], 2);
            assert_eq!(trace["pass2"]["crop"], json!([1320, 480, 800, 480]));
            assert_eq!(trace["pass2"]["raw"], "diagnostic");
            assert!(trace["pass2"]["elapsed_ms"].is_number());
        }
    }
    #[test]
    fn both_grounding_passes_reject_the_panel_even_across_a_large_shift() {
        for (x, count) in [(1720, 1), (1920, 2)] {
            let mut f = screen();
            f.protected_rects.push([x, 1800, 40, 30]);
            let mut calls = 0;
            let result = resolve_passes(&f, None, Passes::Normal, &mut json!({}), |_, _| {
                calls += 1;
                Outcome::Point([if calls == 1 { 500 } else { 750 }, 500])
            });
            assert_eq!(result, Outcome::Protected);
            assert_eq!(calls, count);
        }
    }

    #[test]
    fn ring_and_ticks_preserve_the_interior_and_clip_at_edges() {
        let mut frame = screen();
        Arc::make_mut(&mut frame.rgb).fill(91);
        frame.rect = [200, 500, 1720, 720];
        for (pt, cx, cy) in [([1060, 860], 180, 48), ([200, 500], 0, 0), ([1919, 1219], 358, 94)] {
            let crop = verify::marked_crop(&frame, pt, false);
            assert_eq!(crop.pixel_rect(), [0, 0, 360, 96]);
            for y in 0i32..96 {
                for x in 0i32..360 {
                    let i = (y * 360 + x) as usize * 3;
                    let rgb = &crop.rgb[i..i + 3];
                    let (dx, dy) = (x - cx, y - cy);
                    if dx * dx + dy * dy < 100 || dx.abs() > 18 || dy.abs() > 18 {
                        assert_eq!(rgb, [91, 91, 91]);
                    } else if (dx == 0 && [10, 11, 15, 18].contains(&dy.abs()))
                        || (dy == 0 && [10, 11, 15, 18].contains(&dx.abs()))
                    {
                        assert_eq!(rgb, [255, 0, 128]);
                    }
                }
            }
        }
        assert_eq!(verify::exclusion(&frame, [1060, 860]), [1000, 849, 120, 22]);
        assert!(frame.rgb.iter().all(|v| *v == 91));
        frame.width = 7;
        frame.height = 5;
        frame.rect = [0, 0, 7, 5];
        assert_eq!(verify::marked_crop(&frame, [6, 4], false).rgb.len(), 7 * 5 * 3);
    }

    fn coordinate(x: i32, y: i32) -> String {
        json!({"action":"left_click","coordinate":[x,y]}).to_string()
    }

    const ABSENT: &str = r#"{"action":"terminate","status":"failure"}"#;

    #[test]
    fn only_a_field_can_use_a_blindly_verified_first_pass_after_abstention() {
        let mut frame = screen();
        for (request, desc, read, expected) in [
            (
                "Type into the address bar",
                "address bar",
                "example.org/repo",
                Outcome::Point([423, 1162]),
            ),
            (
                "Scrivi nella barra degli indirizzi",
                "address bar",
                "NONE",
                Outcome::VisualMismatch,
            ),
            (
                "Click the email field",
                "email input",
                "Email",
                Outcome::Point([423, 1162]),
            ),
            (
                "Click the email input",
                "email input",
                "Password",
                Outcome::VisualMismatch,
            ),
            ("Click the email link", "email link", "Email", Outcome::Abstained),
        ] {
            let mut trace = json!({});
            let mut calls = 0;
            let hit = locate_target(&frame, None, desc, request, &mut trace, |_, prompt| {
                calls += 1;
                Ok(match calls {
                    1 | 4 => coordinate(123, 57),
                    2 | 5 => ABSENT.into(),
                    3 => {
                        assert_eq!(prompt, None);
                        read.into()
                    }
                    _ => panic!("unexpected query"),
                })
            });
            assert_eq!(hit, expected, "{request} {trace}");
            assert_eq!(
                calls,
                match expected {
                    Outcome::Point(_) => 3,
                    Outcome::Abstained => 2,
                    _ => 5,
                }
            );
        }
        frame.protected_rects.push([420, 1160, 10, 10]);
        let mut calls = 0;
        let hit = locate_target(
            &frame,
            None,
            "address bar",
            "Click the address bar",
            &mut json!({}),
            |_, _| {
                calls += 1;
                Ok(coordinate(123, 57))
            },
        );
        assert_eq!((calls, hit), (1, Outcome::Protected));
    }

    #[test]
    fn browser_strips_are_logical_and_exclude_the_address_bar_at_each_scale() {
        for (win, url_y, top, bookmark_y, page_y, tab, bookmark) in [
            ([21, 1101, 3398, 1398], 1178, 63, 1192, 1265, [309, 1121], [62, 1213]),
            ([15, 1150, 1698, 1350], 1205, 41, 1219, 1270, [625, 1164], [1402, 1239]),
        ] {
            let (tabs, Some(page)) = browser_regions(win, url_y, BrowserRole::Tab) else {
                panic!()
            };
            let (bookmarks, None) = browser_regions(win, url_y, BrowserRole::Bookmark) else {
                panic!()
            };
            assert_eq!(tabs, [win[0], win[1], win[2], top]);
            assert_eq!(browser_regions(win, url_y, BrowserRole::BrowserTab), (tabs, None));
            assert_eq!((bookmarks[1], page[1]), (bookmark_y, page_y));
            assert!(contains(tabs, tab) && !contains(tabs, bookmark));
            assert!(contains(bookmarks, bookmark) && !contains(bookmarks, tab));
            assert!(!contains(page, bookmark) && contains(page, [603, 1297]));
            for (width, height) in [(3440, 1440), (5160, 2160)] {
                let f = RawDisplayFrame {
                    width,
                    height,
                    rgb: vec![0; width * height * 3].into(),
                    ..screen()
                };
                for region in [tabs, bookmarks, page] {
                    assert!(!contains(region, [win[0], url_y]));
                    let [_, start, _, height] = buffer_crop(&f, region);
                    let url_px = (url_y - f.rect[1]) * f.height as i32 / f.rect[3];
                    assert!(start > url_px || start + height < url_px);
                }
            }
        }
        let (top, Some(page)) = browser_regions([5, 10, 200, 80], 46, BrowserRole::Tab) else {
            panic!()
        };
        assert_eq!(top[3], 24);
        assert_eq!(page[3], 0);
    }

    #[test]
    fn address_bar_uses_one_native_strip_and_a_blind_read() {
        for (app, win, size, scale) in [
            ("brave", [0, 1080, 3440, 1440], (1600, 300), 1),
            ("Brave-Browser", [15, 1150, 1698, 1350], (1600, 300), 1),
            ("firefox", [300, 1120, 810, 250], (810, 250), 1),
            ("chromium", [0, 1080, 1720, 720], (3200, 600), 2),
            ("google-chrome", [100, 1100, 800, 700], (1600, 600), 2),
            ("zen", [50, 1150, 1100, 800], (1100, 300), 1),
        ] {
            let frame = RawDisplayFrame {
                rect: [0, 1080, 3440 / scale, 1440 / scale],
                ..screen()
            };
            let window = VisibleWindow {
                app: app.into(),
                bounds: win,
                ..Default::default()
            };
            for (request, read, ok) in [
                ("Type into the address bar", "“example.org/repo”", true),
                ("Scrivi nella barra degli indirizzi", "localhost", true),
                ("Click the address bar", "Notes", false),
            ] {
                let mut trace = json!({});
                let mut calls = 0;
                let hit = locate_target(
                    &frame,
                    Some(&window),
                    "address bar",
                    request,
                    &mut trace,
                    |bytes, prompt| {
                        calls += 1;
                        let image = turbojpeg::read_header(&bytes).unwrap();
                        if prompt.is_some() {
                            assert_eq!(prompt, Some("URL address bar"));
                            assert_eq!((image.width, image.height), size);
                            Ok(coordinate(250, 200))
                        } else {
                            assert_eq!((image.width, image.height), (720, 96));
                            Ok(read.into())
                        }
                    },
                );
                let point = [win[0] + win[2].min(1600) / 4, win[1] + win[3].min(300) / 5];
                assert_eq!(
                    hit,
                    if ok {
                        Outcome::Point(point)
                    } else {
                        Outcome::VisualMismatch
                    },
                    "{app} {trace}"
                );
                assert_eq!(calls, if ok { 2 } else { 3 });
                assert_eq!(trace["pass1"]["scale"], 1);
                assert!(trace.get("pass2").is_none());
            }
        }
    }

    #[test]
    fn an_unavailable_or_implausible_anchor_never_widens_a_browser_search() {
        let frame = screen();
        let browser = VisibleWindow {
            app: "brave".into(),
            bounds: [15, 1150, 1698, 1350],
            ..Default::default()
        };
        for request in [
            "Click Notes tab",
            "Clicca la scheda Notes",
            "Click Notes bookmark",
            "Type into the address bar",
        ] {
            for (reply, expected) in [
                (Ok(coordinate(164, 53)), Outcome::VisualMismatch),
                (Ok(coordinate(500, 117)), Outcome::VisualMismatch),
                (Ok(coordinate(500, 734)), Outcome::VisualMismatch),
                (Ok(ABSENT.into()), Outcome::Abstained),
                (Ok("bad".into()), Outcome::Malformed),
                (Err(Outcome::Timeout), Outcome::Timeout),
                (Err(Outcome::Protected), Outcome::Protected),
            ] {
                let mut trace = json!({});
                let mut calls = 0;
                let hit = locate_target(&frame, Some(&browser), "Notes", request, &mut trace, |_, prompt| {
                    calls += 1;
                    assert_eq!(prompt, Some("URL address bar"));
                    reply.clone()
                });
                assert_eq!((calls, hit), (1, expected), "{request} {trace}");
            }
        }
    }

    #[test]
    fn clipped_browser_tab_strip_needs_at_least_24_visible_points() {
        let frame = screen();
        for (window_y, anchor, visible) in [(1030, 80, 6), (1040, 146, 24)] {
            let browser = VisibleWindow {
                app: "firefox".into(),
                bounds: [20, window_y, 800, 700],
                ..Default::default()
            };
            let mut calls = 0;
            let hit = locate_target(
                &frame,
                Some(&browser),
                "Notes",
                "Click Notes browser tab",
                &mut json!({}),
                |bytes, prompt| {
                    calls += 1;
                    if prompt == Some("URL address bar") {
                        return Ok(coordinate(500, anchor));
                    }
                    assert_eq!(turbojpeg::read_header(&bytes).unwrap().height, 24);
                    Ok(ABSENT.into())
                },
            );
            if visible < 24 {
                assert_eq!((calls, hit), (1, Outcome::NoIntersection));
            } else {
                assert_eq!((calls, hit), (2, Outcome::Abstained));
            }
        }
    }

    #[test]
    fn tab_search_never_includes_the_bookmark_band_even_at_the_anchor_limits() {
        for offset in 36..220 {
            let win = [40, 100, 850, 600];
            let url_y = win[1] + offset;
            let (top, Some(page)) = browser_regions(win, url_y, BrowserRole::Tab) else {
                panic!()
            };
            assert!(top[3] >= 24);
            for y in url_y - 12..=url_y + offset + 6 {
                assert!(!contains(top, [50, y]) && !contains(page, [50, y]));
            }
            assert!(contains(top, [50, 112]));
            assert!(contains(page, [50, url_y + offset + 10]));
        }
    }

    #[test]
    fn browser_search_uses_the_users_role_and_falls_back_only_to_the_page() {
        let frame = screen();
        let browser = VisibleWindow {
            app: "Brave".into(),
            bounds: [15, 1150, 1698, 1350],
            ..Default::default()
        };
        let anchor = coordinate(130, 183);
        let tab = coordinate(359, 341);
        let bookmark = coordinate(817, 16);
        let page = coordinate(346, 23);
        let point = coordinate(500, 66);
        let edge = coordinate(0, 0);
        for (request, desc, replies, expected, start) in [
            (
                "Click the Reddit tab",
                "Reddit tab",
                vec![&anchor[..], &tab, &edge, "Reddit"],
                Some(1164),
                1150,
            ),
            (
                "Clicca il segnalibro Reddit",
                "Reddit bookmark",
                vec![&anchor, &bookmark, &edge, "Reddit"],
                Some(1239),
                1219,
            ),
            (
                "Click the Reddit bookmark",
                "Reddit bookmark",
                vec![&anchor, &bookmark, &edge, "Reddit"],
                Some(1239),
                1219,
            ),
            (
                "Click the Reddit tab",
                "Reddit tab",
                vec![&anchor, ABSENT, ABSENT],
                None,
                1270,
            ),
            (
                "Click the Reddit browser tab",
                "Reddit tab",
                vec![&anchor, ABSENT],
                None,
                1150,
            ),
            (
                "Clicca la scheda Security",
                "Security tab",
                vec![&anchor, ABSENT, &page, &edge, "Security"],
                Some(1298),
                1270,
            ),
            (
                "Click Security tab",
                "Security tab",
                vec![&anchor, &tab, &edge, "Wrong", ABSENT, &page, &edge, "Security"],
                Some(1298),
                1270,
            ),
            (
                "Click Reddit",
                "Reddit tab",
                vec![&point, &edge, "Reddit"],
                Some(1239),
                1150,
            ),
            (
                "vai su reddit",
                "Reddit bookmark",
                vec![&point, &edge, "Reddit"],
                Some(1239),
                1150,
            ),
            (
                "Click Security page tab",
                "Security tab",
                vec![&point, &edge, "Security"],
                Some(1239),
                1150,
            ),
        ] {
            let mut replies = replies.into_iter();
            let mut trace = json!({});
            let mut prompts = Vec::new();
            let hit = locate_target(&frame, Some(&browser), desc, request, &mut trace, |_, prompt| {
                prompts.push(prompt.map(str::to_owned));
                Ok(replies.next().expect("unexpected extra query").into())
            });
            assert_eq!(replies.len(), 0, "{request} {trace}");
            let y = match hit {
                Outcome::Point([_, y]) => Some(y),
                Outcome::Abstained => None,
                other => panic!("{other:?}"),
            };
            assert_eq!(y, expected, "{request} {trace}");
            assert_eq!(trace["pass1"]["crop"][1], start - frame.rect[1], "{request}");
            assert_eq!(
                prompts
                    .iter()
                    .filter(|p| p.as_deref() == Some("URL address bar"))
                    .count(),
                usize::from(browser_role(request).is_some())
            );
        }
    }

    #[test]
    fn anchor_is_browser_only_and_never_retries_cancellation() {
        let frame = screen();
        for (app, request, first) in [
            ("kitty", "Click Notes tab", "Notes tab"),
            ("firefox", "Click Notes tab", "URL address bar"),
            ("brave-browser", "Click Notes bookmark", "URL address bar"),
            ("brave", "Click Notes", "Notes tab"),
            ("chromium", "Click Notes page tab", "Notes tab"),
            ("zen", "Click Notes table", "Notes tab"),
        ] {
            let window = VisibleWindow {
                app: app.into(),
                bounds: frame.rect,
                ..Default::default()
            };
            let mut count = 0;
            let hit = locate_target(
                &frame,
                Some(&window),
                "Notes tab",
                request,
                &mut json!({}),
                |_, prompt| {
                    count += 1;
                    assert_eq!(prompt, Some(first));
                    Err(Outcome::Cancelled)
                },
            );
            assert_eq!((count, hit), (1, Outcome::Cancelled));
        }
    }

    #[test]
    fn wrong_label_retries_once_on_a_private_mask_and_only_verifies_blindly() {
        let mut f = screen();
        Arc::make_mut(&mut f.rgb).fill(160);
        crate::media::mask(&mut f, &[[1, 1081, 30, 30]]);
        let original = f.clone();
        let desc = "Orchard bookmark";
        for (second_read, expected) in [
            ("Orchard", Outcome::Point([2580, 1800])),
            ("Wrong item", Outcome::VisualMismatch),
            ("decoding audio", Outcome::VisualMismatch),
        ] {
            let mut trace = json!({});
            let mut calls = 0;
            let result = verified_point(
                &f,
                None,
                Passes::Normal,
                desc,
                "Click the Orchard bookmark",
                &mut trace,
                |bytes, target| {
                    calls += 1;
                    let image = turbojpeg::decompress(&bytes, turbojpeg::PixelFormat::RGB).unwrap();
                    if calls % 3 == 0 {
                        assert!(target.is_none());
                        let blind = payload(bytes, target);
                        assert!(!blind.to_string().contains("Orchard"));
                        assert!(blind.get("grammar").is_none());
                        assert_eq!(blind["max_tokens"], 24);
                        assert_eq!(blind["messages"].as_array().unwrap().len(), 1);
                        assert_eq!(blind["messages"][0]["role"], "user");
                        assert_eq!(blind["messages"][0]["content"][1]["text"], verify::PROMPT);
                        assert_eq!((image.width, image.height), (360, 96));
                        return Ok(if calls == 3 { "Another title" } else { second_read }.into());
                    }
                    assert_eq!(target, Some(desc));
                    if matches!(calls, 1 | 4) {
                        let mid = 3 * (image.height / 2 * image.width + image.width / 2);
                        assert_eq!(image.pixels[mid], if calls == 1 { 160 } else { 0 });
                        assert_eq!(image.pixels[mid + 3 * 80], 160);
                        assert_eq!(image.pixels[mid + image.width * 3 * 20], 160);
                        Ok(coordinate(if calls == 1 { 500 } else { 750 }, 500))
                    } else {
                        Ok(coordinate(500, 500))
                    }
                },
            );
            assert_eq!(calls, 6);
            assert_eq!(result, expected);
            assert_eq!(trace["first_attempt"]["verify_text"], "Another title");
            assert_eq!(trace["first_attempt"]["verify_reason"], "label mismatch");
            assert_eq!(trace["verify_retry"], true);
            assert_eq!(trace["verify_text"], second_read.lines().next().unwrap());
            assert!(trace["verify_elapsed_ms"].is_number());
            assert!(Arc::ptr_eq(&f.rgb, &original.rgb));
            assert_eq!(f.protected_rects, original.protected_rects);
            assert_eq!(f.rgb[3 * (720 * f.width + 1720)], 160);
        }
    }

    #[test]
    fn a_repeated_hit_on_the_exclusion_never_dispatches() {
        let f = screen();
        let mut calls = 0;
        let mut timing = json!({});
        let result = verified_point(
            &f,
            Some([0, 1080, 800, 400]),
            Passes::Normal,
            "Orchard",
            "Open Orchard",
            &mut timing,
            |_, desc| {
                calls += 1;
                if desc.is_some() {
                    Ok(coordinate(500, 500))
                } else {
                    Ok("Something else".into())
                }
            },
        );
        assert_eq!(calls, 3);
        assert_eq!(result, Outcome::VisualMismatch);
        assert_eq!(timing["first_attempt"]["verify_reason"], "label mismatch");
        assert!(f.protected_rects.is_empty());
    }

    #[test]
    fn native_and_coarse_fallbacks_also_require_verification_and_propagate_failures() {
        for region in [Some([0, 1080, 800, 400]), None] {
            for (response, expected) in [
                (
                    Ok("Orchard".to_string()),
                    Outcome::Point(if region.is_some() { [400, 1280] } else { [1720, 1800] }),
                ),
                (Ok("Orchard\nlink".into()), Outcome::Malformed),
                (Err(Outcome::Timeout), Outcome::Timeout),
                (Err(Outcome::Cancelled), Outcome::Cancelled),
                (
                    Err(Outcome::TransportError("broken".into())),
                    Outcome::TransportError("broken".into()),
                ),
            ] {
                let mut calls = 0;
                let mut timing = json!({});
                let result = verified_point(
                    &screen(),
                    region,
                    Passes::Normal,
                    "Orchard tab",
                    "Apri Orchard",
                    &mut timing,
                    |_, desc| {
                        calls += 1;
                        if desc.is_none() {
                            return response.clone();
                        }
                        Ok(if calls == 1 {
                            coordinate(500, 500)
                        } else {
                            coordinate(0, 0)
                        })
                    },
                );
                assert_eq!(calls, if region.is_some() { 2 } else { 3 });
                assert_eq!(result, expected);
                assert_eq!(timing["verify_retry"], false);
            }
        }
    }

    #[test]
    fn large_second_pass_shift_recenters_tight_crop_while_small_shift_stays_two_pass() {
        let f = screen();
        // Small shift (<= 32 px): stays strictly 2-pass (0 extra calls).
        let mut small_calls = 0;
        let mut small_timing = json!({});
        let small = resolve_passes(
            &f,
            Some([15, 1150, 1698, 1355]),
            Passes::Normal,
            &mut small_timing,
            |_, _| {
                small_calls += 1;
                if small_calls == 1 {
                    Outcome::Point([375, 68])
                } else {
                    Outcome::Point([500, 200])
                }
            },
        );
        assert_eq!(small_calls, 2);
        assert_eq!(small_timing["reason"], "refined");
        assert!(matches!(small, Outcome::Point(_)));

        // Large shift (> 32 px): runs tight 400x240 pass 3 centered on pass 2 and accepts snapped center.
        let mut big_calls = 0;
        let mut big_timing = json!({});
        let big = resolve_passes(
            &f,
            Some([15, 1150, 1698, 1355]),
            Passes::Normal,
            &mut big_timing,
            |bytes, _| {
                big_calls += 1;
                let image = turbojpeg::read_header(&bytes).unwrap();
                match big_calls {
                    1 => Outcome::Point([375, 68]),
                    2 => {
                        assert_eq!((image.width, image.height), (800, 480));
                        Outcome::Point([454, 82])
                    }
                    3 => {
                        assert_eq!((image.width, image.height), (400, 240));
                        Outcome::Point([456, 44])
                    }
                    _ => panic!("unexpected pass {big_calls}"),
                }
            },
        );
        assert_eq!(big_calls, 3);
        assert_eq!(big_timing["reason"], "recentered");
        assert_eq!(big, Outcome::Point([597, 1161]));
    }
}
