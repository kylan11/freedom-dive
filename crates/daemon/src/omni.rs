use crate::{
    config::Config,
    events::{Log, ts_ms, write_line},
    types::{DisplayInfo, RawDisplayFrame, display_slots},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Turn {
    pub epoch: u64,
    pub turn_id: u64,
    pub source: &'static str,
}

pub(crate) struct Request {
    pub turn: Turn,
    pub text: String,
    pub focus: Option<String>,
    pub frames: Vec<RawDisplayFrame>,
}

#[derive(Default)]
pub(crate) struct Requests {
    pub epoch: u64,
    next: u64,
    typed: VecDeque<Request>,
    audio: VecDeque<Request>,
    speaking: Option<Request>,
}

impl Requests {
    pub fn reset(&mut self) {
        self.epoch += 1;
        self.typed.clear();
        self.audio.clear();
        self.speaking = None;
    }

    pub fn submit(
        &mut self,
        text: Option<&str>,
        focus: Option<String>,
        frames: Vec<RawDisplayFrame>,
    ) -> Result<Turn, String> {
        self.next += 1;
        let turn = Turn {
            epoch: self.epoch,
            turn_id: self.next,
            source: if text.is_some() { "text" } else { "media" },
        };
        let request = Request {
            turn,
            text: text.unwrap_or_default().into(),
            focus,
            frames,
        };
        if text.is_some() {
            if self.typed.len() >= 16 {
                return Err("request queue full".into());
            }
            self.typed.push_back(request);
        } else {
            if self.audio.len() >= 500 {
                self.audio.pop_front();
            }
            self.audio.push_back(request);
        }
        Ok(turn)
    }

    pub fn bind(&mut self, v: &Value) -> Option<&mut Request> {
        if v["epoch"].as_u64()? != self.epoch {
            return None;
        }
        let id = v["turn_id"].as_u64()?;
        match v["source"].as_str()? {
            "text" => self.typed.front_mut().filter(|r| r.turn.turn_id == id),
            "media" => {
                if v["event"] == "listening" && v["active"] == true && self.speaking.is_none() {
                    let i = self.audio.iter().position(|r| r.turn.turn_id == id)?;
                    self.speaking = self.audio.drain(..=i).next_back();
                }
                self.speaking.as_mut().filter(|r| r.turn.turn_id == id)
            }
            _ => None,
        }
    }

    pub fn take(&mut self, v: &Value) -> Option<Request> {
        let request = self.bind(v)?;
        if request.text.is_empty() && v["op"] != "idle" {
            return None;
        }
        if request.turn.source == "text" {
            self.typed.pop_front()
        } else {
            self.speaking.take()
        }
    }
}

pub fn follow_parent(parent: libc::pid_t) -> io::Result<()> {
    // A parent can exit between fork and prctl.
    unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        if parent <= 1 || libc::getppid() != parent {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
    }
    Ok(())
}

pub(crate) fn spawn(cmd: &mut Command) -> Result<Child, String> {
    let pid = std::process::id() as libc::pid_t;
    unsafe {
        cmd.pre_exec(move || follow_parent(pid));
    }
    cmd.spawn()
        .map_err(|e| format!("{}: {e}", cmd.get_program().to_string_lossy()))
}

pub(crate) fn wait_for(child: &mut Child, timeout: Duration, stop: &AtomicBool) -> bool {
    let start = Instant::now();
    loop {
        if child.try_wait().ok().flatten().is_some() {
            return true;
        }
        if start.elapsed() >= timeout || stop.load(Ordering::Acquire) {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

pub(crate) fn terminate(child: &mut Child, timeout: Duration, stop: &AtomicBool) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    if !wait_for(child, timeout, stop)
        && (!stop.load(Ordering::Acquire) || !wait_for(child, Duration::from_millis(100), &AtomicBool::new(false)))
    {
        let _ = child.kill();
    }
    let _ = child.wait();
}

pub trait Engine: Send + Sync {
    fn send(&self, message: Value) -> Result<(), String>;
}
pub struct OmniEngine {
    input: Mutex<ChildStdin>,
    child: Child,
    stderr: Option<thread::JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}
impl OmniEngine {
    pub(crate) fn start(
        config: &Config,
        displays: &[DisplayInfo],
        log: Option<Arc<Mutex<Log>>>,
        stop: Arc<AtomicBool>,
        receive: impl Fn(Value) + Send + 'static,
    ) -> Result<Self, String> {
        let mut cmd = Command::new(&config.omni_bin);
        if log.is_some() {
            cmd.env("FREEDOM_DIVE_OMNI_TRACE", "1").stderr(Stdio::piped());
        }
        let mut child = spawn(
            cmd.arg(format!("--displays={}", display_slots(displays)?))
                .env("FREEDOM_DIVE_OMNI_MODEL", &config.omni_model)
                .env("FREEDOM_DIVE_OMNI_MMPROJ", &config.omni_mmproj)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped()),
        )?;
        let input = child.stdin.take().unwrap();
        if unsafe { libc::fcntl(input.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
            let reason = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(reason.to_string());
        }
        let stderr = log.map(|log| {
            let mut stream = child.stderr.take().unwrap();
            thread::spawn(move || {
                let mut bytes = [0; 8192];
                loop {
                    match stream.read(&mut bytes) {
                        Ok(0) => break,
                        Ok(n) => log.lock().unwrap().append(&bytes[..n]),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })
        });
        let output = child.stdout.take().unwrap();
        thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let result = line
                    .map_err(|e| e.to_string())
                    .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()));
                match result {
                    Ok(event) => receive(event),
                    Err(message) => {
                        receive(json!({"event":"error","message":message}));
                        return;
                    }
                }
            }
            receive(json!({"event":"error","message":"freedom-dive-omni closed stdout"}));
        });
        Ok(Self {
            input: Mutex::new(input),
            stderr,
            child,
            stop,
        })
    }
}
impl Engine for OmniEngine {
    fn send(&self, mut message: Value) -> Result<(), String> {
        if message["op"] != "close" {
            message["ts_ms"] = json!(ts_ms());
        }
        write_line(&mut *self.input.lock().unwrap(), &message, &self.stop).map_err(|e| format!("Omni pipe: {e}"))
    }
}
impl Drop for OmniEngine {
    fn drop(&mut self) {
        let _ = self.send(json!({"op":"close"}));
        if !wait_for(&mut self.child, Duration::from_secs(2), &self.stop) {
            terminate(&mut self.child, Duration::from_secs(2), &self.stop)
        }
        if let Some(thread) = self.stderr.take() {
            let _ = thread.join();
        }
    }
}
