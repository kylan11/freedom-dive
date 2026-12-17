use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::FileTypeExt,
    },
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

#[derive(Clone)]
pub struct Events {
    pub trace: bool,
    output: Arc<dyn Fn(Value) + Send + Sync>,
}
impl Events {
    pub fn new(trace: bool, output: impl Fn(Value) + Send + Sync + 'static) -> Self {
        Self {
            trace,
            output: Arc::new(output),
        }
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
        if self.trace {
            let now = ts_ms();
            if !event["ts_ms"].as_f64().is_some_and(|t| (0.0..=now + 1.).contains(&t)) {
                event["ts_ms"] = json!(now);
            }
        }
        (self.output)(event)
    }
    pub fn telemetry(&self, event: Value) {
        if self.trace {
            self.emit(event)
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
}
