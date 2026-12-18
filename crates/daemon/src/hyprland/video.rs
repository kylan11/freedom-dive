use super::layout::{HyprIPC, Layout, err};
use crate::{
    events::ts_ms,
    types::{RawDisplayFrame, Rect},
};
use memmap2::Mmap;
use std::os::fd::AsFd;
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self as copy, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

type Latest = Mutex<Vec<Option<RawDisplayFrame>>>;

fn presentation(hi: u32, lo: u32, ns: u32, now: Instant, clock: Duration) -> Instant {
    // Screencopy allows an arbitrary clock epoch. Only use plausible monotonic times.
    let stamp = Duration::new((u64::from(hi) << 32) | u64::from(lo), ns);
    clock
        .checked_sub(stamp)
        .filter(|age| *age < Duration::from_secs(5))
        .and_then(|age| now.checked_sub(age))
        .unwrap_or(now)
}

struct Buffer {
    object: wl_buffer::WlBuffer,
    data: Mmap,
    format: wl_shm::Format,
    size: [usize; 2],
    stride: usize,
}

struct Head {
    masks: Vec<Rect>,
    output: wl_output::WlOutput,
    name: String,
    buffer: Option<Buffer>,
    inverted: bool,
    captured: Option<Instant>,
}

struct Stream {
    ipc: HyprIPC,
    layout: Layout,
    heads: Vec<Head>,
    manager: ZwlrScreencopyManagerV1,
    shm: wl_shm::WlShm,
    frames: Vec<Option<RawDisplayFrame>>,
    seq: u64,
    changed: bool,
    error: Option<String>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Stream {
    fn event(
        s: &mut Self,
        _: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event
            && interface == "wl_output"
        {
            s.error = Some("display layout changed, restart Freedom Dive".into());
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for Stream {
    fn event(
        s: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        id: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            s.heads[*id].name = name;
        }
    }
}

delegate_noop!(Stream: ignore wl_buffer::WlBuffer);
delegate_noop!(Stream: ignore wl_shm::WlShm);
delegate_noop!(Stream: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Stream: ignore ZwlrScreencopyManagerV1);

impl Stream {
    fn request(&mut self, id: usize, q: &QueueHandle<Self>) -> Result<(), String> {
        self.heads[id].masks = self.ipc.layers(&self.layout)?;
        self.manager.capture_output(0, &self.heads[id].output, q, id);
        Ok(())
    }

    fn allocate(
        &mut self,
        id: usize,
        q: &QueueHandle<Self>,
        format: wl_shm::Format,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<(), String> {
        let pixels = [width as usize, height as usize];
        if !self.layout.outputs[id].display(id).matches_pixels(pixels) {
            return Err("screencopy size does not match scaled display or exceeds 17 MP".into());
        }
        if stride < 4 * width || stride > 4 * width + 4096 {
            return Err("invalid screencopy stride".into());
        }
        let head = &mut self.heads[id];
        if head
            .buffer
            .as_ref()
            .is_some_and(|b| b.format == format && b.size == pixels && b.stride == stride as usize)
        {
            return Ok(());
        }
        if let Some(old) = head.buffer.take() {
            old.object.destroy();
        }
        let size = i32::try_from(u64::from(stride) * u64::from(height)).map_err(err)?;
        let f = tempfile::tempfile().map_err(err)?;
        f.set_len(size as u64).map_err(err)?;
        let pool = self.shm.create_pool(f.as_fd(), size, q, ());
        let object = pool.create_buffer(0, width as i32, height as i32, stride as i32, format, q, ());
        pool.destroy();
        // Our private SHM is read only after ready and before the next copy.
        let data = unsafe { Mmap::map(&f) }.map_err(err)?;
        head.buffer = Some(Buffer {
            object,
            data,
            format,
            size: pixels,
            stride: stride as usize,
        });
        Ok(())
    }

    fn copy_pixels(&mut self, id: usize) -> Result<(), String> {
        use wl_shm::Format::*;
        let head = &self.heads[id];
        let b = head.buffer.as_ref().ok_or("no buffer")?;
        let [width, height] = b.size;
        let mut pixels = vec![0; width * height * 3];
        for row in 0..height {
            let at = (if head.inverted { height - 1 - row } else { row }) * b.stride;
            let src = &b.data[at..at + width * 4];
            let dst = &mut pixels[3 * width * row..3 * width * (row + 1)];
            match b.format {
                Xrgb8888 | Argb8888 | Xbgr8888 | Abgr8888 => {
                    let flip = matches!(b.format, Xrgb8888 | Argb8888);
                    for (d, s) in dst.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                        d.copy_from_slice(&s[..3]);
                        if flip {
                            d.swap(0, 2);
                        }
                    }
                }
                Xrgb2101010 | Argb2101010 | Xbgr2101010 | Abgr2101010 => {
                    let flip = matches!(b.format, Xrgb2101010 | Argb2101010);
                    for (d, s) in dst.as_chunks_mut::<3>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                        let p = u32::from_ne_bytes(*s);
                        d.copy_from_slice(&[(p >> 2) as u8, (p >> 12) as u8, (p >> 22) as u8]);
                        if flip {
                            d.swap(0, 2);
                        }
                    }
                }
                _ => return Err(format!("unsupported screencopy pixel format {:?}", b.format)),
            }
        }
        self.seq += 1;
        let displays = self.layout.displays();
        let captured = ts_ms() - head.captured.unwrap().elapsed().as_secs_f64() * 1000.;
        let mut frame = RawDisplayFrame::from_rgb(&displays[id], &displays, b.size, pixels, self.seq, captured)?;
        let current = self.ipc.layers(&self.layout)?;
        if current != head.masks {
            self.frames[id] = None;
            self.heads[id].captured = None;
            return Ok(());
        }
        crate::media::mask(&mut frame, &current);
        self.frames[id] = Some(frame);
        self.changed = true;
        Ok(())
    }

    fn event_copy(
        &mut self,
        id: usize,
        frame: &ZwlrScreencopyFrameV1,
        event: copy::Event,
        q: &QueueHandle<Self>,
    ) -> Result<(), String> {
        match event {
            copy::Event::Buffer {
                format: WEnum::Value(fmt),
                width,
                height,
                stride,
            } => self.allocate(id, q, fmt, width, height, stride)?,
            copy::Event::BufferDone => {
                let head = &self.heads[id];
                let buf = &head.buffer.as_ref().ok_or("compositor does not offer SHM")?.object;
                if head.captured.is_some() {
                    frame.copy_with_damage(buf);
                } else {
                    frame.copy(buf);
                }
            }
            copy::Event::Flags {
                flags: WEnum::Value(flags),
            } => self.heads[id].inverted = flags.contains(copy::Flags::YInvert),
            copy::Event::Ready {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                let now = Instant::now();
                let clock = Duration::from_micros(gio::glib::monotonic_time() as u64);
                self.heads[id].captured = Some(presentation(tv_sec_hi, tv_sec_lo, tv_nsec, now, clock));
                self.copy_pixels(id)?;
                frame.destroy();
                self.request(id, q)?;
            }
            copy::Event::Failed => return Err("screen capture stopped".into()),
            _ => {}
        }
        Ok(())
    }

    fn run(ipc: HyprIPC, layout: Layout, latest: &Latest, tx: &SyncSender<Result<(), String>>) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(err)?;
        let (globals, mut queue) = registry_queue_init::<Self>(&conn).map_err(err)?;
        let q = queue.handle();
        let size = layout.outputs.len();
        let mut s = Stream {
            ipc,
            layout,
            heads: vec![],
            manager: globals.bind(&q, 3..=3, ()).map_err(err)?,
            shm: globals.bind(&q, 1..=1, ()).map_err(err)?,
            frames: vec![None; size],
            seq: 0,
            changed: false,
            error: None,
        };
        for g in globals.contents().clone_list() {
            if g.interface == wl_output::WlOutput::interface().name && g.version >= 4 {
                let output = globals.registry().bind(g.name, 4, &q, s.heads.len());
                s.heads.push(Head {
                    masks: vec![],
                    output,
                    name: String::new(),
                    buffer: None,
                    inverted: false,
                    captured: None,
                });
            }
        }
        queue.roundtrip(&mut s).map_err(err)?;
        s.heads
            .sort_by_key(|h| s.layout.outputs.iter().position(|o| o.name == h.name));
        if !s
            .heads
            .iter()
            .map(|h| &h.name)
            .eq(s.layout.outputs.iter().map(|o| &o.name))
        {
            return Err("could not match Wayland outputs to the desktop".into());
        }
        for i in 0..s.heads.len() {
            s.request(i, &q)?;
        }
        loop {
            queue.blocking_dispatch(&mut s).map_err(err)?;
            if let Some(e) = s.error.take() {
                return Err(e);
            }
            if !s.changed || s.heads.iter().any(|h| h.captured.is_none()) {
                continue;
            }
            s.changed = false;
            let due = Instant::now() + Duration::from_millis(75);
            {
                let mut slots = latest.lock().map_err(err)?;
                for (slot, new) in slots.iter_mut().zip(&mut s.frames) {
                    if new.is_some() {
                        *slot = new.take();
                    }
                }
            }
            match tx.try_send(Ok(())) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => return Ok(()),
            }
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, usize> for Stream {
    fn event(
        s: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        event: copy::Event,
        id: &usize,
        _: &Connection,
        q: &QueueHandle<Self>,
    ) {
        if let Err(e) = s.event_copy(*id, frame, event, q) {
            s.error = Some(e);
        }
    }
}

pub struct Capture {
    video: Receiver<Result<(), String>>,
    latest: Arc<Latest>,
}
impl Capture {
    pub fn start(ipc: HyprIPC, layout: Layout, stop: &std::sync::atomic::AtomicBool) -> Result<Self, String> {
        let (tx, video) = mpsc::sync_channel(1);
        let latest = Arc::new(Mutex::new(vec![None; layout.outputs.len()]));
        let pixels = latest.clone();
        std::thread::spawn(move || {
            if let Err(e) = Stream::run(ipc, layout, &pixels, &tx) {
                let _ = tx.send(Err(e));
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if stop.load(std::sync::atomic::Ordering::Acquire) {
                return Err("capture stopped".into());
            }
            match video.recv_timeout(Duration::from_millis(25)) {
                Ok(result) => {
                    result?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
                Err(e) => return Err(err(e)),
            }
        }
        Ok(Self { video, latest })
    }
    pub fn frames(&mut self) -> Result<Vec<RawDisplayFrame>, String> {
        match self.video.try_recv() {
            Ok(result) => result?,
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => return Err("video stream disconnected".into()),
        }
        Ok(self
            .latest
            .lock()
            .map_err(err)?
            .iter_mut()
            .filter_map(Option::take)
            .collect())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rows_align_with_the_signed_input_map() {
        let displays = super::super::layout::dual_layout().displays();
        assert_eq!(displays[0].rect(&displays), [760, 0, 1920, 1080]);
        assert_eq!(displays[1].rect(&displays), [0, 1080, 3440, 1440]);
        assert_eq!(displays[0].slot(&displays), "upper");
        assert_eq!(displays[1].slot(&displays), "lower");
    }
    #[test]
    fn frames_keep_actual_buffer_size_and_logical_rect() {
        let mut displays = super::super::layout::dual_layout().displays();
        displays.truncate(1);
        let d = &mut displays[0];
        d.scale = 1.5;
        d.width_pt = 107;
        d.height_pt = 60;
        let build = |w, h| RawDisplayFrame::from_rgb(&displays[0], &displays, [w, h], vec![0; w * h * 3], 1, 0.);
        let frame = build(160, 90).unwrap();
        assert_eq!(frame.slot(), "primary");
        assert_eq!((frame.width, frame.height), (160, 90));
        assert_eq!(frame.rect, [0, 0, 107, 60]);
        assert!(build(161, 90).is_ok());
        assert!(build(162, 90).is_err());
        assert!(build(107, 60).is_err());
    }

    #[test]
    fn presentation_rejects_foreign_clocks() {
        let now = Instant::now();
        let clock = Duration::from_secs(60);
        assert_eq!(
            now - presentation(0, 59, 980_000_000, now, clock),
            Duration::from_millis(20)
        );
        assert_eq!(presentation(0, 0, 0, now, clock), now);
        assert_eq!(presentation(1, 60, 0, now, clock), now);
    }
    #[test]
    fn capture_is_consumed_once_and_disconnect_fails() {
        let (tx, video) = mpsc::sync_channel(1);
        let displays = super::super::layout::dual_layout().displays();
        let frame = RawDisplayFrame::new(&displays[0], &displays, vec![0; 1920 * 1080 * 3], 1, 1.).unwrap();
        let mut capture = Capture {
            video,
            latest: Arc::new(Mutex::new(vec![Some(frame)])),
        };
        assert_eq!(capture.frames().unwrap().len(), 1);
        assert!(capture.frames().unwrap().is_empty());
        drop(tx);
        assert!(capture.frames().is_err());
    }
}
