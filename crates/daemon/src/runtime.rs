use crate::{
    audio::Microphone,
    config::Config,
    coordinator::{Coordinator, Interrupts, Options},
    events::Events,
    grounder::LocalVLMGrounder,
    hyprland::DesktopBackend,
    omni::OmniEngine,
};
use serde_json::Value;
use std::{
    io::{self, BufRead},
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

pub enum Input {
    Command(String),
    Replay(Value),
}
enum Message {
    Engine(Value),
    Line(Result<Input, String>),
    Pcm(u64, Result<Vec<u8>, String>, f64),
    Eof,
}

pub fn signals() -> Result<Arc<Interrupts>, String> {
    let interrupts = Arc::new(Interrupts::default());
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, interrupts.stop.clone()).map_err(|e| e.to_string())?;
    }
    Ok(interrupts)
}

fn control(line: &str) -> bool {
    matches!(line.trim(), "/stop" | "/mic on" | "/mic off")
}

fn stdin_closed(panel: bool, reader: &Interrupts, send: &mpsc::Sender<Message>) {
    if panel {
        reader.stop.store(true, Ordering::Release);
    } else {
        let _ = send.send(Message::Eof);
    }
}

pub enum Source {
    PipeWire(Option<String>),
    Replay,
}

pub fn run<D: DesktopBackend>(
    desktop: D,
    mut options: Options,
    source: Source,
    events: Events,
    interrupts: Arc<Interrupts>,
    decode: impl Fn(&str) -> Result<Input, String> + Send + 'static,
    mut replay: impl FnMut(&mut Coordinator<D>, Value) -> Result<(), String>,
) -> Result<(), String> {
    let config = Config::discover()?;
    options.gap_s = config.gap_s;
    options.chunk_ms = config.chunk_ms;
    let (tx, rx) = mpsc::channel();
    let panel = std::env::var("FREEDOM_DIVE_PANEL").as_deref() == Ok("1");
    let (send, reader) = (tx.clone(), interrupts.clone());
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let cmd = decode(&line);
            if let Ok(Input::Command(s)) = &cmd {
                if s.trim() == "/quit" {
                    reader.stop.store(true, Ordering::Release);
                    return;
                }
                if control(s) {
                    reader.request()
                }
            }
            if send.send(Message::Line(cmd)).is_err() {
                return;
            }
        }
        stdin_closed(panel, &reader, &send);
    });
    let (send, reader) = (tx.clone(), interrupts.clone());
    let engine = Arc::new(OmniEngine::start(
        &config,
        &desktop.displays(),
        interrupts.stop.clone(),
        move |v| {
            if v["event"] == "action" && v["op"] == "cancel" {
                reader.request()
            }
            let _ = send.send(Message::Engine(v));
        },
    )?);
    let mut server = LocalVLMGrounder::start(&config, interrupts.stop.clone())?;
    let mut c = Coordinator::new(
        desktop,
        engine,
        server.client(events.clone()),
        events,
        interrupts.clone(),
        options,
    );
    let mut device = None;
    let mut generation = 0u64;
    let startup = Instant::now();
    let mut live = false;
    let mut early = std::collections::VecDeque::new();
    let mut eof = None;
    while !interrupts.stop.load(Ordering::Acquire) {
        server.check()?;
        if !live && startup.elapsed() > Duration::from_secs(120) {
            return Err("Omni startup timed out".into());
        }
        if live {
            c.tick()?;
            if let Source::PipeWire(node) = &source
                && c.mic() != device.is_some()
            {
                generation += 1;
                device = if c.mic() {
                    let send = tx.clone();
                    Some(Microphone::start(node.as_deref(), move |pcm, at| {
                        send.send(Message::Pcm(generation, pcm, at)).is_ok()
                    })?)
                } else {
                    None
                };
            }
            if let Some(at) = eof {
                if c.waiting() {
                    c.command("/stop")?
                }
                if !c.busy() && device.is_none() && Instant::now().duration_since(at) > Duration::from_millis(300) {
                    break;
                }
            }
        }
        let message = if live && let Some(m) = early.pop_front() {
            m
        } else {
            match rx.recv_timeout(Duration::from_millis(5)) {
                Ok(m) => m,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("event stream disconnected".into()),
            }
        };
        match message {
            Message::Engine(v) if v["event"] == "ready" => {
                live = true;
                c.start()?;
            }
            Message::Engine(v) => {
                let cancel = v["event"] == "action" && v["op"] == "cancel";
                c.engine_event(v)?;
                if cancel {
                    interrupts.handled()
                }
            }
            m if !live => early.push_back(m),
            Message::Line(Ok(Input::Command(line))) => {
                c.command(&line)?;
                if control(&line) {
                    interrupts.handled()
                }
            }
            Message::Line(Ok(Input::Replay(value))) => {
                if let Err(e) = replay(&mut c, value) {
                    c.events.reject(&e)
                }
            }
            Message::Line(Err(e)) => c.events.reject(&e),
            Message::Pcm(id, pcm, at) => {
                if id == generation && device.is_some() {
                    c.pcm(&pcm?, 24000, at)?
                }
            }
            Message::Eof => eof = Some(Instant::now()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_eof_stops_immediately_while_cli_can_continue_listening() {
        let (tx, rx) = mpsc::channel();
        let interrupts = Interrupts::default();
        stdin_closed(false, &interrupts, &tx);
        assert!(matches!(rx.try_recv(), Ok(Message::Eof)));
        assert!(!interrupts.cancelled());
        stdin_closed(true, &interrupts, &tx);
        assert!(interrupts.cancelled());
        assert!(rx.try_recv().is_err());
    }
}
