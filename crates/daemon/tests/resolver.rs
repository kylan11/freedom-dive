#[path = "../examples/support/mod.rs"]
mod support;
use freedom_dive::{
    events::Events,
    targets::{MatchError, Windows, sides, window_clause},
    types::*,
};
use serde_json::json;
use support::FakeDesktop;

fn desktop() -> FakeDesktop {
    let mut d = FakeDesktop::new(Events::new(false, |_| {}));
    d.state=serde_json::from_value(json!({
        "visible_windows":[
            {"handle":"1234abcd1234abcd","display":1,"app":"firefox","bounds":[760,0,1920,1080]},
            {"handle":"0xb","display":2,"app":"brave-browser","title":"He’s 100% Done - YouTube - Brave","bounds":[0,1080,1710,1440],"focused":true},
            {"handle":"0xc","display":2,"app":"kitty","title":"Build log","bounds":[1730,1080,1710,1440]}
        ],
        "workspaces":[{"name":"Dev","windows":[["HiddenEditor","0xd"]]}],
        "applications":[{"id":"Mail.desktop","name":"Mail","defaults":["email"],"generic":"Mail Client"}]
    })).unwrap();
    d
}
fn windows(d: &FakeDesktop) -> Windows<'_> {
    Windows {
        state: &d.state,
        displays: &d.displays,
    }
}
#[test]
fn handles_roles_titles_and_sides() {
    let d = desktop();
    let w = windows(&d);
    for name in [
        "left",
        "focused",
        "current",
        "window 0xb",
        "0xb",
        "left brave",
        "lower left browser",
        "brave browser",
        "rav",
        "He s 100% Done - YouTube - Brave",
    ] {
        assert_eq!(w.visible_target(name, None).unwrap().handle, "0xb", "{name}");
    }
    for name in [
        "right",
        "terminal on the right",
        "window 0xc",
        "Build log",
        "kitty window",
        "lower right terminal",
        "kitty terminal",
    ] {
        assert_eq!(w.visible_target(name, None).unwrap().handle, "0xc", "{name}");
    }
    assert_eq!(w.visible_target("1234abcd1234abcd", None).unwrap().display, 1);
    assert!(matches!(
        w.visible_target("browser", None),
        Err(MatchError::Ambiguous(_))
    ));
    for name in [
        "window 0xdead",
        "left kitty",
        "right brave",
        "upper terminal",
        "browser on the right",
        "right spotify",
        "kitty browser",
    ] {
        assert!(w.visible_target(name, None).is_err(), "{name}");
        assert!(w.focus(name).is_err(), "{name}");
    }
    assert!(w.visible_target("window 0xc", Some("upper")).is_err());
}
#[test]
fn monitor_qualifiers() {
    let d = desktop();
    let w = windows(&d);
    for name in [
        "browser on the lower monitor.",
        "lower browser",
        "browser lower",
        "browser lower display",
        "on the lower monitor browser",
        "browser in the lower screen",
        "bottom display browser",
        "browser on bottom display",
        "brave sul monitor inferiore",
        "brave sullo schermo inferiore.",
        "monitor inferiore browser",
    ] {
        assert_eq!(w.visible_target(name, None).unwrap().handle, "0xb", "{name}");
    }
    for name in [
        "window on the upper monitor",
        "upper window",
        "top screen",
        "browser sul monitor superiore",
        "upper monitor browser",
    ] {
        assert_eq!(w.visible_target(name, None).unwrap().display, 1, "{name}");
    }
    assert!(w.visible_target("lower browser on the upper monitor", None).is_err());
}
#[test]
fn own_class_required_for_every_app_term() {
    let mut d = desktop();
    d.state.visible_windows[1].title =
        "Terminal Emulator, Kitty docs, Kitty Window, Kitty Browser, Kitty Terminal".into();
    for q in [
        "terminal emulator",
        "kitty window",
        "kitty browser",
        "kitty terminal",
        "terminal window",
        "kitty docs",
    ] {
        assert!(
            !windows(&d)
                .visible_target(q, Some("lower"))
                .is_ok_and(|w| w.handle == "0xb"),
            "{q}"
        );
    }
    d.state.visible_windows.remove(2);
    for q in [
        "terminal emulator",
        "kitty window",
        "kitty browser",
        "kitty terminal",
        "terminal window",
    ] {
        assert!(windows(&d).visible_target(q, None).is_err(), "{q}");
    }
}
#[test]
fn every_role_handles_desktop_ids_and_uppercase_classes() {
    for (role, apps) in [
        ("browser", "brave brave-browser firefox chromium google-chrome zen"),
        (
            "terminal",
            "kitty alacritty foot konsole org.kde.konsole wezterm com.mitchellh.ghostty",
        ),
        ("paint", "org.kde.kolourpaint"),
        ("video", "mpv vlc"),
        ("player", "mpv vlc"),
        ("brave-browser", "brave"),
    ] {
        for app in apps.split_whitespace() {
            let mut d = desktop();
            let tile = &mut d.state.visible_windows[2];
            tile.app.clear();
            tile.class = app.to_uppercase();
            let w = windows(&d);
            assert_eq!(
                w.visible_target(&format!("lower right {role}"), None).unwrap().handle,
                "0xc",
                "{app}"
            );
            assert!(w.visible_target(&format!("upper right {role}"), None).is_err())
        }
    }
}
#[test]
fn explicit_first_clause_never_degrades_to_side_only() {
    let mut d = desktop();
    let w = windows(&d);
    let s = "address bar of the browser on the right.";
    assert_eq!(window_clause(s), Some("browser on the right"));
    assert_eq!(window_clause("browser on the right"), Some("browser on the right"));
    assert_eq!(window_clause("clock in the top bar"), None);
    assert!(w.target_window("browser on the right", "lower", true).is_err());
    assert!(w.target_window(s, "lower", true).is_err());
    assert!(
        w.target_window("clock in the top bar", "lower", false)
            .unwrap()
            .is_none()
    );
    assert!(w.target_window("search field", "lower", true).unwrap().is_none());
    for desc in [
        "security tab in the browser on the left",
        "Brave search bar",
        "address bar of window 0xb",
        "button on the left",
    ] {
        assert_eq!(w.target_window(desc, "lower", true).unwrap().unwrap().handle, "0xb");
    }
    d.state.visible_windows[2].app = "firefox".into();
    assert!(matches!(
        windows(&d).target_window("box of the browser", "lower", true),
        Err(MatchError::Ambiguous(_))
    ));
}
#[test]
fn self_launch_is_blocked_even_with_an_injected_desktop_catalog() {
    let mut d = desktop();
    for (id, name) in [("freedom-dive", "Freedom Dive"), ("freefall-live", "Freefall Live")] {
        let entry = format!("{id}.desktop");
        d.state.applications.push(Application {
            id: entry.clone(),
            name: name.into(),
            defaults: vec!["assistant".into()],
            ..Default::default()
        });
        for target in [id, name, &entry] {
            assert!(windows(&d).focus(target).is_err());
        }
        for target in ["assistant", "freedom", "freefall"] {
            assert_ne!(windows(&d).focus(target).unwrap(), entry);
        }
    }
}

