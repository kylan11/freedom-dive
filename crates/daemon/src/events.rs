use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::Arc,
};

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
    pub fn stdout(trace: bool) -> Self {
        Self::new(trace, |event| {
            let _ = writeln!(io::stdout().lock(), "{event}");
        })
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
