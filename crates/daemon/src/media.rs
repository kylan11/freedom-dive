use crate::types::*;
use base64::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use turbojpeg::{Image, PixelFormat, Subsamp};

fn spans(src: usize, dst: usize) -> Vec<std::ops::Range<usize>> {
    let edge = |i: usize| (2 * i * src + dst) / (2 * dst);
    (0..dst)
        .map(|i| {
            let lo = edge(i).min(src - 1);
            lo..edge(i + 1).max(lo + 1)
        })
        .collect()
}

// Round each axis independently to match the reference BOX filter.
fn resize(frame: &RawDisplayFrame, rect: Rect, width: usize, height: usize) -> Vec<u8> {
    let [x, y, w, h] = rect;
    let (x, y) = (x as usize, y as usize);
    let xs = spans(w as usize, width);
    let mut dst = Vec::with_capacity(width * height * 3);
    let mut sum = vec![[0u32; 3]; width];
    for ys in spans(h as usize, height) {
        sum.fill([0; 3]);
        let n = ys.len() as u32;
        for row in ys {
            let start = ((row + y) * frame.width + x) * 3;
            let src = &frame.rgb[start..start + 3 * w as usize];
            for (s, r) in sum.iter_mut().zip(&xs) {
                let count = r.len() as u32;
                let mut rgb = [count / 2; 3];
                for p in src[3 * r.start..3 * r.end].as_chunks::<3>().0 {
                    for i in 0..3 {
                        rgb[i] += p[i] as u32;
                    }
                }
                for i in 0..3 {
                    s[i] += rgb[i] / count;
                }
            }
        }
        for pixel in &sum {
            dst.extend(pixel.map(|v| ((v + n / 2) / n) as u8));
        }
    }
    dst
}

/// The crop is in buffer pixels, relative to this output.
pub fn jpeg(frame: &RawDisplayFrame, rect: Rect, width: usize, height: usize, quality: i32) -> Result<Vec<u8>, String> {
    let [x, y, w, h] = rect;
    if w <= 0
        || h <= 0
        || !contains(frame.pixel_rect(), [x, y])
        || !contains(frame.pixel_rect(), [x.saturating_add(w - 1), y.saturating_add(h - 1)])
        || width == 0
        || height == 0
        || width > w as usize
        || height > h as usize
    {
        return Err("invalid crop".into());
    }
    let resized;
    let (pixels, pitch) = if (width, height) == (w as usize, h as usize) {
        let start = 3 * (y as usize * frame.width + x as usize);
        (&frame.rgb[start..], frame.width * 3)
    } else {
        resized = resize(frame, rect, width, height);
        (&resized[..], width * 3)
    };
    turbojpeg::compress(
        Image {
            pixels,
            width,
            pitch,
            height,
            format: PixelFormat::RGB,
        },
        quality,
        Subsamp::Sub2x2,
    )
    .map(|buf| buf.to_vec())
    .map_err(|e| e.to_string())
}

pub fn luma(frame: &RawDisplayFrame) -> Vec<u8> {
    resize(frame, frame.pixel_rect(), 80, 45)
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| ((19595 * p[0] as u32 + 38470 * p[1] as u32 + 7471 * p[2] as u32 + 32768) >> 16) as u8)
        .collect()
}

fn changed(prev: &[u8], now: &[u8]) -> bool {
    if prev.len() != now.len() {
        return true;
    }
    let mut total = 0;
    for (&a, &b) in prev.iter().zip(now) {
        let d = a.abs_diff(b);
        if d >= 24 {
            return true;
        }
        total += d as usize;
    }
    total >= now.len() * 2
}

fn encode(f: &RawDisplayFrame) -> Result<Value, String> {
    let (w, h) = if f.width > 2000 { (1280., 540.) } else { (800., 450.) };
    let ratio = (w / f.width as f64).min(h / f.height as f64).min(1.0);
    let [w, h] = [f.width, f.height].map(|n| ((n as f64 * ratio).round() as usize).max(1));
    let bytes = jpeg(f, f.pixel_rect(), w, h, 80)?;
    Ok(json!({"op":"frame","display":f.slot(),"w":w,"h":h,"jpeg_b64":BASE64_STANDARD.encode(bytes)}))
}

#[derive(Default)]
struct Pace {
    sent: Vec<u8>,
    due: f64,
    pending: Option<(RawDisplayFrame, Vec<u8>)>,
}

pub struct Frames {
    gap_ms: f64,
    slots: BTreeMap<u32, Pace>,
    pub latest: BTreeMap<u32, (RawDisplayFrame, Vec<VisibleWindow>)>,
}

