use crate::types::*;
use base64::prelude::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use turbojpeg::{Image, PixelFormat, Subsamp};

pub fn mask(frame: &mut RawDisplayFrame, protected: &[Rect]) {
    for &r in protected {
        let Some(bounds) = intersection(frame.rect, r) else {
            continue;
        };
        if frame.protected_rects.contains(&bounds) {
            continue;
        }
        let [x, y, w, h] = buffer_crop(frame, bounds).map(|v| v as usize);
        let rgb = std::sync::Arc::make_mut(&mut frame.rgb);
        for row in y..y + h {
            let at = 3 * (row * frame.width + x);
            rgb[at..at + 3 * w].fill(0);
        }
        frame.protected_rects.push(bounds);
    }
}

pub(crate) fn same_region(before: &RawDisplayFrame, after: &RawDisplayFrame, point: Point) -> bool {
    if before.rect != after.rect || before.pixel_rect() != after.pixel_rect() || !contains(before.rect, point) {
        return false;
    }
    if std::sync::Arc::ptr_eq(&before.rgb, &after.rgb) {
        return true;
    }
    let area = [point[0].saturating_sub(12), point[1].saturating_sub(12), 25, 25];
    let [x, y, w, h] = buffer_crop(before, intersection(area, before.rect).unwrap()).map(|v| v as usize);
    let total_pixels = w * h;
    let total_bytes = total_pixels * 3;
    let mut changed_pixels = 0usize;
    let mut sum_diff = 0usize;
    for row in y..y + h {
        let at = 3 * (row * before.width + x);
        let a = &before.rgb[at..at + 3 * w];
        let b = &after.rgb[at..at + 3 * w];
        for (pa, pb) in a.as_chunks::<3>().0.iter().zip(b.as_chunks::<3>().0) {
            let dr = pa[0].abs_diff(pb[0]) as usize;
            let dg = pa[1].abs_diff(pb[1]) as usize;
            let db = pa[2].abs_diff(pb[2]) as usize;
            let max_c = dr.max(dg).max(db);
            if max_c > 16 {
                return false;
            }
            sum_diff += dr + dg + db;
            if max_c > 8 {
                changed_pixels += 1;
            }
        }
    }
    // Tolerate Hyprland compositor/blur shader noise (±1-2/255) while blocking real UI changes.
    changed_pixels * 100 <= total_pixels * 2 && sum_diff <= total_bytes * 2
}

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
    Ok(json!({"op":"frame","seq":f.seq,"display":f.slot(),"w":w,"h":h,"jpeg_b64":BASE64_STANDARD.encode(bytes)}))
}

#[derive(Default)]
struct Pace {
    sent: Vec<u8>,
    due: f64,
    pending: Option<(RawDisplayFrame, Vec<u8>)>,
}

pub struct Frames {
    masks: Vec<Rect>,
    retained: Vec<Rect>,
    gap_ms: f64,
    slots: BTreeMap<u32, Pace>,
    pub latest: BTreeMap<u32, (RawDisplayFrame, Vec<VisibleWindow>)>,
}

impl Frames {
    pub fn new(gap_s: f64) -> Self {
        Self {
            masks: vec![],
            retained: vec![],
            gap_ms: gap_s * 1000.,
            slots: BTreeMap::new(),
            latest: BTreeMap::new(),
        }
    }
    pub fn protect(&mut self, current: &[Rect]) -> Vec<Rect> {
        if current != self.masks {
            for &r in &self.masks {
                if !self.retained.contains(&r) {
                    self.retained.push(r)
                }
            }
            let changed: Vec<_> = self
                .masks
                .iter()
                .filter(|r| !current.contains(r))
                .chain(current.iter().filter(|r| !self.masks.contains(r)))
                .collect();
            self.latest.retain(|id, (frame, _)| {
                let affected = changed.iter().any(|&&r| intersection(frame.rect, r).is_some());
                if affected {
                    self.slots.remove(id);
                }
                !affected
            });
            self.masks = current.to_vec();
        }
        self.masks.iter().chain(&self.retained).copied().collect()
    }

    pub fn observe(&mut self, mut frame: RawDisplayFrame, windows: &[VisibleWindow]) {
        mask(&mut frame, &self.masks);
        mask(&mut frame, &self.retained);
        self.retained.retain(|&r| intersection(frame.rect, r).is_none());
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
            protected_rects: vec![],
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

    #[test]
    fn fractional_mask_covers_partial_pixels_before_luma_and_encoding() {
        let mut source = frame(1, 220);
        source.rect = [30, 50, 128, 72];
        mask(&mut source, &[[31, 51, 2, 2]]);
        for row in 0..6 {
            for col in 0..6 {
                let i = 3 * (row * 160 + col);
                let covered = (1..4).contains(&row) && (1..4).contains(&col);
                assert_eq!(source.rgb[i..i + 3], [if covered { 0 } else { 220 }; 3]);
            }
        }
        let mut frames = Frames::new(0.);
        frames.protect(&[[0, 0, 160, 90]]);
        frames.observe(frame(1, 220), &[]);
        let masked = &frames.latest[&1].0;
        assert!(luma(masked).iter().all(|&x| x == 0));
        assert_eq!(
            encode(masked).unwrap()["jpeg_b64"],
            encode(&frame(1, 0)).unwrap()["jpeg_b64"]
        );
    }
    #[test]
    fn unrelated_output_keeps_its_clean_capture_and_pending_image() {
        let mut frames = Frames::new(0.);
        frames.observe(frame(1, 200), &[]);
        let mut other = frame(2, 220);
        other.rect[1] = 90;
        frames.observe(other, &[]);
        frames.protect(&[[20, 92, 40, 4]]);
        assert!(frames.latest.contains_key(&1) && frames.slots[&1].pending.is_some());
        assert!(!frames.latest.contains_key(&2) && !frames.slots.contains_key(&2));
    }

    #[test]
    fn old_masks_survive_resize_and_disappearance_until_clean_capture() {
        let mut frames = Frames::new(0.);
        let first = [2, 2, 8, 8];
        let second = [22, 2, 5, 5];
        frames.protect(&[first]);
        frames.observe(frame(1, 240), &[]);
        assert_eq!(frames.protect(&[second]), [second, first]);
        assert!(frames.latest.is_empty());
        assert_eq!(frames.protect(&[]), [first, second]);
        let mut other = frame(2, 240);
        other.rect[1] = 100;
        frames.observe(other, &[]);
        assert_eq!(frames.protect(&[]), [first, second]);
        frames.observe(frame(1, 240), &[]);
        assert_eq!(frames.latest[&1].0.protected_rects, [first, second]);
        assert!(frames.protect(&[]).is_empty());
        frames.observe(frame(1, 240), &[]);
        assert!(frames.latest[&1].0.rgb.iter().all(|&x| x == 240));
    }

    #[test]
    fn same_region_tolerates_compositor_blur_noise_but_blocks_real_changes() {
        let a = frame(1, 80);
        let mut noisy = frame(1, 80);
        let rgb = std::sync::Arc::make_mut(&mut noisy.rgb);
        for (i, b) in rgb.iter_mut().enumerate() {
            if i % 11 == 0 {
                *b = 82;
            }
        }
        assert!(same_region(&a, &noisy, [15, 10]));
        let mut changed = frame(1, 80);
        let stride = changed.width;
        std::sync::Arc::make_mut(&mut changed.rgb)[(10 * stride + 15) * 3] = 200;
        assert!(!same_region(&a, &changed, [15, 10]));
    }
}
