//! Software button remapping for any mouse. The actions, as stored in settings.json:
//!
//! ```text
//! {"type": "button", "code": "BTN_MIDDLE"}     another mouse button, held while you hold
//! {"type": "key", "keys": "ctrl+shift+t"}      a key or shortcut, held while you hold
//! {"type": "macro", "text": "hi{enter}{wait 200}{ctrl+v}"}   typed on press, US layout
//! {"type": "command", "cmd": "notify-send hi"} shell command on press
//! {"type": "disabled"}
//! ```

use crate::Res;
use crate::debounce::BUTTONS as BUTTON_RANGE;
use crate::keys_table::KEYS;
use crate::pyjson::{Map, text};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// In the order people think of them.
pub const BUTTONS: [(&str, &str); 8] = [
    ("BTN_LEFT", "Left"),
    ("BTN_RIGHT", "Right"),
    ("BTN_MIDDLE", "Middle"),
    ("BTN_SIDE", "Side (back)"),
    ("BTN_EXTRA", "Extra (forward)"),
    ("BTN_FORWARD", "Forward"),
    ("BTN_BACK", "Back"),
    ("BTN_TASK", "Task"),
];
pub const TYPES: [(&str, &str); 5] = [
    ("button", "Another button"),
    ("key", "Key or shortcut"),
    ("macro", "Text / macro"),
    ("command", "Run a command"),
    ("disabled", "Disabled"),
];

const LEFTSHIFT: u16 = 42;

pub fn button_label(code: &str) -> &str {
    BUTTONS.iter().find(|b| b.0 == code).map_or(code, |b| b.1)
}

pub fn button_name(code: u16) -> Option<&'static str> {
    BUTTONS.iter().map(|b| b.0).find(|n| lookup(n) == Some(code))
}

fn lookup(name: &str) -> Option<u16> {
    KEYS.binary_search_by(|(n, _)| (*n).cmp(name)).ok().map(|i| KEYS[i].1)
}

fn alias(n: &str) -> Option<&'static str> {
    Some(match n {
        "ctrl" | "control" => "LEFTCTRL",
        "shift" => "LEFTSHIFT",
        "alt" => "LEFTALT",
        "altgr" => "RIGHTALT",
        "super" | "meta" | "win" | "cmd" => "LEFTMETA",
        "return" => "ENTER",
        "escape" => "ESC",
        "del" => "DELETE",
        "ins" => "INSERT",
        "pgup" => "PAGEUP",
        "pgdn" => "PAGEDOWN",
        "bksp" => "BACKSPACE",
        "volup" => "VOLUMEUP",
        "voldown" => "VOLUMEDOWN",
        "play" => "PLAYPAUSE",
        "next" => "NEXTSONG",
        "prev" => "PREVIOUSSONG",
        "print" | "prtsc" => "SYSRQ",
        _ => return plain(n),
    })
}

/// Punctuation on a US layout, without shift.
fn plain(n: &str) -> Option<&'static str> {
    Some(match n {
        "-" => "MINUS",
        "=" => "EQUAL",
        "[" => "LEFTBRACE",
        "]" => "RIGHTBRACE",
        ";" => "SEMICOLON",
        "'" => "APOSTROPHE",
        "`" => "GRAVE",
        "\\" => "BACKSLASH",
        "," => "COMMA",
        "." => "DOT",
        "/" => "SLASH",
        _ => return None,
    })
}

/// "ctrl", "a", "F5", "KEY_A" or "BTN_SIDE" to its code.
pub fn key_code(name: &str) -> Res<u16> {
    let n = name.trim();
    if n.is_empty() {
        return Err("empty key name".into());
    }
    let up = n.to_uppercase();
    if (up.starts_with("KEY_") || up.starts_with("BTN_"))
        && let Some(c) = lookup(&up)
    {
        return Ok(c);
    }
    let up = alias(&n.to_lowercase()).map_or(up, str::to_owned);
    lookup(&format!("KEY_{up}")).ok_or_else(|| format!("unknown key {}", py_repr(name)))
}

