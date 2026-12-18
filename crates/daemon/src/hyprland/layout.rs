use crate::types::{
    DesktopState, DisplayInfo, KeyboardTarget, Rect, VisibleWindow, WorkspaceInfo, display_slots, intersection,
    valid_pixels,
};
use serde::Deserialize;
use std::cell::Cell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Cursor {
    pub last: Cell<(i32, i32)>,
    pub dragging: Cell<bool>,
    pub interrupted: Cell<bool>,
}

impl Cursor {
    pub fn check(&self, point: (i32, i32)) -> Result<(), String> {
        if self.interrupted.get() || self.last.get() != point {
            self.interrupted.set(true);
            return Err("user moved pointer".into());
        }
        Ok(())
    }

    pub fn motion(&self, expected: (i32, i32), observed: (i32, i32)) -> Result<(), String> {
        self.last.set(expected);
        self.check(observed)
    }
}

#[derive(Clone, Debug)]
pub struct HyprIPC(PathBuf);

impl HyprIPC {
    pub fn connect() -> Result<Self, String> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("no Wayland runtime directory")?;
        let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").ok_or("no active Hyprland instance")?;
        Ok(Self(
            PathBuf::from(runtime).join("hypr").join(instance).join(".socket.sock"),
        ))
    }

    fn request(&self, request: &[u8]) -> Result<Vec<u8>, String> {
        let mut sock = UnixStream::connect(&self.0).map_err(err)?;
        sock.set_read_timeout(Some(Duration::from_millis(250))).map_err(err)?;
        sock.write_all(request).map_err(err)?;
        let mut result = Vec::new();
        sock.take(1 << 20).read_to_end(&mut result).map_err(err)?;
        Ok(result)
    }

    fn query<T: serde::de::DeserializeOwned>(&self, request: &[u8]) -> Result<T, String> {
        serde_json::from_slice(&self.request(request)?).map_err(err)
    }

    pub fn layout(&self) -> Result<Layout, String> {
        Layout::new(self.query(b"j/monitors")?)
    }

    fn snapshot(&self, layout: &Layout) -> Result<(Vec<Monitor>, Vec<Window>), String> {
        let monitors: Vec<Monitor> = self.query(b"j/monitors")?;
        if Layout::new(monitors.iter().map(|m| m.output.clone()).collect())? != *layout {
            return Err("display layout changed, restart Freedom Dive".into());
        }
        let windows: Vec<Window> = self.query(b"j/clients")?;
        Ok((monitors, windows))
    }

    pub fn layers(&self, layout: &Layout) -> Result<Vec<Rect>, String> {
        protected_layers(&layout.displays(), &self.query(b"j/layers")?)
    }

    pub fn desktop(&self, layout: &Layout) -> Result<DesktopState, String> {
        #[derive(Deserialize)]
        struct Space {
            name: String,
            monitor: String,
        }
        let (monitors, mut windows) = self.snapshot(layout)?;
        let visible_windows = visible(layout, &monitors, &windows);
        windows.sort_by_key(|w| w.history as u32);
        let spaces: Vec<Space> = self.query(b"j/workspaces")?;
        let workspaces = spaces
            .into_iter()
            .filter_map(|space| {
                let display = layout.outputs.iter().position(|o| o.name == space.monitor)? as u32 + 1;
                let m = monitors.iter().find(|m| m.output.name == space.monitor)?;
                let visible = m.visible_workspace() == space.name;
                let windows = windows
                    .iter()
                    .filter(|w| w.mapped && !w.hidden && w.monitor == m.id && w.workspace.name == space.name)
                    .map(|w| (w.class.chars().take(128).collect(), w.handle()))
                    .collect();
                Some(WorkspaceInfo {
                    name: space.name,
                    display,
                    visible,
                    focused: visible && m.focused,
                    windows,
                })
            })
            .collect();
        Ok(DesktopState {
            protected_rects: self.layers(layout)?,
            applications: vec![],
            visible_windows,
            workspaces,
        })
    }

    fn dispatch(&self, cursor: &Cursor, action: String) -> Result<(), String> {
        self.request_action(cursor, &action)?;
        // Only a successful focus dispatch may warp the cursor.
        cursor.last.set(self.cursor()?);
        Ok(())
    }

    fn request_action(&self, cursor: &Cursor, action: &str) -> Result<(), String> {
        cursor.check(self.cursor()?)?;
        if self.request(format!("/dispatch {action}").as_bytes())? != b"ok" {
            return Err("compositor rejected workspace or window action".into());
        }
        Ok(())
    }

    fn activate(&self, cursor: &Cursor, layout: &Layout, space: &WorkspaceInfo) -> Result<(), String> {
        if space.focused {
            return Ok(());
        }
        let output = &layout.outputs[space.display as usize - 1].name;
        if !identifier(output) || !identifier(&space.name) {
            return Err("unsupported workspace name".into());
        }
        self.dispatch(cursor, format!(r#"hl.dsp.focus({{ monitor = "{output}" }})"#))?;
        let now = self.desktop(layout)?;
        if !now.workspaces.iter().any(|s| s.focused && s.display == space.display) {
            return Err("could not focus the requested display".into());
        }
        if let Some(active) = now.workspaces.iter().find(|s| s.focused) {
            if active.name == space.name && active.display == space.display {
                return Ok(());
            }
            if let Some(special) = active.name.strip_prefix("special:") {
                if !identifier(special) {
                    return Err("unsupported special workspace".into());
                }
                self.dispatch(cursor, format!(r#"hl.dsp.workspace.toggle_special("{special}")"#))?;
                if self
                    .desktop(layout)?
                    .workspaces
                    .iter()
                    .any(|s| s.focused && s.name == space.name && s.display == space.display)
                {
                    return Ok(());
                }
            }
        }
        if let Ok(n) = space.name.parse::<u32>() {
            self.dispatch(cursor, format!("hl.dsp.focus({{ workspace = {n} }})"))?;
        } else if space.name.starts_with("special:") {
            self.dispatch(cursor, format!(r#"hl.dsp.focus({{ workspace = "{}" }})"#, space.name))?;
        } else {
            self.dispatch(
                cursor,
                format!(r#"hl.dsp.focus({{ workspace = "name:{}" }})"#, space.name),
            )?;
        }
        if !self
            .desktop(layout)?
            .workspaces
            .iter()
            .any(|s| s.focused && s.name == space.name && s.display == space.display)
        {
            return Err("workspace focus changed".into());
        }
        Ok(())
    }

    pub fn open(&self, cursor: &Cursor, layout: &Layout, name: &str) -> Result<String, String> {
        let desktop = self.desktop(layout)?;
        if let Some(space) = name.strip_prefix("workspace ") {
            let wanted = desktop
                .workspaces
                .iter()
                .find(|s| s.name == space)
                .ok_or("unknown workspace")?;
            self.activate(cursor, layout, wanted)?;
            return Ok(name.to_string());
        }
        if let Some(handle) = name.strip_prefix("window ") {
            if let Some(active) = desktop.visible_windows.iter().find(|w| w.handle == handle && w.focused)
                && self.active()? == self.visible_window(layout, handle)?.address
            {
                return Ok(active.class.clone());
            }
            let wanted = desktop
                .workspaces
                .iter()
                .find(|s| s.windows.iter().any(|(_, h)| h == handle))
                .ok_or("window closed")?;
            self.activate(cursor, layout, wanted)?;
            let window = self.visible_window(layout, handle)?;
            self.focus_window(cursor, &window)?;
            return Ok(window.class);
        }
        super::apps::launch(name)
    }

    fn focus_window(&self, cursor: &Cursor, window: &Window) -> Result<(), String> {
        if self.active()? == window.address {
            return Ok(());
        }
        self.dispatch(
            cursor,
            format!(r#"hl.dsp.focus({{ window = "{}" }})"#, window.selector()?),
        )?;
        if self.active()? != window.address {
            return Err("could not focus the requested window".into());
        }
        Ok(())
    }

    fn visible_window(&self, layout: &Layout, handle: &str) -> Result<Window, String> {
        let (monitors, windows) = self.snapshot(layout)?;
        let mut matches = windows
            .into_iter()
            .filter(|w| w.handle() == handle && monitors.iter().any(|m| m.shows(w)));
        let window = matches.next().ok_or("target window is no longer visible")?;
        if matches.next().is_some() {
            return Err("ambiguous window handle".into());
        }
        Ok(window)
    }

    pub fn close_window(
        &self,
        cursor: &Cursor,
        layout: &Layout,
        handle: &str,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        let window = self.visible_window(layout, handle)?;
        check()?;
        self.request_action(
            cursor,
            &format!(r#"hl.dsp.window.close({{ window = "{}" }})"#, window.selector()?),
        )?;
        self.verify_closed(&window.address, Instant::now() + Duration::from_millis(450), check)
    }

    fn verify_closed(
        &self,
        address: &str,
        deadline: Instant,
        check: impl Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        loop {
            check()?;
            let windows: Vec<Window> = self.query(b"j/clients")?;
            // Moving or hiding the window changes its handle but is not a close.
            if !windows.iter().any(|w| w.address == address) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("window did not close; check for a confirmation dialog".into());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub fn focus(&self, cursor: &Cursor, layout: &Layout, target: &KeyboardTarget) -> Result<(), String> {
        let window = self.visible_window(layout, &target.handle)?;
        if self.active()? == window.address {
            return Ok(());
        }
        if !target.activate {
            return Err("keyboard focus changed".into());
        }
        self.focus_window(cursor, &window)
    }

    pub fn cursor(&self) -> Result<(i32, i32), String> {
        #[derive(Deserialize)]
        struct Position {
            x: i32,
            y: i32,
        }
        let c: Position = self.query(b"j/cursorpos")?;
        Ok((c.x, c.y))
    }

    pub fn active(&self) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Active {
            #[serde(default)]
            address: String,
        }
        Ok(self.query::<Active>(b"j/activewindow")?.address)
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
}

pub fn err(e: impl std::fmt::Display) -> String {
    format!("Wayland: {e}")
}

#[derive(Deserialize)]
struct Workspace {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    #[serde(flatten)]
    output: Output,
    id: i32,
    focused: bool,
    active_workspace: Workspace,
    special_workspace: Workspace,
}

impl Monitor {
    fn visible_workspace(&self) -> &str {
        if self.special_workspace.name.is_empty() {
            &self.active_workspace.name
        } else {
            &self.special_workspace.name
        }
    }

    fn shows(&self, w: &Window) -> bool {
        w.monitor == self.id
            && w.mapped
            && !w.hidden
            && w.workspace.name == self.visible_workspace()
            && w.size[0] > 0
            && w.size[1] > 0
            && w.at[0] < self.output.x + self.output.width_pt()
            && w.at[1] < self.output.y + self.output.height_pt()
            && w.at[0].saturating_add(w.size[0]) > self.output.x
            && w.at[1].saturating_add(w.size[1]) > self.output.y
    }
}

#[derive(Deserialize)]
struct Window {
    address: String,
    pid: i32,
    at: [i32; 2],
    size: [i32; 2],
    monitor: i32,
    workspace: Workspace,
    mapped: bool,
    hidden: bool,
    class: String,
    title: String,
    #[serde(rename = "focusHistoryID")]
    history: i32,
}

impl Window {
    fn selector(&self) -> Result<String, String> {
        let address = self.address.strip_prefix("0x").ok_or("unknown window")?;
        let address = u64::from_str_radix(address, 16).map_err(err)?;
        Ok(format!("address:0x{address:x}"))
    }

    fn handle(&self) -> String {
        let mut h = DefaultHasher::new();
        (&self.address, self.pid, self.monitor, &self.workspace.name, &self.class).hash(&mut h);
        format!("{:016x}", h.finish())
    }
}

pub fn protected_layers(displays: &[DisplayInfo], value: &serde_json::Value) -> Result<Vec<Rect>, String> {
    let [ox, oy] = crate::types::origin(displays);
    let mut result = vec![];
    for output in displays {
        let levels = value[&output.name]["levels"]
            .as_object()
            .ok_or("missing output layers")?;
        for entry in levels.values() {
            for layer in entry.as_array().ok_or("invalid layer list")? {
                let namespace = layer["namespace"].as_str().ok_or("missing layer namespace")?;
                if namespace != "freedom-dive" {
                    continue;
                }
                let [x, y, w, h]: Rect =
                    serde_json::from_value(serde_json::json!([layer["x"], layer["y"], layer["w"], layer["h"]]))
                        .map_err(err)?;
                if w <= 0 || h <= 0 {
                    return Err("unknown panel geometry".into());
                }
                let rect = [x.saturating_sub(ox), y.saturating_sub(oy), w, h];
                result.extend(displays.iter().filter_map(|d| intersection(rect, d.rect(displays))));
            }
        }
    }
    result.sort_unstable();
    result.dedup();
    Ok(result)
}

fn visible(layout: &Layout, monitors: &[Monitor], windows: &[Window]) -> Vec<VisibleWindow> {
    let mut shown = Vec::new();
    for (i, output) in layout.outputs.iter().enumerate() {
        let Some(monitor) = monitors.iter().find(|m| m.output.name == output.name) else {
            continue;
        };
        for window in windows.iter().filter(|w| monitor.shows(w)) {
            shown.push(VisibleWindow {
                display: i as u32 + 1,
                handle: window.handle(),
                focused: window.history == 0,
                class: window.class.clone(),
                app: window.class.chars().take(128).collect(),
                title: window.title.chars().take(240).collect(),
                bounds: [
                    window.at[0] - layout.x,
                    window.at[1] - layout.y,
                    window.size[0],
                    window.size[1],
                ],
            });
        }
    }
    shown.sort_by(|a, b| {
        (a.display, a.bounds[0], a.bounds[1], &a.handle).cmp(&(b.display, b.bounds[0], b.bounds[1], &b.handle))
    });
    shown
}

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Output {
    pub name: String,
    pub x: i32,
    pub y: i32,
    #[serde(rename = "width")]
    width_px: i32,
    #[serde(rename = "height")]
    height_px: i32,
    scale: f64,
    transform: i32,
}

impl Output {
    fn width_pt(&self) -> i32 {
        (f64::from(self.width_px) / self.scale).round() as i32
    }

    fn height_pt(&self) -> i32 {
        (f64::from(self.height_px) / self.scale).round() as i32
    }

    pub fn display(&self, index: usize) -> DisplayInfo {
        DisplayInfo {
            id: index as u32 + 1,
            name: self.name.clone(),
            width_pt: self.width_pt(),
            height_pt: self.height_pt(),
            origin: [self.x, self.y],
            scale: self.scale,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub outputs: Vec<Output>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Layout {
    fn new(mut outputs: Vec<Output>) -> Result<Self, String> {
        for output in &outputs {
            if output.transform != 0 {
                return Err("rotated or flipped displays are not supported (transform must be 0)".into());
            }
            if !valid_pixels([output.width_px as usize, output.height_px as usize]) {
                return Err("invalid display resolution or output exceeds 17 MP".into());
            }
        }
        outputs.sort_by_key(|o| (o.y, o.x));
        let displays: Vec<_> = outputs.iter().enumerate().map(|(i, o)| o.display(i)).collect();
        display_slots(&displays)?;
        let [x, y] = crate::types::origin(&displays);
        let width = (outputs.iter().map(|o| o.x + o.width_pt()).max().unwrap() - x) as u32;
        let height = (outputs.iter().map(|o| o.y + o.height_pt()).max().unwrap() - y) as u32;
        Ok(Self {
            outputs,
            x,
            y,
            width,
            height,
        })
    }

    pub fn displays(&self) -> Vec<DisplayInfo> {
        self.outputs.iter().enumerate().map(|(i, o)| o.display(i)).collect()
    }

    pub fn at_corner(&self, (x, y): (i32, i32)) -> bool {
        self.outputs
            .iter()
            .any(|o| x.abs_diff(o.x) <= 2 && y.abs_diff(o.y) <= 2)
    }

    pub fn relative(&self, x: f64, y: f64) -> Result<(u32, u32), String> {
        if !self.outputs.iter().any(|o| {
            x >= o.x as f64 && y >= o.y as f64 && x < (o.x + o.width_pt()) as f64 && y < (o.y + o.height_pt()) as f64
        }) {
            return Err("target is outside the visible outputs".into());
        }
        Ok(((x - self.x as f64) as u32, (y - self.y as f64) as u32))
    }
}

#[cfg(test)]
pub fn dual_layout() -> Layout {
    Layout::new(
        serde_json::from_str(
            r#"[{"name":"DP-3","x":0,"y":0,"width":3440,"height":1440,"transform":0,"scale":1},
            {"name":"DP-1","x":760,"y":-1080,"width":1920,"height":1080,"transform":0,"scale":1}]"#,
        )
        .unwrap(),
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITORS: &str = r#"[{"name":"output","x":0,"y":0,"width":1000,"height":700,"transform":0,"scale":1,
        "id":4,"focused":true,"activeWorkspace":{"name":"20"},"specialWorkspace":{"name":""}}]"#;
    const CLIENTS: &str = r#"[{"monitor":4,"address":"0xacd","pid":315,"at":[10,25],"size":[980,660],"workspace":{"name":"20"},"mapped":true,"hidden":false,"class":"kitty","title":"Shell","focusHistoryID":1}]"#;
    const CURSOR: (&str, &str) = ("j/cursorpos", r#"{"x":0,"y":0}"#);

    fn with_mock(requests: Vec<(&str, &str)>, run: impl FnOnce(HyprIPC)) {
        let temp = tempfile::tempdir().unwrap();
        let c = HyprIPC(temp.path().join("mock.sock"));
        let socket = std::os::unix::net::UnixListener::bind(&c.0).unwrap();
        socket.set_nonblocking(true).unwrap();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                for (request, response) in requests {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    let mut stream = loop {
                        match socket.accept() {
                            Ok((stream, _)) => break stream,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(1));
                            }
                            Err(e) => panic!("missing request {request}: {e}"),
                        }
                    };
                    let mut bytes = vec![0; request.len()];
                    stream.read_exact(&mut bytes).unwrap();
                    assert_eq!(bytes, request.as_bytes());
                    stream.write_all(response.as_bytes()).unwrap();
                }
            });
            run(c);
        });
    }

    #[test]
    fn close_resolves_a_visible_handle_and_verifies_disappearance() {
        let layout = Layout::new(serde_json::from_str(MONITORS).unwrap()).unwrap();
        let handle = serde_json::from_str::<Vec<Window>>(CLIENTS).unwrap()[0].handle();
        let close = r#"/dispatch hl.dsp.window.close({ window = "address:0xacd" })"#;
        let snapshot = [("j/monitors", MONITORS), ("j/clients", CLIENTS)];
        with_mock(snapshot.to_vec(), |c| {
            assert!(
                c.close_window(&Cursor::default(), &layout, "missing", || Ok(()))
                    .unwrap_err()
                    .contains("no longer visible")
            );
        });
        let mut requests = snapshot.to_vec();
        requests.extend([CURSOR, (close, "rejected")]);
        with_mock(requests, |c| {
            assert!(
                c.close_window(&Cursor::default(), &layout, &handle, || Ok(()))
                    .unwrap_err()
                    .contains("rejected")
            );
        });
        with_mock(vec![("j/clients", CLIENTS)], |c| {
            assert!(
                c.verify_closed("0xacd", Instant::now(), || Ok(()))
                    .unwrap_err()
                    .contains("did not close")
            );
        });
        let mut requests = snapshot.to_vec();
        requests.extend([CURSOR, (close, "ok"), ("j/clients", CLIENTS), ("j/clients", "[]")]);
        with_mock(requests, |c| {
            c.close_window(&Cursor::default(), &layout, &handle, || Ok(())).unwrap()
        });
    }

    #[test]
    fn passive_keyboard_binding_verifies_active_window_without_dispatch() {
        let layout = Layout::new(serde_json::from_str(MONITORS).unwrap()).unwrap();
        let handle = serde_json::from_str::<Vec<Window>>(CLIENTS).unwrap()[0].handle();
        let target = KeyboardTarget {
            handle,
            activate: false,
        };
        for address in ["0xbad", "0xacd"] {
            let active = format!(r#"{{"address":"{address}"}}"#);
            with_mock(
                vec![
                    ("j/monitors", MONITORS),
                    ("j/clients", CLIENTS),
                    ("j/activewindow", &active),
                ],
                |c| {
                    let result = c.focus(&Cursor::default(), &layout, &target);
                    assert_eq!(
                        result,
                        if address == "0xacd" {
                            Ok(())
                        } else {
                            Err("keyboard focus changed".into())
                        }
                    );
                },
            );
        }
    }

    #[test]
    fn dispatch_ok_alone_cannot_confirm_focus() {
        let window = serde_json::from_str::<Vec<Window>>(CLIENTS).unwrap().remove(0);
        let other = ("j/activewindow", r#"{"address":"0xbad"}"#);
        with_mock(
            vec![
                other,
                CURSOR,
                (r#"/dispatch hl.dsp.focus({ window = "address:0xacd" })"#, "ok"),
                CURSOR,
                other,
            ],
            |c| {
                assert!(
                    c.focus_window(&Cursor::default(), &window)
                        .unwrap_err()
                        .contains("could not focus")
                );
            },
        );
    }

    #[test]
    fn all_visible_tiles_keep_their_geometry_and_opaque_handles() {
        let mut monitors: Vec<Monitor> = serde_json::from_str(MONITORS).unwrap();
        let mut top = serde_json::from_str::<Vec<Monitor>>(MONITORS).unwrap().remove(0);
        top.output.name = "upper".into();
        top.output.y = -700;
        top.id = 7;
        top.focused = false;
        monitors.push(top);
        let layout = Layout::new(monitors.iter().map(|m| m.output.clone()).collect()).unwrap();
        let tile = |address: &str, monitor, x, y, history| {
            let mut w = serde_json::from_str::<Vec<Window>>(CLIENTS).unwrap().remove(0);
            w.address = address.into();
            w.at = [x, y];
            w.size = [480, 300];
            w.monitor = monitor;
            w.history = history;
            w
        };
        let mut windows = [
            tile("0xa", 4, 500, 10, 0),
            tile("0xb", 4, 10, 360, 1),
            tile("0xc", 7, 100, -680, 2),
            tile("0xd", 4, 10, 10, 3),
            tile("0xe", 4, 500, 360, 4),
        ];
        windows[0].class = "Brave".into();
        windows[4].mapped = false;
        let shown = visible(&layout, &monitors, &windows);
        assert_eq!(shown.len(), 4);
        for (window, (i, display, x, y)) in
            shown
                .iter()
                .zip([(2, 1, 100, 20), (3, 2, 10, 710), (1, 2, 10, 1060), (0, 2, 500, 710)])
        {
            assert_eq!(window.handle, windows[i].handle());
            assert_eq!(window.display, display);
            assert_eq!(window.bounds, [x, y, 480, 300]);
            assert_eq!(window.focused, i == 0);
        }
        windows.reverse();
        assert_eq!(visible(&layout, &monitors, &windows), shown);
    }

    #[test]
    fn focus_dispatch_resyncs_only_its_own_warp() {
        with_mock(
            vec![
                CURSOR,
                (r#"/dispatch hl.dsp.focus({ monitor = "DP-1" })"#, "ok"),
                ("j/cursorpos", r#"{"x":1000,"y":-540}"#),
                ("j/cursorpos", r#"{"x":1001,"y":-540}"#),
            ],
            |c| {
                let cursor = Cursor::default();
                c.dispatch(&cursor, r#"hl.dsp.focus({ monitor = "DP-1" })"#.into())
                    .unwrap();
                cursor.check((1000, -540)).unwrap();
                assert_eq!(
                    c.dispatch(&cursor, "unexpected".into()).unwrap_err(),
                    "user moved pointer"
                );
            },
        );
    }

    #[test]
    fn drag_across_a_gap_is_rejected_even_with_two_valid_ends() {
        use crate::hyprland::plan::{Held, PlannedEvent::*};
        let layout = dual_layout();
        let mut held = Held::default();
        held.apply(&MouseDown {
            button: crate::hyprland::plan::Button::Left,
        });
        let steps = crate::hyprland::input::paced_pointer(&[MouseMove { x: 1.5, y: 1.5 }], &held, (800, -500));
        assert!(layout.relative(800.5, -499.5).is_ok());
        assert!(layout.relative(1.5, 1.5).is_ok());
        assert!(
            steps
                .iter()
                .any(|e| matches!(e, MouseMove { x, y } if layout.relative(*x, *y).is_err()))
        );
    }

    #[test]
    fn fractional_scales_use_logical_clients_cursor_and_pointer_extents() {
        use crate::hyprland::input::motion_absolute;
        for (scale, w, h) in [
            (0.5, 3840, 2160),
            (1.25, 1536, 864),
            (1.5, 1280, 720),
            (2., 960, 540),
            (4., 480, 270),
        ] {
            let mut monitor = serde_json::from_str::<Vec<Monitor>>(MONITORS).unwrap().remove(0);
            let o = &mut monitor.output;
            o.width_px = 1920;
            o.height_px = 1080;
            o.scale = scale;
            o.x = -w;
            o.y = -10;
            let layout = Layout::new(vec![o.clone()]).unwrap();
            let displays = layout.displays();
            let d = &displays[0];
            assert_eq!(d.scale, scale);
            assert_eq!(d.slot(&displays), "primary");
            assert_eq!(d.rect(&displays), [0, 0, w, h]);
            assert_eq!(d.pixel_size(), [1920, 1080]);
            assert_eq!(layout.relative(-0.5, -0.5), Ok((w as u32 - 1, 9)));
            assert!(layout.relative(0., -1.).is_err());
            assert!(layout.at_corner((-w + 2, -8)));
            assert!(!layout.at_corner((-w + 3, -10)));
            assert_eq!(
                motion_absolute(&layout, -0.5, -0.5).unwrap(),
                [2 * w as u32 - 1, 19, 2 * w as u32, 2 * h as u32]
            );
            let mut client = serde_json::from_str::<Vec<Window>>(CLIENTS).unwrap().remove(0);
            client.at = [-w + 15, 10];
            client.size = [100, 30];
            let shown = visible(&layout, std::slice::from_ref(&monitor), std::slice::from_ref(&client));
            assert_eq!(shown[0].bounds, [15, 20, 100, 30]);
            client.at[0] = 0;
            assert!(!monitor.shows(&client));
        }
        with_mock(vec![("j/cursorpos", r#"{"x":-1,"y":-1}"#)], |ipc| {
            Cursor::default().motion((-1, -1), ipc.cursor().unwrap()).unwrap();
        });
    }

    #[test]
    fn scaled_output_boundaries_allow_rounding_and_reject_overlap_rotation_and_bad_scale() {
        let mut a = dual_layout().outputs.remove(0);
        a.x = -1920;
        a.y = 0;
        a.width_px = 3840;
        a.height_px = 2160;
        a.scale = 2.;
        let mut b = dual_layout().outputs.remove(1);
        b.width_px = 1920;
        b.height_px = 1080;
        let layout = Layout::new(vec![a.clone(), b.clone()]).unwrap();
        assert_eq!((layout.width, layout.height), (3840, 1080));
        assert!(layout.at_corner((0, 0)));
        assert_eq!(layout.relative(0.5, 0.5), Ok((1920, 0)));
        assert_eq!(display_slots(&layout.displays()).unwrap(), "left,right");
        b.x = -1;
        assert!(
            Layout::new(vec![a.clone(), b.clone()])
                .unwrap_err()
                .contains("overlapping")
        );
        for bad in [0., 0.49, 4.01, f64::NAN, f64::INFINITY] {
            b.scale = bad;
            assert!(Layout::new(vec![b.clone()]).unwrap_err().contains("scale"));
        }
        a.transform = 1;
        assert!(Layout::new(vec![a]).unwrap_err().contains("transform"));
        b.scale = 1.5;
        b.width_px = 2560;
        let d = Layout::new(vec![b.clone()]).unwrap().displays().remove(0);
        assert_eq!(d.width_pt, 1707);
        assert!(d.matches_pixels([2560, 1080]));
        assert!(d.matches_pixels([2561, 1080]));
        assert!(!d.matches_pixels([2562, 1080]));
        assert!(!d.matches_pixels([1707, 720]));
        b.width_px = 8192;
        b.height_px = 2160;
        assert!(Layout::new(vec![b]).unwrap_err().contains("17 MP"));
    }

    #[test]
    fn capture_limits_apply_to_physical_outputs_without_counting_empty_space() {
        let mut outputs = dual_layout().outputs;
        for (i, o) in outputs.iter_mut().enumerate() {
            o.width_px = 5120;
            o.height_px = 3200;
            o.scale = 1.25;
            o.x = 0;
            o.y = i as i32 * 2600;
        }
        let layout = Layout::new(outputs).unwrap();
        assert_eq!((layout.width, layout.height), (4096, 5160));
        assert!(layout.relative(0., 2570.).is_err());
    }

    #[test]
    fn signed_layout_keeps_gaps_out_of_input() {
        let layout = dual_layout();
        assert_eq!((layout.width, layout.height), (3440, 2520));
        assert_eq!(layout.relative(760.5, -1079.5).unwrap(), (760, 0));
        assert_eq!(layout.relative(0.5, 0.5).unwrap(), (0, 1080));
        assert_eq!(layout.relative(3439.5, 1439.5).unwrap(), (3439, 2519));
        assert!(layout.relative(759.5, -1.).is_err());
        assert!(layout.relative(2680.5, -10.).is_err());
        assert!(layout.relative(f64::NAN, 0.).is_err());
    }

    #[test]
    fn only_a_visible_window_on_the_active_workspace_can_describe_the_screen() {
        let mut monitors: Vec<Monitor> = serde_json::from_str(MONITORS).unwrap();
        let layout = Layout::new(vec![monitors[0].output.clone()]).unwrap();
        let windows:Vec<Window>=serde_json::from_str(
            r#"[{"monitor":4,"address":"0xacd","pid":315,"at":[10,25],"size":[980,660],"workspace":{"name":"20"},"mapped":true,"hidden":true,"class":"hidden","title":"Hidden","focusHistoryID":0},
            {"monitor":4,"address":"0xacd","pid":315,"at":[10,25],"size":[980,660],"workspace":{"name":"21"},"mapped":true,"hidden":false,"class":"other","title":"Other","focusHistoryID":1},
            {"monitor":4,"address":"0xacd","pid":315,"at":[10,25],"size":[980,660],"workspace":{"name":"20"},"mapped":true,"hidden":false,"class":"editor","title":"Current","focusHistoryID":2},
            {"monitor":4,"address":"0xacd","pid":315,"at":[10,25],"size":[980,660],"workspace":{"name":"special:test"},"mapped":true,"hidden":false,"class":"reader","title":"Overlay","focusHistoryID":3}]"#
        ).unwrap();
        let shown = visible(&layout, &monitors, &windows);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].title, "Current");
        assert!(!shown[0].focused);
        assert_eq!(shown[0].bounds, [10, 25, 980, 660]);
        monitors[0].special_workspace.name = "special:test".into();
        let overlay = visible(&layout, &monitors, &windows);
        assert_eq!(overlay.len(), 1);
        assert_eq!(overlay[0].title, "Overlay");
    }

    #[test]
    fn layers_share_signed_client_origin_and_clip_to_each_output() {
        let mut monitors: Vec<Monitor> = serde_json::from_str(MONITORS).unwrap();
        let mut top = serde_json::from_str::<Vec<Monitor>>(MONITORS).unwrap().remove(0);
        top.output.name = "above".into();
        top.output.y = -700;
        top.output.x = -100;
        top.id = 5;
        monitors.push(top);
        let layout = Layout::new(monitors.into_iter().map(|m| m.output).collect()).unwrap();
        let mut layers = serde_json::json!({"above":{"levels":{"3":[
            {"namespace":"freedom-dive","x":-20,"y":-10,"w":80,"h":30},
            {"namespace":"wallpaper","x":0,"y":0,"w":100,"h":100}
        ]}},"output":{"levels":{}}});
        assert_eq!(
            protected_layers(&layout.displays(), &layers).unwrap(),
            [[80, 690, 80, 10], [100, 700, 60, 20]]
        );
        layers["above"]["levels"]["3"][0]["w"] = serde_json::Value::Null;
        assert!(protected_layers(&layout.displays(), &layers).is_err());
        assert!(protected_layers(&layout.displays(), &serde_json::json!({})).is_err());
    }
    #[test]
    fn already_active_handle_issues_no_dispatch() {
        let layout = Layout::new(serde_json::from_str(MONITORS).unwrap()).unwrap();
        let clients = CLIENTS.replace("ID\":1", "ID\":0");
        let target = serde_json::from_str::<Vec<Window>>(&clients).unwrap()[0].handle();
        with_mock(
            vec![
                ("j/monitors", MONITORS),
                ("j/clients", &clients),
                ("j/workspaces", "[]"),
                ("j/layers", r#"{"output":{"levels":{}}}"#),
                ("j/activewindow", r#"{"address":"0xacd"}"#),
                ("j/monitors", MONITORS),
                ("j/clients", &clients),
            ],
            |c| {
                assert_eq!(
                    c.open(&Cursor::default(), &layout, &format!("window {target}"))
                        .unwrap(),
                    "kitty"
                );
            },
        )
    }
}
