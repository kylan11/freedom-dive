use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type Rect = [i32; 4];
pub type Point = [i32; 2];
pub const MAX_OUTPUT_PIXELS: usize = 17_000_000;

pub fn valid_pixels([w, h]: [usize; 2]) -> bool {
    (1..=16384).contains(&w) && (1..=16384).contains(&h) && w * h <= MAX_OUTPUT_PIXELS
}

pub fn contains([x, y, w, h]: Rect, [px, py]: Point) -> bool {
    x <= px && px < x.saturating_add(w) && y <= py && py < y.saturating_add(h)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VisibleWindow {
    pub display: u32,
    pub handle: String,
    pub app: String,
    pub class: String,
    pub title: String,
    pub bounds: Rect,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub class: String,
    pub generic: String,
    pub defaults: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceInfo {
    pub name: String,
    pub display: u32,
    pub visible: bool,
    pub focused: bool,
    pub windows: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct DesktopState {
    #[serde(default)]
    pub protected_rects: Vec<Rect>,
    pub visible_windows: Vec<VisibleWindow>,
    pub workspaces: Vec<WorkspaceInfo>,
    pub applications: Vec<Application>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeyboardTarget {
    pub handle: String,
    pub activate: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub origin: Point,
    pub width_pt: i32,
    pub height_pt: i32,
    pub scale: f64,
}

impl DisplayInfo {
    pub fn rect(&self, displays: &[Self]) -> Rect {
        let [x, y] = origin(displays);
        [self.origin[0] - x, self.origin[1] - y, self.width_pt, self.height_pt]
    }
    pub fn label(&self, displays: &[Self]) -> &'static str {
        let Some(other) = displays.iter().find(|d| d.id != self.id) else {
            return "primary";
        };
        let center = |d: &Self| {
            [
                2 * i64::from(d.origin[0]) + i64::from(d.width_pt),
                2 * i64::from(d.origin[1]) + i64::from(d.height_pt),
            ]
        };
        let [x, y] = center(self);
        let [u, v] = center(other);
        let (dx, dy) = (x.abs_diff(u), y.abs_diff(v));
        let stacked = self.origin[1].saturating_add(self.height_pt) <= other.origin[1]
            || other.origin[1].saturating_add(other.height_pt) <= self.origin[1];
        if dy > dx || (dy == dx && stacked) {
            if y < v { "upper" } else { "lower" }
        } else if x < u {
            "left"
        } else {
            "right"
        }
    }
    pub fn slot(&self, displays: &[Self]) -> &'static str {
        self.label(displays)
    }

    pub fn pixel_size(&self) -> [usize; 2] {
        [self.width_pt, self.height_pt].map(|n| (f64::from(n) * self.scale).round() as usize)
    }

    pub fn matches_pixels(&self, size: [usize; 2]) -> bool {
        valid_pixels(size) && size.map(|px| (px as f64 / self.scale).round() as i32) == [self.width_pt, self.height_pt]
    }
}

pub fn display_slots(displays: &[DisplayInfo]) -> Result<&'static str, String> {
    if !(1..=2).contains(&displays.len()) {
        return Err("Omni requires one or two displays".into());
    }
    for d in displays {
        if !(0.5..=4.0).contains(&d.scale) {
            return Err("display scale must be finite and between 0.5 and 4".into());
        }
        if d.origin.iter().any(|n| n.unsigned_abs() > 65536)
            || !(1..=32768).contains(&d.width_pt)
            || !(1..=32768).contains(&d.height_pt)
        {
            return Err("invalid logical display geometry".into());
        }
    }
    let [a, b] = displays else { return Ok("primary") };
    if a.id == b.id || a.name == b.name {
        return Err("duplicate display id or name".into());
    }
    if a.origin[0] < b.origin[0] + b.width_pt
        && b.origin[0] < a.origin[0] + a.width_pt
        && a.origin[1] < b.origin[1] + b.height_pt
        && b.origin[1] < a.origin[1] + a.height_pt
    {
        return Err("overlapping logical outputs are not supported".into());
    }
    Ok(match a.slot(displays) {
        "upper" | "lower" => "upper,lower",
        _ => "left,right",
    })
}

pub fn origin(displays: &[DisplayInfo]) -> Point {
    [0, 1].map(|i| displays.iter().map(|d| d.origin[i]).min().unwrap_or_default())
}

#[derive(Clone, Debug)]
pub struct RawDisplayFrame {
    pub protected_rects: Vec<Rect>,
    pub display_id: u32,
    pub name: String,
    pub label: String,
    pub rect: Rect,
    pub rgb: Arc<Vec<u8>>,
    pub width: usize,
    pub height: usize,
    pub seq: u64,
    pub ts_ms: f64,
}

impl RawDisplayFrame {
    pub fn new(
        display: &DisplayInfo,
        displays: &[DisplayInfo],
        rgb: Vec<u8>,
        seq: u64,
        ts_ms: f64,
    ) -> Result<Self, String> {
        Self::from_rgb(display, displays, display.pixel_size(), rgb, seq, ts_ms)
    }

    pub fn from_rgb(
        display: &DisplayInfo,
        displays: &[DisplayInfo],
        [width, height]: [usize; 2],
        rgb: Vec<u8>,
        seq: u64,
        ts_ms: f64,
    ) -> Result<Self, String> {
        if !display.matches_pixels([width, height]) || rgb.len() != width * height * 3 {
            return Err("invalid RGB dimensions".into());
        }
        Ok(Self {
            protected_rects: vec![],
            display_id: display.id,
            name: display.name.clone(),
            label: display.label(displays).to_owned(),
            rect: display.rect(displays),
            rgb: rgb.into(),
            width,
            height,
            seq,
            ts_ms,
        })
    }
    pub fn slot(&self) -> &str {
        &self.label
    }

    pub fn pixel_rect(&self) -> Rect {
        [0, 0, self.width as i32, self.height as i32]
    }
}

pub fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = a[0].saturating_add(a[2]).min(b[0].saturating_add(b[2]));
    let bottom = a[1].saturating_add(a[3]).min(b[1].saturating_add(b[3]));
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}
pub fn buffer_crop(frame: &RawDisplayFrame, bounds: Rect) -> Rect {
    let mut rect = [0; 4];
    for (i, size) in [frame.width, frame.height].into_iter().enumerate() {
        let extent = frame.rect[i + 2] as usize;
        let start = (bounds[i] - frame.rect[i]) as usize;
        let end = start + bounds[i + 2] as usize;
        // Include partial edge pixels of the clipped logical window.
        let lo = start * size / extent;
        let hi = (end * size).div_ceil(extent);
        rect[i] = lo as i32;
        rect[i + 2] = (hi - lo) as i32;
    }
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_order_uses_centers_and_vertical_nonoverlap_for_ties() {
        let monitor = |id, [x, y, w, h]: Rect| DisplayInfo {
            id,
            name: format!("DP-{id}"),
            origin: [x, y],
            width_pt: w,
            height_pt: h,
            scale: 1.,
        };
        for (a, b, slots) in [
            ([760, -1080, 1920, 1080], [0, 0, 3440, 1440], ["upper", "lower"]),
            ([0, 0, 2560, 1440], [2560, 180, 1920, 1080], ["left", "right"]),
            ([-100, 5, 100, 100], [0, 0, 100, 100], ["left", "right"]),
            ([0, 0, 100, 100], [100, 100, 100, 100], ["upper", "lower"]),
            ([0, 0, 100, 200], [100, 100, 100, 200], ["left", "right"]),
        ] {
            let displays = [monitor(2, b), monitor(1, a)];
            assert_eq!(display_slots(&displays).unwrap(), slots.join(","));
            for (display, label) in displays.iter().rev().zip(slots) {
                assert_eq!(display.slot(&displays), label);
            }
        }
        let d = monitor(1, [0, 0, 100, 100]);
        assert!(display_slots(&[]).is_err());
        assert!(display_slots(&[d.clone(), d.clone()]).is_err());
        assert_eq!(display_slots(&[d]).unwrap(), "primary");
    }
}
