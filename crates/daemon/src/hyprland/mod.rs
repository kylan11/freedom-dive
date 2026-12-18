mod apps;
mod input;
mod keysyms;
mod layout;
pub use layout::protected_layers;
pub mod plan;
mod seat;
mod video;

use crate::{coordinator::Interrupts, safety::Decision, types::*};
use plan::PlannedEvent;

pub trait Compositor {
    fn state(&mut self) -> Result<DesktopState, String>;
    fn displays(&self) -> Vec<DisplayInfo>;
}
pub trait ScreenCapture {
    fn frames(&mut self) -> Result<Vec<RawDisplayFrame>, String>;
}
pub trait InputBackend {
    fn poll_user(&mut self, _busy: bool) -> Result<Decision, String> {
        Ok(Decision::Ignore)
    }
    fn check_field_click(&self, text: &str) -> Result<(), String>;
    fn prepare_keyboard(&mut self, target: &KeyboardTarget) -> Result<(), String>;
    fn post(&mut self, events: &[PlannedEvent]) -> Result<&'static str, String>;
    fn open(&mut self, name: &str) -> Result<String, String>;
    fn close_window(&mut self, handle: &str) -> Result<(), String>;
    fn release_all(&mut self) -> Result<(), String> {
        Ok(())
    }
}

pub trait DesktopBackend: Compositor + ScreenCapture {
    fn requires_approval(&self) -> bool {
        false
    }
    fn input(&mut self) -> Option<&mut dyn InputBackend>;
}

pub struct Hyprland {
    ipc: layout::HyprIPC,
    layout: layout::Layout,
    capture: video::Capture,
    seat: Option<seat::Seat>,
    apps: Vec<Application>,
}
impl Hyprland {
    pub fn connect(drive: bool, interrupts: &Interrupts) -> Result<Self, String> {
        let ipc = layout::HyprIPC::connect()?;
        let layout = ipc.layout()?;
        let capture = video::Capture::start(ipc.clone(), layout.clone(), &interrupts.stop)?;
        let seat = if drive {
            Some(seat::Seat::new(
                ipc.clone(),
                layout.clone(),
                interrupts.stop.clone(),
                interrupts.cancel_cmd.clone(),
            )?)
        } else {
            None
        };
        Ok(Self {
            ipc,
            layout,
            capture,
            seat,
            apps: apps::catalog(),
        })
    }
}
impl Compositor for Hyprland {
    fn displays(&self) -> Vec<DisplayInfo> {
        self.layout.displays()
    }
    fn state(&mut self) -> Result<DesktopState, String> {
        let mut state = self.ipc.desktop(&self.layout)?;
        state.applications = self.apps.clone();
        Ok(state)
    }
}
impl ScreenCapture for Hyprland {
    fn frames(&mut self) -> Result<Vec<RawDisplayFrame>, String> {
        self.capture.frames()
    }
}
impl DesktopBackend for Hyprland {
    fn requires_approval(&self) -> bool {
        std::env::var("FREEDOM_DIVE_CONFIRM_ALL").is_ok_and(|v| v == "1")
    }
    fn input(&mut self) -> Option<&mut dyn InputBackend> {
        self.seat.as_mut().map(|s| s as &mut dyn InputBackend)
    }
}
