use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type Rect = [i32; 4];
pub type Point = [i32; 2];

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
        if self.origin[1] < other.origin[1] {
            "upper"
        } else if self.origin[1] > other.origin[1] {
            "lower"
        } else if self.origin[0] < other.origin[0] {
            "left"
        } else {
            "right"
        }
    }
    pub fn slot(&self, displays: &[Self]) -> &'static str {
        if matches!(self.label(displays), "lower" | "right") {
            "lower"
        } else {
            "upper"
        }
    }
}

pub fn origin(displays: &[DisplayInfo]) -> Point {
    [0, 1].map(|i| displays.iter().map(|d| d.origin[i]).min().unwrap_or_default())
}

#[derive(Clone, Debug)]
pub struct RawDisplayFrame {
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
        let (width, height) = (display.width_pt as usize, display.height_pt as usize);
        if width == 0
            || height == 0
            || width > 16384
            || height > 16384
            || width * height > 16_000_000
            || rgb.len() != width * height * 3
        {
            return Err("invalid RGB dimensions".into());
        }
        Ok(Self {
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
    pub fn slot(&self) -> &'static str {
        if matches!(self.label.as_str(), "lower" | "right") {
            "lower"
        } else {
            "upper"
        }
    }
}