/// Python's `repr(str)` for the everyday cases, so messages match.
pub(crate) fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut o = String::from(q);
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if c == q => o.extend(['\\', c]),
            c => o.push(c),
        }
    }
    o.push(q);
    o
}

/// "ctrl+shift+t" to codes. "+" itself is written "plus".
pub fn parse_combo(text: &str) -> Res<Vec<u16>> {
    let t = text.replace(' ', "");
    let keys: Vec<_> = t.split('+').filter(|p| !p.is_empty()).collect();
    if keys.is_empty() {
        return Err("no keys given".into());
    }
    keys.iter().map(|p| key_code(if p.eq_ignore_ascii_case("plus") { "EQUAL" } else { p })).collect()
}

/// Shifted characters on a US layout, each followed by its unshifted key.
const SHIFTED: &str = "!1@2#3$4%5^6&7*8(9)0_-+={[}]:;\"'~`|\\<,>.?/";

/// The keys to press together for one character on a US layout.
fn char_keys(ch: char) -> Res<Vec<u16>> {
    let no = || format!("can't type {}", py_repr(&ch.to_string()));
    let (name, shift) = match ch {
        'a'..='z' | '0'..='9' => (ch.to_ascii_uppercase().to_string(), false),
        'A'..='Z' => (ch.to_string(), true),
        ' ' => ("SPACE".into(), false),
        '\n' => ("ENTER".into(), false),
        '\t' => ("TAB".into(), false),
        _ => match plain(&ch.to_string()) {
            Some(p) => (p.into(), false),
            None => {
                let pairs: Vec<char> = SHIFTED.chars().collect();
                let base = pairs.chunks(2).find(|p| p[0] == ch).ok_or_else(no)?[1].to_string();
                (plain(&base).map_or(base, str::to_owned), true)
            }
        },
    };
    let k = lookup(&format!("KEY_{name}")).ok_or_else(no)?;
    Ok(if shift { vec![LEFTSHIFT, k] } else { vec![k] })
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Keys(Vec<u16>),
    /// Seconds.
    Wait(f64),
}

/// "wait 200", "delay 2s", "sleep3ms"
fn parse_wait(tok: &str) -> Option<f64> {
    let t = tok.to_lowercase();
    let rest = ["wait", "delay", "sleep"].iter().find_map(|w| t.strip_prefix(w))?.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
    let n: f64 = rest[..end].parse().ok()?;
    match rest[end..].trim_start() {
        "" | "ms" => Some(n / 1000.0),
        "s" => Some(n),
        _ => None,
    }
}

/// "hi{enter}{wait 200}{ctrl+v}" to steps. "{{" types "{".
pub fn parse_macro(text: &str) -> Res<Vec<Step>> {
    let t = text.replace("{{", "\0").replace("}}", "\u{1}");
    let unescape = |c: char| match c {
        '\0' => '{',
        '\u{1}' => '}',
        c => c,
    };
    let (mut steps, mut rest) = (vec![], t.as_str());
    while let Some(c) = rest.chars().next() {
        // a token is "{...}" with no brace inside; a lone brace is just typed
        if c == '{'
            && let Some(end) = rest[1..].find(['{', '}']).map(|i| i + 1)
            && rest[end..].starts_with('}')
        {
            let tok = rest[1..end].trim();
            steps.push(match parse_wait(tok) {
                Some(s) => Step::Wait(s),
                None => Step::Keys(parse_combo(tok)?),
            });
            rest = &rest[end + 1..];
        } else {
            steps.push(Step::Keys(char_keys(unescape(c))?));
            rest = &rest[c.len_utf8()..];
        }
    }
    Ok(steps)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MacroEvent {
    Key(u16, i32),
    Sleep(f64),
}

pub fn macro_events(steps: &[Step]) -> Vec<MacroEvent> {
    let mut out = vec![];
    for s in steps {
        match s {
            Step::Wait(t) => out.push(MacroEvent::Sleep(*t)),
            Step::Keys(k) => {
                out.extend(k.iter().map(|&c| MacroEvent::Key(c, 1)));
                out.extend(k.iter().rev().map(|&c| MacroEvent::Key(c, 0)));
                out.push(MacroEvent::Sleep(0.008));
            }
        }
    }
    out
}

/// A checked action, ready to run.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Hold(Vec<u16>),
    Macro(Vec<MacroEvent>),
    Command(String),
    Disabled,
}

