use super::plan::Button;

const NAMED: &[(&str, u32)] = &[
    ("delete", 0xffff),
    ("backspace", 0xff08),
    ("tab", 0xff09),
    ("return", 0xff0d),
    ("enter", 0xff0d),
    ("escape", 0xff1b),
    ("esc", 0xff1b),
    ("forwarddelete", 0xffff),
    ("home", 0xff50),
    ("left", 0xff51),
    ("up", 0xff52),
    ("right", 0xff53),
    ("down", 0xff54),
    ("pageup", 0xff55),
    ("pagedown", 0xff56),
    ("end", 0xff57),
    ("insert", 0xff63),
    ("help", 0xff6a),
    ("space", 0x0020),
    ("capslock", 0xffe5),
    ("shift", 0xffe1),
    ("rightshift", 0xffe2),
    ("control", 0xffe3),
    ("ctrl", 0xffe3),
    ("rightcontrol", 0xffe4),
    ("option", 0xffe9),
    ("alt", 0xffe9),
    ("rightoption", 0xffea),
    ("cmd", 0xffeb),
    ("win", 0xffeb),
    ("super", 0xffeb),
    ("rightcmd", 0xffec),
    ("mute", 0x1008ff12),
    ("volumedown", 0x1008ff11),
    ("volumeup", 0x1008ff13),
];

pub fn char_keysym(c: char) -> Option<u32> {
    let cp = c as u32;
    match c {
        '\n' => Some(0xff0d),
        '\t' => Some(0xff09),
        _ if c.is_control() => None,
        _ if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) => Some(cp),
        _ => Some(0x0100_0000 + cp),
    }
}

pub fn keysym(key: &str) -> Result<u32, String> {
    let k = key.to_ascii_lowercase();
    if let Some((_, sym)) = NAMED.iter().find(|(n, _)| *n == k) {
        return Ok(*sym);
    }
    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=12).contains(&n)
    {
        return Ok(0xffbe + n - 1);
    }
    let mut chars = k.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => char_keysym(c).ok_or(format!("unsupported Linux key: {key}")),
        _ => Err(format!("unsupported Linux key: {key}")),
    }
}

pub fn scroll_buttons(dx: i64, dy: i64) -> Vec<(u8, u32)> {
    let mut out = Vec::new();
    if dy != 0 {
        out.push((if dy < 0 { 4 } else { 5 }, dy.unsigned_abs().min(100) as u32));
    }
    if dx != 0 {
        out.push((if dx < 0 { 6 } else { 7 }, dx.unsigned_abs().min(100) as u32));
    }
    out
}

pub fn evdev_button(b: Button) -> i32 {
    match b {
        Button::Left => 0x110,
        Button::Right => 0x111,
        Button::Middle => 0x112,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_chars_and_buttons() {
        assert_eq!(keysym("Return"), Ok(0xff0d));
        assert_eq!(keysym("delete"), Ok(0xffff));
        assert_eq!(keysym("backspace"), Ok(0xff08));
        assert_eq!(keysym("forwarddelete"), Ok(0xffff));
        assert_eq!(keysym("cmd"), Ok(0xffeb));
        assert_eq!(keysym("f12"), Ok(0xffc9));
        assert_eq!(keysym("a"), Ok(0x61));
        assert_eq!(keysym("/"), Ok(0x2f));
        assert!(keysym("f13").is_err());
        assert!(keysym("hyper").is_err());
        assert_eq!(char_keysym('é'), Some(0xe9));
        assert_eq!(char_keysym('€'), Some(0x0100_20ac));
        assert_eq!(char_keysym('\u{7}'), None);
        assert_eq!(scroll_buttons(0, -3), vec![(4, 3)]);
        assert_eq!(scroll_buttons(2, 1), vec![(5, 1), (7, 2)]);

        assert_eq!(evdev_button(Button::Left), 0x110);
    }
}