impl Frames {
    pub fn new(gap_s: f64) -> Self {
        Self {
            gap_ms: gap_s * 1000.,
            slots: BTreeMap::new(),
            latest: BTreeMap::new(),
        }
    }
    pub fn observe(&mut self, frame: RawDisplayFrame, windows: &[VisibleWindow]) {
        let slot = self.slots.entry(frame.display_id).or_default();
        let sample = luma(&frame);
        slot.pending = changed(&slot.sent, &sample).then(|| (frame.clone(), sample));
        self.latest.insert(frame.display_id, (frame, windows.to_vec()));
    }
    pub fn expedite(&mut self) {
        for p in self.slots.values_mut() {
            p.due = 0.;
        }
    }
    pub fn flush(&mut self, now: f64, mut send: impl FnMut(Value) -> Result<(), String>) -> Result<bool, String> {
        let mut sent = false;
        for p in self.slots.values_mut() {
            if now >= p.due
                && let Some((frame, sample)) = &p.pending
            {
                send(encode(frame)?)?;
                p.sent = sample.clone();
                p.due = now + self.gap_ms;
                p.pending = None;
                sent = true;
            }
        }
        Ok(sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(id: u32, color: u8) -> RawDisplayFrame {
        RawDisplayFrame {
            display_id: id,
            name: format!("DP-{id}"),
            label: if id == 1 { "upper" } else { "lower" }.into(),
            rect: [0, 0, 160, 90],
            rgb: vec![color; 160 * 90 * 3].into(),
            width: 160,
            height: 90,
            seq: 1,
            ts_ms: 0.,
        }
    }
    #[test]
    fn box_luma_and_thresholds() {
        let mut f = frame(1, 0);
        Arc::make_mut(&mut f.rgb)[..3].copy_from_slice(&[255, 0, 0]);
        let sample = luma(&f);
        assert_eq!(sample.len(), 3600);
        assert_eq!(sample[0], 19);
        assert!(sample[1..].iter().all(|v| *v == 0));
        let base = vec![0; 3600];
        let mut small = vec![1; 3600];
        small[0] = 23;
        assert!(!changed(&base, &small));
        small[0] = 24;
        assert!(changed(&base, &small));
        assert!(changed(&base, &vec![2; 3600]));
    }
    use std::sync::Arc;
    #[test]
    fn independent_pacing_flushes_latest_and_discards_reverted_change() {
        let mut frames = Frames::new(0.35);
        let mut sent = vec![];
        let mut flush = |f: &mut Frames, t| {
            f.flush(t, |v| {
                sent.push(v);
                Ok(())
            })
            .unwrap()
        };
        frames.observe(frame(1, 0), &[]);
        assert!(flush(&mut frames, 0.));
        frames.observe(frame(1, 60), &[]);
        frames.observe(frame(2, 0), &[]);
        assert!(flush(&mut frames, 50.));
        frames.observe(frame(1, 100), &[]);
        assert!(!flush(&mut frames, 349.));
        assert!(flush(&mut frames, 350.));
        frames.observe(frame(1, 0), &[]);
        frames.observe(frame(1, 100), &[]);
        assert!(!flush(&mut frames, 700.));
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[1]["display"], "lower");
        assert_eq!(sent[2], encode(&frame(1, 100)).unwrap());
    }
    #[test]
    fn scaled_omni_jpeg_and_luma_use_the_entire_physical_buffer() {
        let mut f = frame(1, 0);
        f.label = "primary".into();
        f.rect = [200, 40, 1280, 720];
        f.width = 2560;
        f.height = 1440;
        let mut data = vec![0; f.width * f.height * 3];
        for row in data.chunks_exact_mut(f.width * 3) {
            row[f.width * 3 / 2..].fill(255);
        }
        f.rgb = Arc::new(data);
        let sample = luma(&f);
        assert_eq!((sample[39], sample[40]), (0, 255));
        let msg = encode(&f).unwrap();
        assert_eq!(msg["display"], "primary");
        let bytes = BASE64_STANDARD.decode(msg["jpeg_b64"].as_str().unwrap()).unwrap();
        let image = turbojpeg::decompress(&bytes, PixelFormat::RGB).unwrap();
        assert_eq!((image.width, image.height), (960, 540));
        assert_eq!((image.pixels[0], *image.pixels.last().unwrap()), (0, 255));
    }

    #[test]
    fn crop_with_pitch_at_bottom_right() {
        let f = frame(1, 100);
        let j = jpeg(&f, [100, 50, 60, 40], 60, 40, 92).unwrap();
        let h = turbojpeg::read_header(&j).unwrap();
        assert_eq!((h.width, h.height), (60, 40));
    }
}