/// Check a stored action; the error says why it can't work.
pub fn compile(a: &Map) -> Res<Action> {
    let t = text(a.get("type"));
    Ok(match t {
        "button" => {
            let c = key_code(text(a.get("code")))?;
            if !BUTTON_RANGE.contains(&c) {
                return Err("not a mouse button".into());
            }
            Action::Hold(vec![c])
        }
        "key" => Action::Hold(parse_combo(text(a.get("keys")))?),
        "macro" => Action::Macro(macro_events(&parse_macro(text(a.get("text")))?)),
        "command" => {
            let c = text(a.get("cmd"));
            if c.trim().is_empty() {
                return Err("empty command".into());
            }
            Action::Command(c.into())
        }
        "disabled" => Action::Disabled,
        _ if a.contains_key("type") => return Err(format!("unknown action {}", py_repr(t))),
        _ => return Err("unknown action None".into()),
    })
}

/// One line for the settings page.
pub fn describe(a: &Map) -> String {
    let t = |k: &str| text(a.get(k));
    match t("type") {
        "button" if a.contains_key("code") => format!("→ {}", button_label(t("code"))),
        "button" => "→ ?".into(),
        "key" => format!("→ {}", t("keys")),
        "macro" => format!("types {}", t("text")),
        "command" => format!("runs {}", t("cmd")),
        "disabled" => "Disabled".into(),
        _ => "Normal".into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Emit(u16, i32),
    Macro(Vec<MacroEvent>),
    Command(String),
}

/// One physical button edge in, what to do out.
#[derive(Default)]
pub struct Remapper {
    map: HashMap<u16, Action>,
}

impl Remapper {
    /// A broken entry leaves its button working normally.
    pub fn new(remap: &Map) -> Self {
        let map = remap.iter().filter_map(|(name, a)| Some((key_code(name).ok()?, compile(a.as_object()?).ok()?)));
        Remapper { map: map.collect() }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Every key the virtual mouse has to announce to be able to send these actions.
    pub fn needed_keys(&self) -> BTreeSet<u16> {
        let mut out = BTreeSet::new();
        for a in self.map.values() {
            match a {
                Action::Hold(k) => out.extend(k),
                Action::Macro(ev) => out.extend(ev.iter().filter_map(|e| match e {
                    MacroEvent::Key(c, _) => Some(*c),
                    MacroEvent::Sleep(_) => None,
                })),
                Action::Command(_) | Action::Disabled => {}
            }
        }
        out
    }

    pub fn handle(&self, code: u16, value: i32) -> Vec<Out> {
        match self.map.get(&code) {
            None => vec![Out::Emit(code, value)],
            Some(Action::Hold(_)) if value == 2 => vec![], // autorepeat isn't for mice
            Some(Action::Hold(k)) if value == 0 => k.iter().rev().map(|&c| Out::Emit(c, 0)).collect(),
            Some(Action::Hold(k)) => k.iter().map(|&c| Out::Emit(c, value)).collect(),
            Some(Action::Macro(ev)) if value == 1 => vec![Out::Macro(ev.clone())],
            Some(Action::Command(c)) if value == 1 => vec![Out::Command(c.clone())],
            Some(_) => vec![],
        }
    }
}

/// The stored remaps of one settings entry.
pub fn of(entry: Option<&Map>) -> Map {
    entry.and_then(|e| e.get("remap")).and_then(Value::as_object).cloned().unwrap_or_default()
}
