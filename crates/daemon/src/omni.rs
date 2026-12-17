use crate::{config::Config, events::ts_ms};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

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
    stop: Arc<AtomicBool>,
}
impl OmniEngine {
    pub fn start(
        config: &Config,
        stop: Arc<AtomicBool>,
        receive: impl Fn(Value) + Send + 'static,
    ) -> Result<Self, String> {
        let mut child = spawn(
            Command::new(&config.omni_bin)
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
        let mut line = serde_json::to_vec(&message).map_err(|e| e.to_string())?;
        line.push(b'\n');
        let mut input = self.input.lock().unwrap();
        let mut bytes = line.as_slice();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !bytes.is_empty() {
            match input.write(bytes) {
                Ok(0) => return Err("Omni pipe closed".into()),
                Ok(n) => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if self.stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                        return Err("Omni pipe stalled".into());
                    }
                    let mut fd = libc::pollfd {
                        fd: input.as_raw_fd(),
                        events: libc::POLLOUT,
                        revents: 0,
                    };
                    unsafe {
                        libc::poll(&mut fd, 1, 5);
                    }
                }
                Err(e) => return Err(format!("Omni pipe: {e}")),
            }
        }
        Ok(())
    }
}
impl Drop for OmniEngine {
    fn drop(&mut self) {
        let _ = self.send(json!({"op":"close"}));
        if wait_for(&mut self.child, Duration::from_secs(2), &self.stop) {
            return;
        }
        terminate(&mut self.child, Duration::from_secs(2), &self.stop)
    }
}
