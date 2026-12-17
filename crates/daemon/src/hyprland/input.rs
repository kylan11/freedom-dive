use super::{
    keysyms,
    layout::Layout,
    plan::{Button, Held, PlannedEvent},
};

pub fn motion_absolute(layout: &Layout, x: f64, y: f64) -> Result<[u32; 4], String> {
    let (u, v) = layout.relative(x, y)?;
    // Aim at the center of the logical point before the compositor floors the cursor.
    Ok([2 * u + 1, 2 * v + 1, 2 * layout.width, 2 * layout.height])
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Absolute pointer position in global points.
    Motion {
        x: f64,
        y: f64,
    },
    Button {
        button: Button,
        press: bool,
    },
    /// X button 4 to 7, `count` clicks.
    Scroll {
        x_button: u8,
        count: u32,
    },
    Key {
        keysym: u32,
        press: bool,
    },
    Sleep {
        ms: u64,
    },
}

pub fn ops(events: &[PlannedEvent]) -> Result<Vec<Op>, String> {
    let mut out = Vec::new();
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => out.push(Op::Motion { x: *x, y: *y }),
            PlannedEvent::MouseDown { button } => out.push(Op::Button {
                button: *button,
                press: true,
            }),
            PlannedEvent::MouseUp { button } => out.push(Op::Button {
                button: *button,
                press: false,
            }),
            PlannedEvent::Scroll { dx, dy } => {
                for (b, n) in keysyms::scroll_buttons(*dx, *dy) {
                    out.push(Op::Scroll { x_button: b, count: n });
                }
            }
            PlannedEvent::KeyDown { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: true,
            }),
            PlannedEvent::KeyUp { key } => out.push(Op::Key {
                keysym: keysyms::keysym(key)?,
                press: false,
            }),
            PlannedEvent::Unicode { text } => {
                for c in text.chars() {
                    let keysym = keysyms::char_keysym(c).ok_or("bad_command: control character in text")?;
                    out.push(Op::Key { keysym, press: true });
                    out.push(Op::Key { keysym, press: false });
                }
            }
            PlannedEvent::Sleep { ms } => out.push(Op::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

pub fn paced_pointer(events: &[PlannedEvent], held: &Held, start: (i32, i32)) -> Vec<PlannedEvent> {
    use PlannedEvent::*;
    const STEPS: u32 = 12;
    let mut held = held.clone();
    let mut from = (start.0 as f64 + 0.5, start.1 as f64 + 0.5);
    let mut out = Vec::new();
    for event in events {
        match *event {
            MouseMove { x, y } => {
                if held.button_held() {
                    for i in 1..STEPS {
                        let t = f64::from(i) / f64::from(STEPS);
                        out.push(Sleep { ms: 8 });
                        out.push(MouseMove {
                            x: from.0 + (x - from.0) * t,
                            y: from.1 + (y - from.1) * t,
                        });
                    }
                    out.push(Sleep { ms: 8 });
                }
                from = (x, y);
            }
            MouseDown { .. } | MouseUp { .. } => out.push(Sleep { ms: 16 }),
            _ => {}
        }
        out.push(event.clone());
        held.apply(event);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_and_split_hold_have_the_same_paced_path() {
        use super::super::plan::{Mapping, parse, plan};
        use PlannedEvent::*;
        let map = Mapping {
            region: [0., -1080., 3440., 2520.],
            frame: [3440, 2520],
        };
        let drag = plan(&parse("drag 800 960 1040 1200").unwrap(), &map).unwrap();
        let mut held = Held::default();
        let paced = paced_pointer(&drag, &held, (0, 0));
        assert_eq!(&paced[..3], &[drag[0].clone(), Sleep { ms: 16 }, drag[1].clone()]);
        for e in &paced[..3] {
            held.apply(e);
        }
        assert!(held.button_held());
        let split = paced_pointer(&drag[2..], &held, (800, -120));
        assert_eq!(split, paced[3..]);
        assert_eq!(split.len(), 26);
        for (i, pair) in split[..24].as_chunks::<2>().0.iter().enumerate() {
            let d = 20. * (i + 1) as f64;
            assert_eq!(
                *pair,
                [
                    Sleep { ms: 8 },
                    MouseMove {
                        x: 800.5 + d,
                        y: -119.5 + d
                    }
                ]
            );
            held.apply(&pair[1]);
            assert_eq!(held.release_events(), [drag[3].clone()]);
        }
        assert_eq!(split[24..], [Sleep { ms: 16 }, drag[3].clone()]);
        held.apply(&split[25]);
        assert!(held.is_empty());
        assert!(held.let_go_events().is_empty());
    }

    #[test]
    fn click_has_separate_hover_and_press_frames() {
        use PlannedEvent::*;

        let button = Button::Left;
        let click = [MouseMove { x: 1.5, y: 2.5 }, MouseDown { button }, MouseUp { button }];
        let paced = paced_pointer(&click, &Held::default(), (0, 0));
        assert_eq!(
            ops(&paced).unwrap(),
            [
                Op::Motion { x: 1.5, y: 2.5 },
                Op::Sleep { ms: 16 },
                Op::Button { button, press: true },
                Op::Sleep { ms: 16 },
                Op::Button { button, press: false }
            ]
        );
    }

    #[test]
    fn events_to_ops() {
        let ev = vec![
            PlannedEvent::MouseMove { x: 10.5, y: 20.5 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
            PlannedEvent::Scroll { dx: 0, dy: 2 },
            PlannedEvent::KeyDown { key: "ctrl".into() },
            PlannedEvent::KeyUp { key: "ctrl".into() },
            PlannedEvent::Unicode { text: "é\n".into() },
            PlannedEvent::Sleep { ms: 5 },
        ];
        let o = ops(&ev).unwrap();
        assert_eq!(o[0], Op::Motion { x: 10.5, y: 20.5 });
        assert_eq!(o[3], Op::Scroll { x_button: 5, count: 2 });
        assert_eq!(
            o[4],
            Op::Key {
                keysym: 0xffe3,
                press: true
            }
        );
        assert_eq!(
            &o[6..10],
            &[
                Op::Key {
                    keysym: 0xe9,
                    press: true
                },
                Op::Key {
                    keysym: 0xe9,
                    press: false
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: true
                },
                Op::Key {
                    keysym: 0xff0d,
                    press: false
                },
            ]
        );
        assert!(ops(&[PlannedEvent::KeyDown { key: "hyper".into() }]).is_err());
        assert!(ops(&[PlannedEvent::Unicode { text: "\u{7}".into() }]).is_err());
    }
}
