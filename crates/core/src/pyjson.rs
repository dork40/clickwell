//! JSON text exactly as Python's `json.dumps` writes it, plus the few Python value rules the
//! settings files rely on. Keeps both versions' files byte-identical, so they can be swapped.

use serde_json::Value;

/// Settings objects keep their key order and any key this version doesn't know.
pub type Map = serde_json::Map<String, Value>;

/// `repr(float)`: shortest digits that read back the same, exponent below 1e-4 and from 1e16.
pub fn float_repr(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let sci = format!("{f:e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if f != 0.0 && !(-4..16).contains(&exp) {
        return format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    let s = format!("{f}");
    if s.contains('.') { s } else { s + ".0" }
}

/// A JSON string with everything outside ASCII escaped (`ensure_ascii=True`).
pub fn quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            ' '..='~' => o.push(c),
            _ => {
                for u in c.encode_utf16(&mut [0; 2]) {
                    o.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    o.push('"');
    o
}

fn write(v: &Value, indent: Option<usize>, level: usize, o: &mut String) {
    let newline = |o: &mut String, level: usize| {
        if let Some(n) = indent {
            o.push('\n');
            o.extend(std::iter::repeat_n(' ', n * level));
        }
    };
    let sep = if indent.is_some() { "," } else { ", " };
    match v {
        Value::Null => o.push_str("null"),
        Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => o.push_str(&float_repr(f)),
            _ => o.push_str(&n.to_string()),
        },
        Value::String(s) => o.push_str(&quote(s)),
        Value::Array(a) if a.is_empty() => o.push_str("[]"),
        Value::Object(m) if m.is_empty() => o.push_str("{}"),
        Value::Array(a) => {
            o.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    o.push_str(sep);
                }
                newline(o, level + 1);
                write(x, indent, level + 1, o);
            }
            newline(o, level);
            o.push(']');
        }
        Value::Object(m) => {
            o.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    o.push_str(sep);
                }
                newline(o, level + 1);
                o.push_str(&quote(k));
                o.push_str(": ");
                write(x, indent, level + 1, o);
            }
            newline(o, level);
            o.push('}');
        }
    }
}

/// `json.dumps(v)`
pub fn dumps(v: &Value) -> String {
    let mut o = String::new();
    write(v, None, 0, &mut o);
    o
}

/// `json.dumps(v, indent=2)`
pub fn dumps_pretty(v: &Value) -> String {
    let mut o = String::new();
    write(v, Some(2), 0, &mut o);
    o
}

/// Python's idea of true: not None, False, 0, "" or empty.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
    }
}

/// A number, or a bool as 0/1; `default` for anything else.
pub fn num(v: Option<&Value>, default: f64) -> f64 {
    match v {
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(v) => v.as_f64().unwrap_or(default),
        None => default,
    }
}

/// `int(v or 0)`
pub fn int(v: Option<&Value>) -> i64 {
    num(v, 0.0) as i64
}

pub fn text(v: Option<&Value>) -> &str {
    v.and_then(Value::as_str).unwrap_or("")
}

/// `round(v, digits)`: correctly rounded, ties to even, like Python.
pub fn round(v: f64, digits: usize) -> f64 {
    format!("{v:.digits$}").parse().unwrap_or(v)
}

pub fn parse_map(s: &str) -> Option<Map> {
    match serde_json::from_str(s) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}