#[test]
fn focus_visible_hidden_installed_and_monitor() {
    let mut d = desktop();
    let w = windows(&d);
    for (name, target) in [
        ("workspace dev", "workspace Dev"),
        ("workspace 9", "workspace 9"),
        ("right kitty", "window 0xc"),
        ("lower", "window 0xb"),
        ("upper", "window 1234abcd1234abcd"),
        ("Hidden", "window 0xd"),
        ("mail", "Mail.desktop"),
        ("email", "Mail.desktop"),
        ("client", "Mail.desktop"),
    ] {
        assert_eq!(w.focus(name).unwrap(), target);
    }
    d.state.visible_windows[1].focused = false;
    assert!(windows(&d).monitor_window("lower").is_err());
}
#[test]
fn overlapping_tiles_have_no_side_and_invalid_bounds_fail_closed() {
    let mut d = desktop();
    let tiles = &mut d.state.visible_windows;
    tiles[1].bounds = [0, 1080, 800, 400];
    tiles[2].bounds = [0, 1480, 800, 400];
    assert_eq!(sides(&tiles[1], tiles), ["top"]);
    assert_eq!(sides(&tiles[2], tiles), ["bottom"]);
    tiles[2].bounds[1] -= 1;
    assert!(sides(&tiles[2], tiles).is_empty());
    tiles[2].bounds = [1000, 1080, 0, 100];
    assert!(sides(&tiles[1], tiles).is_empty())
}
#[test]
fn window_state_has_stable_fields_and_clears() {
    let mut d = desktop();
    assert_eq!(
        windows(&d).summary(),
        "[windows] upper: firefox handle=1234abcd1234abcd xywh=760,0,1920,1080 | lower: brave-browser (He’s 100% Done - YouTube - Brave) handle=0xb left xywh=0,1080,1710,1440 (focused) | lower: kitty (Build log) handle=0xc right xywh=1730,1080,1710,1440"
    );
    d.state = DesktopState::default();
    assert_eq!(windows(&d).summary(), "[windows] none");
}

