use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::FileTypeExt,
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) fn write_line(out: &mut (impl Write + AsRawFd), event: &Value, stop: &AtomicBool) -> io::Result<()> {
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    let mut bytes = line.as_slice();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !bytes.is_empty() {
        match out.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::BrokenPipe.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if stop.load(Ordering::Acquire) || Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let mut fd = libc::pollfd {
                    fd: out.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                unsafe {
                    libc::poll(&mut fd, 1, 5);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn ts_ms() -> f64 {
    gio::glib::monotonic_time() as f64 / 1000.
}

const LOG_LIMIT: usize = 8 * 1024 * 1024;

pub(crate) struct Log {
    file: File,
    remaining: usize,
}

impl Log {
    fn open(dir: &Path, stem: &str, extension: &str) -> io::Result<Self> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        let metadata = dir.symlink_metadata()?;
        if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        let path = dir.join(format!("{stem}.{extension}"));
        let previous = dir.join(format!("{stem}.prev.{extension}"));
        if let Ok(metadata) = path.symlink_metadata() {
            if !metadata.is_file() || metadata.nlink() != 1 || metadata.uid() != unsafe { libc::geteuid() } {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            fs::rename(&path, previous)?;
        }
        let file = OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)?;
        Ok(Self {
            file,
            remaining: LOG_LIMIT,
        })
    }

    pub(crate) fn append(&mut self, data: &[u8]) {
        if data.len() > self.remaining || self.file.write_all(data).is_err() {
            self.remaining = 0;
        } else {
            self.remaining -= data.len();
        }
    }
}

#[derive(Clone)]
pub struct Events {
    pub trace: bool,
    log: Option<Arc<Mutex<Log>>>,
    pub(crate) omni_log: Option<Arc<Mutex<Log>>>,
    output: Arc<dyn Fn(Value) + Send + Sync>,
}
impl Events {
    pub fn new(trace: bool, output: impl Fn(Value) + Send + Sync + 'static) -> Self {
        Self {
            trace,
            log: None,
            omni_log: None,
            output: Arc::new(output),
        }
    }
    pub fn live(mut self) -> Result<Self, String> {
        if std::env::var("FREEDOM_DIVE_LOG").as_deref() != Ok("0") {
            let state = std::env::var_os("XDG_STATE_HOME")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME")
                        .filter(|p| !p.is_empty())
                        .map(|p| PathBuf::from(p).join(".local/state"))
                })
                .ok_or("missing state directory")?;
            self.logs(&state.join("freedom-dive"))
                .map_err(|e| format!("session logs: {e}"))?;
        }
        Ok(self)
    }
    fn logs(&mut self, dir: &Path) -> io::Result<()> {
        self.log = Some(Arc::new(Mutex::new(Log::open(dir, "session", "jsonl")?)));
        self.omni_log = Some(Arc::new(Mutex::new(Log::open(dir, "omni", "log")?)));
        Ok(())
    }
    pub fn stdout(trace: bool, stop: Arc<AtomicBool>) -> Result<Self, String> {
        let fd = io::stdout().as_fd().try_clone_to_owned().map_err(|e| e.to_string())?;
        Self::writer(trace, File::from(fd), stop).map_err(|e| e.to_string())
    }
    fn writer(trace: bool, output: File, stop: Arc<AtomicBool>) -> io::Result<Self> {
        if output.metadata()?.file_type().is_fifo() {
            let fd = output.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let output = Mutex::new(output);
        Ok(Self::new(trace, move |event| {
            if let Err(e) = write_line(&mut *output.lock().unwrap(), &event, &stop)
                && matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::TimedOut)
            {
                stop.store(true, Ordering::Release);
            }
        }))
    }
    pub fn emit(&self, mut event: Value) {
        self.record(&mut event);
        (self.output)(event)
    }
    fn record(&self, event: &mut Value) {
        if self.trace || self.log.is_some() {
            let now = ts_ms();
            if !event["ts_ms"].as_f64().is_some_and(|t| (0.0..=now + 1.).contains(&t)) {
                event["ts_ms"] = json!(now);
            }
        }
        if let Some(log) = &self.log {
            let mut line = event.to_string().into_bytes();
            line.push(b'\n');
            log.lock().unwrap().append(&line);
        }
    }
    pub fn telemetry(&self, mut event: Value) {
        if self.trace {
            self.emit(event)
        } else {
            self.record(&mut event)
        }
    }
    pub fn activity(&self, who: &str, active: bool, interrupted: bool) {
        self.emit(json!({"event":"activity","data":{"who":who,"active":active,"interrupted":interrupted}}));
    }
    pub fn reject(&self, error: &str) {
        self.emit(json!({"event":"rejected","error":error}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;

    #[test]
    fn closed_consumer_signals_clean_shutdown() {
        let (reader, writer) = io::pipe().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let events = Events::writer(false, File::from(OwnedFd::from(writer)), stop.clone()).unwrap();
        events.reject("first");
        assert!(!stop.load(Ordering::Acquire));
        drop(reader);
        events.reject("second");
        assert!(stop.load(Ordering::Acquire));
    }

    #[test]
    fn full_output_pipe_honors_shutdown() {
        let (_reader, writer) = io::pipe().unwrap();
        let stop = Arc::new(AtomicBool::new(true));
        let events = Events::writer(false, File::from(OwnedFd::from(writer)), stop).unwrap();
        events.reject(&"x".repeat(1024 * 1024));
    }

    #[test]
    fn private_live_logs_rotate_and_stop_at_whole_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("freedom-dive");
        let mut events = Events::new(false, |_| panic!("telemetry reached stdout"));
        assert!(!path.exists());
        events.logs(&path).unwrap();
        events.telemetry(json!({"event":"grounder","raw":"one"}));
        events.omni_log.as_ref().unwrap().lock().unwrap().append(b"trace");
        events.log.as_ref().unwrap().lock().unwrap().remaining = 5;
        events.telemetry(json!({"event":"overflow"}));
        drop(events);
        let mut next = Events::new(false, |_| {});
        next.logs(&path).unwrap();
        for f in ["session.jsonl", "session.prev.jsonl", "omni.log", "omni.prev.log"] {
            assert_eq!(fs::metadata(path.join(f)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(fs::read(path.join("omni.prev.log")).unwrap(), b"trace");
        let previous = fs::read_to_string(path.join("session.prev.jsonl")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&previous).unwrap()["raw"], "one");
        assert_eq!(fs::metadata(path.join("session.jsonl")).unwrap().len(), 0);
    }
    #[test]
    fn refuses_linked_log_targets() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("existing");
        fs::write(&file, b"unchanged").unwrap();
        std::os::unix::fs::symlink(&file, dir.path().join("session.jsonl")).unwrap();
        assert!(Log::open(dir.path(), "session", "jsonl").is_err());
        assert_eq!(fs::read(file).unwrap(), b"unchanged");
    }
}
