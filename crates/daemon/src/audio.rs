use crate::{
    events::ts_ms,
    omni::{Engine, Requests, spawn},
};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde_json::json;
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    thread,
};

pub fn resample_pcm16(pcm: &[u8], rate: u32) -> Result<Vec<i16>, String> {
    if rate == 0 || !pcm.len().is_multiple_of(2) {
        return Err("invalid PCM16 block".into());
    }
    let samples: Vec<_> = pcm.as_chunks::<2>().0.iter().copied().map(i16::from_le_bytes).collect();
    if samples.is_empty() || rate == 16000 {
        return Ok(samples);
    }
    let count = (samples.len() * 16000 / rate as usize).max(1);
    let ratio = rate as f64 / 16000.;
    Ok((0..count)
        .map(|i| {
            let x = i as f64 * ratio;
            let j = x as usize;
            let a = samples[j] as f64;
            let b = samples[(j + 1).min(samples.len() - 1)] as f64;
            (a + (b - a) * x.fract()) as i16
        })
        .collect())
}

pub struct Audio {
    pub active: bool,
    chunk_ms: usize,
    samples: Vec<i16>,
}
impl Audio {
    pub fn new(chunk_ms: usize, active: bool) -> Self {
        assert!(chunk_ms > 0);
        Self {
            active,
            chunk_ms,
            samples: vec![],
        }
    }
    pub fn reset(&mut self, active: bool) {
        self.samples.clear();
        self.active = active;
    }
    pub(crate) fn push(
        &mut self,
        pcm: &[u8],
        rate: u32,
        engine: &dyn Engine,
        requests: &mut Requests,
        focus: Option<String>,
    ) -> Result<(), String> {
        if !self.active {
            return Ok(());
        }
        self.samples.extend(resample_pcm16(pcm, rate)?);
        let (blocks, remainder) = self.samples.as_chunks::<320>();
        for block in blocks {
            let bytes = block.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
            let turn = requests.submit(None, focus.clone(), vec![])?;
            engine.send(
                json!({"op":"audio","turn_id":turn.turn_id,"epoch":turn.epoch,"source":turn.source,
                "chunk_ms":self.chunk_ms,"pcm_b64":BASE64_STANDARD.encode(bytes)}),
            )?;
        }
        let sent = self.samples.len() - remainder.len();
        self.samples.drain(..sent);
        Ok(())
    }
}

pub struct Microphone(Child);
impl Microphone {
    pub fn start(
        source: Option<&str>,
        mut submit: impl FnMut(Result<Vec<u8>, String>, f64) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let mut cmd = Command::new("pw-record");
        cmd.args([
            "--raw",
            "--rate=24000",
            "--channels=1",
            "--format=s16",
            "--latency=20ms",
        ]);
        if let Some(node) = source {
            cmd.arg(format!("--target={node}"));
        }
        let mut child = spawn(cmd.arg("-").stdin(Stdio::null()).stdout(Stdio::piped()))?;
        let mut pipe = child.stdout.take().unwrap();
        thread::spawn(move || {
            loop {
                let mut block = vec![0; 960];
                if let Err(e) = pipe.read_exact(&mut block) {
                    submit(Err(format!("microphone disconnected: {e}")), ts_ms());
                    break;
                }
                if !submit(Ok(block), ts_ms()) {
                    break;
                }
            }
        });
        Ok(Self(child))
    }
}
impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_linear_interpolation_truncates_towards_zero() {
        let bytes = [-32768i16, 32767, -32768, -101, -3, 6]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(resample_pcm16(&bytes, 24000).unwrap(), [-32768, 0, -101, 1]);
        assert_eq!(resample_pcm16(&[0; 960], 24000).unwrap().len(), 320);
        assert!(resample_pcm16(&[0], 24000).is_err());
    }
    #[test]
    fn mute_unmute_and_stop_discard_partial_chunks() {
        struct Sink(std::sync::Mutex<Vec<usize>>);
        impl Engine for Sink {
            fn send(&self, msg: serde_json::Value) -> Result<(), String> {
                let v = BASE64_STANDARD.decode(msg["pcm_b64"].as_str().unwrap()).unwrap();
                assert!(v.iter().all(|b| *b == 0));
                self.0.lock().unwrap().push(v.len());
                Ok(())
            }
        }
        let sink = Sink(Default::default());
        let mut requests = Requests::default();
        let mut a = Audio::new(350, true);
        a.push(&[1; 480], 24000, &sink, &mut requests, None).unwrap();
        a.reset(false);
        a.push(&[2; 960], 24000, &sink, &mut requests, None).unwrap();
        a.reset(true);
        a.push(&[3; 480], 24000, &sink, &mut requests, None).unwrap();
        a.reset(true);
        for _ in 0..1 {
            a.push(&[0; 480], 24000, &sink, &mut requests, None).unwrap()
        }
        assert!(sink.0.lock().unwrap().is_empty());
        a.push(&[0; 480], 24000, &sink, &mut requests, None).unwrap();
        assert_eq!(*sink.0.lock().unwrap(), [640]);
        assert_eq!(a.samples.len(), 0);
    }
}