#[test]
fn primary_matches_each_side_without_assigning_a_side_to_a_fullscreen_window() {
    let mut d = desktop();
    d.displays.truncate(1);
    d.displays[0].origin = [-100, 25];
    d.displays[0].width_pt = 100;
    d.displays[0].height_pt = 100;
    d.state.visible_windows = serde_json::from_value(json!([
        {"handle":"0xa","display":1,"app":"firefox","bounds":[0,0,45,45],"focused":true},
        {"handle":"0xb","display":1,"app":"kitty","bounds":[55,55,45,45]}
    ]))
    .unwrap();
    let w = windows(&d);
    for query in [
        "browser on the left",
        "top browser",
        "browser at the top",
        "primary browser",
        "browser on the main monitor",
    ] {
        assert_eq!(w.visible_target(query, Some("primary")).unwrap().handle, "0xa");
    }
    for query in [
        "right terminal",
        "terminal on the bottom",
        "terminal at the bottom",
        "right terminal on the primary display",
    ] {
        assert_eq!(w.visible_target(query, None).unwrap().handle, "0xb");
    }
    for query in [
        "browser on the right",
        "browser at the bottom",
        "upper browser",
        "terminal on the left",
        "browser on the left monitor",
    ] {
        assert!(w.visible_target(query, None).is_err(), "{query}");
    }
    assert_eq!(w.focus("primary").unwrap(), "window 0xa");
    d.state.visible_windows.pop();
    let w = windows(&d);
    assert_eq!(w.visible_target("left browser", None).unwrap().handle, "0xa");
    assert!(w.visible_target("right browser", None).is_err());
    d.state.visible_windows[0].bounds = [0, 0, 100, 100];
    for query in ["left browser", "right browser", "top browser", "bottom browser"] {
        assert!(windows(&d).visible_target(query, None).is_err(), "{query}");
    }
}

fn horizontal() -> FakeDesktop {
    let mut d = desktop();
    d.displays[0].origin = [0, 0];
    d.displays[0].width_pt = 2560;
    d.displays[0].height_pt = 1440;
    d.displays[1].origin = [2560, 180];
    d.displays[1].width_pt = 1920;
    d.displays[1].height_pt = 1080;
    d.state.visible_windows = serde_json::from_value(json!([
        {"handle":"0xa","display":1,"app":"firefox","bounds":[1280,0,1280,1440]},
        {"handle":"0xb","display":1,"app":"kitty","bounds":[0,0,1280,1440]},
        {"handle":"0xc","display":2,"app":"brave","bounds":[2560,180,960,1080],"focused":true},
        {"handle":"0xd","display":2,"app":"kitty","bounds":[3520,180,960,1080]}
    ]))
    .unwrap();
    d
}

#[test]
fn horizontal_display_hints_take_precedence_over_a_tile_on_the_opposite_display() {
    let mut d = horizontal();
    let w = windows(&d);
    assert_eq!(w.focus("right").unwrap(), "window 0xc");
    assert_eq!(w.focus("browser on the right").unwrap(), "window 0xc");
    for q in [
        "browser on the right",
        "right browser",
        "right monitor browser",
        "browser on right display",
        "browser in the right screen",
        "left browser on the right monitor",
    ] {
        assert_eq!(w.visible_target(q, None).unwrap().handle, "0xc", "{q}");
        assert!(w.visible_target(q, Some("left")).is_err(), "{q}");
    }
    assert_eq!(w.visible_target("browser on the left", None).unwrap().handle, "0xa");
    assert_eq!(
        w.visible_target("right browser on the left monitor", None)
            .unwrap()
            .handle,
        "0xa"
    );
    assert!(w.visible_target("right browser on the right monitor", None).is_err());
    assert!(
        w.visible_target("left monitor browser on the right monitor", None)
            .is_err()
    );
    assert!(
        w.target_window("address bar of the browser on the right", "left", true)
            .is_err()
    );
    d.state.visible_windows.remove(2);
    for q in ["browser on the right", "right browser", "browser on the right monitor"] {
        for slot in [None, Some("left"), Some("right")] {
            assert!(windows(&d).visible_target(q, slot).is_err(), "{q} {slot:?}");
        }
        assert!(windows(&d).focus(q).is_err());
    }
}

#[test]
fn two_browsers_on_one_horizontal_monitor_can_be_disambiguated_by_side() {
    for display in [1, 2] {
        let mut d = horizontal();
        d.state.visible_windows.retain(|w| w.display == display);
        for w in &mut d.state.visible_windows {
            w.app = "firefox".into();
        }
        let w = windows(&d);
        let slot = if display == 1 { "left" } else { "right" };
        for (side, expected) in [
            ("left", if display == 1 { "0xb" } else { "0xc" }),
            ("right", if display == 1 { "0xa" } else { "0xd" }),
        ] {
            let query = format!("browser on the {side}");
            assert_eq!(w.visible_target(&query, Some(slot)).unwrap().handle, expected);
            assert_eq!(w.visible_target(&query, None).unwrap().handle, expected);
        }
        assert!(
            w.visible_target(&format!("browser on the {slot} monitor"), None)
                .is_err()
        );
        d.state.visible_windows[1].bounds = d.state.visible_windows[0].bounds;
        assert!(windows(&d).visible_target("browser on the right", None).is_err());
    }
}
