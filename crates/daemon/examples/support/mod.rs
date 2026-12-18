use freedom_dive::{
    events::Events,
    hyprland::{Compositor, DesktopBackend, InputBackend, ScreenCapture, plan::PlannedEvent},
    types::*,
};
use serde_json::json;

pub struct FakeDesktop {
    pub state: DesktopState,
    pub displays: Vec<DisplayInfo>,
    pub frames: Vec<RawDisplayFrame>,
    pub fail_focus: bool,
    pub require_approval: bool,
    pub events: Events,
}
impl FakeDesktop {
    pub fn new(events: Events) -> Self {
        Self {
            state: DesktopState::default(),
            frames: vec![],
            fail_focus: false,
            require_approval: false,
            events,
            displays: vec![
                DisplayInfo {
                    id: 1,
                    name: "DP-1".into(),
                    width_pt: 1920,
                    height_pt: 1080,
                    origin: [760, -1080],
                    scale: 1.0,
                },
                DisplayInfo {
                    id: 2,
                    name: "DP-3".into(),
                    width_pt: 3440,
                    height_pt: 1440,
                    origin: [0, 0],
                    scale: 1.0,
                },
            ],
        }
    }
}
impl Compositor for FakeDesktop {
    fn state(&mut self) -> Result<DesktopState, String> {
        Ok(self.state.clone())
    }
    fn displays(&self) -> Vec<DisplayInfo> {
        self.displays.clone()
    }
}
impl ScreenCapture for FakeDesktop {
    fn frames(&mut self) -> Result<Vec<RawDisplayFrame>, String> {
        Ok(std::mem::take(&mut self.frames))
    }
}
impl DesktopBackend for FakeDesktop {
    fn requires_approval(&self) -> bool {
        self.require_approval
    }
    fn input(&mut self) -> Option<&mut dyn InputBackend> {
        Some(self)
    }
}
impl InputBackend for FakeDesktop {
    fn check_field_click(&self, _: &str) -> Result<(), String> {
        if self.fail_focus {
            return Err("keyboard focus changed".into());
        }
        Ok(())
    }
    fn prepare_keyboard(&mut self, target: &KeyboardTarget) -> Result<(), String> {
        self.events.emit(json!({"event":"keyboard_target","target":target}));
        self.check_field_click("")?;
        let visible = &mut self.state.visible_windows;
        if !visible
            .iter()
            .any(|w| w.handle == target.handle && (w.focused || target.activate))
        {
            return Err("keyboard focus changed".into());
        }
        if target.activate {
            for w in visible {
                w.focused = w.handle == target.handle
            }
        }
        Ok(())
    }
    fn post(&mut self, events: &[PlannedEvent]) -> Result<&'static str, String> {
        let mut p = None;
        for event in events {
            match *event {
                PlannedEvent::MouseMove { x, y } => {
                    let [ox, oy] = origin(&self.displays);
                    p = Some([x.floor() as i32 - ox, y.floor() as i32 - oy]);
                }
                PlannedEvent::MouseDown { .. } => {
                    if let Some(point) = p {
                        for w in &mut self.state.visible_windows {
                            w.focused = contains(w.bounds, point)
                        }
                    }
                }
                _ => {}
            }
        }
        let planned = events.iter().map(ToString::to_string).collect::<Vec<_>>();
        let text = events.iter().find_map(|e| {
            if let PlannedEvent::Unicode { text } = e {
                Some(text)
            } else {
                None
            }
        });
        self.events
            .emit(json!({"event":"drive","op":"post","planned":planned,"point":p,"text":text}));
        Ok("fake")
    }
    fn open(&mut self, name: &str) -> Result<String, String> {
        let known = if let Some(handle) = name.strip_prefix("window ") {
            self.state.visible_windows.iter().any(|w| w.handle == handle)
                || self
                    .state
                    .workspaces
                    .iter()
                    .any(|s| s.windows.iter().any(|(_, h)| h == handle))
        } else if let Some(space) = name.strip_prefix("workspace ") {
            self.state.workspaces.iter().any(|s| s.name == space)
        } else {
            self.state.applications.iter().any(|a| a.id == name)
        };
        if !known {
            return Err("select an installed desktop application".into());
        }
        self.events.emit(json!({"event":"drive","op":"open","target":name}));
        if let Some(handle) = name.strip_prefix("window ") {
            for w in &mut self.state.visible_windows {
                w.focused = w.handle == handle
            }
        }
        Ok(name.into())
    }
    fn close_window(&mut self, handle: &str) -> Result<(), String> {
        self.events.emit(json!({"event":"drive","op":"close","handle":handle}));
        self.state.visible_windows.retain(|w| w.handle != handle);
        Ok(())
    }
}
