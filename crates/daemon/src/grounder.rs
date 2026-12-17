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
}

impl TimedStream {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for TimedStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf)
    }
}

impl Write for TimedStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn request(socket: &Path, payload: Option<&Value>) -> Result<Value, String> {
    let deadline = Instant::now()
        + if payload.is_some() {
            Duration::from_secs(15)
        } else {
            Duration::from_millis(100)
        };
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
    let mut s = TimedStream { stream, deadline };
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

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = a[0].saturating_add(a[2]).min(b[0].saturating_add(b[2]));
    let bottom = a[1].saturating_add(a[3]).min(b[1].saturating_add(b[3]));
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}
fn buffer_crop(frame: &RawDisplayFrame, bounds: Rect) -> Rect {
    let mut rect = [0; 4];
    for (i, size) in [frame.width, frame.height].into_iter().enumerate() {
        let extent = frame.rect[i + 2] as usize;
        let start = (bounds[i] - frame.rect[i]) as usize;
        let end = start + bounds[i + 2] as usize;
        // Include partial edge pixels of the clipped logical window.
        let lo = start * size / extent;
        let hi = (end * size).div_ceil(extent);
        rect[i] = lo as i32;
        rect[i + 2] = (hi - lo) as i32;
    }
    rect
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
    let image = buffer_crop(frame, bounds);
    let [_, _, w, h] = image;
    let scale = if w > 2000 { 2 } else { 1 };
    let view = jpeg(frame, image, (w / scale) as usize, (h / scale).max(1) as usize, 88)?;
    let Some(first) = query(view)? else {
        return Ok((None, false));
    };
    if w > 1200 {
        let coarse = pixels(first, image);
        let rect = crop(coarse, image);
        let [_, _, cw, ch] = rect;
        let Some(second) = query(jpeg(frame, rect, cw as usize, ch as usize, 92)?)? else {
            return Ok((None, false));
        };
        if second.iter().all(|v| (16..985).contains(v)) {
            let p = pixels(second, rect);
            // Measure refinement shift in logical points so high-DPI displays keep the same physical tolerance
            // while native-scale crops cannot jump onto an adjacent toolbar control.
            let max_shift = if scale == 1 { 96.0 } else { 140.0 };
            let logical_shift_sq: f64 = [0, 1]
                .into_iter()
                .map(|i| {
                    let dp = f64::from(p[i] - coarse[i]) * f64::from(frame.rect[i + 2])
                        / f64::from(frame.pixel_rect()[i + 2]);
                    dp * dp
                })
                .sum();
            if logical_shift_sq <= max_shift * max_shift {
                let point = [0, 1].map(|i| {
                    let size = frame.pixel_rect()[i + 2];
                    let extent = frame.rect[i + 2];
                    let offset = if size == extent {
                        p[i]
                    } else {
                        let px = f64::from(rect[i]) + f64::from(second[i] * rect[i + 2]) / 1000.;
                        (px * f64::from(extent) / f64::from(size)).round_ties_even() as i32
                    };
                    (frame.rect[i] + offset).clamp(bounds[i], bounds[i] + bounds[i + 2] - 1)
                });
                return Ok((Some(point), true));
            }
        }
    }
    Ok((Some(pixels(first, bounds)), false))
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
}
