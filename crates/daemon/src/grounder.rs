use crate::{
    config::Config,
    events::Events,
    media::jpeg,
    omni::{spawn, terminate},
    types::*,
};
use base64::prelude::*;
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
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

pub trait Grounder: Send + Sync {
    fn locate(&self, frame: &RawDisplayFrame, desc: &str, region: Option<Rect>) -> Result<Option<Point>, String>;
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
                    "2048",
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
            if server.socket.exists() && request(&server.socket, None).is_ok_and(|v| v["status"] == "ok") {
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
        let (key, value) = line.trim().split_once(':').ok_or("invalid HTTP header")?;
        if key.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().map_err(err)?)
        }
        if key.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.trim().eq_ignore_ascii_case("chunked")
        }
    }
    let mut body = Vec::new();
    loop {
        let n = if chunked {
            line.clear();
            reader.read_line(&mut line).map_err(err)?;
            usize::from_str_radix(line.trim().split(';').next().unwrap(), 16).map_err(err)?
        } else {
            length.ok_or("missing HTTP length")?
        };
        if n > LIMIT - body.len() {
            return Err(err("response too large"));
        }
        if n == 0 {
            break;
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
    }
    serde_json::from_slice(&body).map_err(err)
}

fn request(socket: &Path, payload: Option<&Value>) -> Result<Value, String> {
    let mut s = UnixStream::connect(socket).map_err(err)?;
    let (line, body, timeout) = match payload {
        Some(p) => (
            "POST /v1/chat/completions",
            serde_json::to_vec(p).map_err(err)?,
            Duration::from_secs(15),
        ),
        None => ("GET /health", vec![], Duration::from_millis(100)),
    };
    s.set_read_timeout(Some(timeout)).map_err(err)?;
    s.set_write_timeout(Some(timeout)).map_err(err)?;
    write!(s,"{line} HTTP/1.1\r\nHost: local\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",body.len()).map_err(err)?;
    s.write_all(&body).map_err(err)?;
    response(BufReader::new(s.take((LIMIT * 2) as u64)))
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

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = a[0].saturating_add(a[2]).min(b[0].saturating_add(b[2]));
    let bottom = a[1].saturating_add(a[3]).min(b[1].saturating_add(b[3]));
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}
fn pixels(p: Point, rect: Rect) -> Point {
    [0, 1]
        .map(|i| rect[i] + ((f64::from(p[i] * rect[i + 2]) / 1000.).round_ties_even() as i32).clamp(0, rect[i + 2] - 1))
}
fn crop(p: Point, [x, y, w, h]: Rect) -> Rect {
    let (cw, ch) = (w.min(800), h.min(480));
    [
        (p[0] - cw / 2).clamp(x, x + w - cw),
        (p[1] - ch / 2).clamp(y, y + h - ch),
        cw,
        ch,
    ]
}

fn locate_with(
    frame: &RawDisplayFrame,
    region: Option<Rect>,
    mut query: impl FnMut(Vec<u8>) -> Result<Option<Point>, String>,
) -> Result<(Option<Point>, bool), String> {
    let Some(bounds) = intersection(frame.rect, region.unwrap_or(frame.rect)) else {
        return Ok((None, false));
    };
    let [_, _, w, h] = bounds;
    let scale = if w > 2000 { 2 } else { 1 };
    let view = jpeg(frame, bounds, (w / scale) as usize, (h / scale).max(1) as usize, 88)?;
    let Some(first) = query(view)? else {
        return Ok((None, false));
    };
    let first = pixels(first, bounds);
    if w > 1200 {
        let rect = crop(first, bounds);
        let [x, y, cw, ch] = rect;
        let Some(second) = query(jpeg(frame, rect, cw as usize, ch as usize, 92)?)? else {
            return Ok((None, false));
        };
        if second.iter().all(|v| (16..985).contains(v)) {
            let p = pixels(second, rect);
            let distance = |q: Point| (q[0] - p[0]).pow(2) + (q[1] - p[1]).pow(2);
            if distance(first).min(distance([x + cw / 2, y + ch / 2])) <= 320 * 320 {
                return Ok((Some(p), true));
            }
        }
    }
    Ok((Some(first), false))
}

struct Client {
    socket: PathBuf,
    events: Events,
}
impl Grounder for Client {
    fn locate(&self, frame: &RawDisplayFrame, desc: &str, region: Option<Rect>) -> Result<Option<Point>, String> {
        if desc.trim().is_empty() {
            return Ok(None);
        }
        let start = Instant::now();
        let mut timing = json!({});
        let mut pass = 0;
        let (point, refined) = locate_with(frame, region, |bytes| {
            let payload = json!({"temperature":0.0,"max_tokens":32,"cache_prompt":true,"grammar":GROUNDER_GBNF,
                "messages":[{"role":"system","content":SYSTEM},{"role":"user","content":[
                    {"type":"image_url","image_url":{"url":format!("data:image/jpeg;base64,{}",BASE64_STANDARD.encode(bytes))}},
                    {"type":"text","text":desc}]}]});
            let t = Instant::now();
            let reply = request(&self.socket, Some(&payload))?;
            let raw = reply["choices"][0]["message"]["content"]
                .as_str()
                .ok_or("missing grounder reply")?;
            pass += 1;
            timing[format!("pass{pass}_ms")] = json!(t.elapsed().as_secs_f64() * 1000.);
            timing[format!("raw{pass}")] = json!(raw);
            Ok(parse_point(raw))
        })?;
        timing["refined"] = json!(refined);
        timing["total_ms"] = json!(start.elapsed().as_secs_f64() * 1000.);
        self.events.telemetry(
            json!({"event":"grounder","target":format!("[{}] {desc}",frame.slot()),"point":point,"timing":timing}),
        );
        Ok(point)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen() -> RawDisplayFrame {
        RawDisplayFrame {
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
            (Some([950, 500]), Some([1000, 1500])),
            (Some([900, 500]), Some([1320, 1500])),
            (None, None),
        ] {
            let mut replies = [Some([500, 500]), next].into_iter();
            let result = locate_with(&f, Some([200, 1200, 1600, 600]), |_| Ok(replies.next().unwrap())).unwrap();
            assert_eq!(result.0, expected);
            assert!(replies.next().is_none());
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
}
