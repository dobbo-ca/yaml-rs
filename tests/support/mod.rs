//! Canonical text dump of nodes and values, mirrored by `tests/canon.py` so the two can be
//! diffed against PyYAML.
#![allow(dead_code)]

use std::fmt::Write;
use yaml_rs::*;

pub fn jstr(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{8}' => o.push_str("\\b"),
            '\u{c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e && (c as u32) != 0x7f => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    write!(o, "\\u{u:04x}").unwrap();
                }
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn ts(t: &Timestamp) -> String {
    let mut o = format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
    if let Some(tm) = &t.time {
        write!(o, "T{:02}:{:02}:{:02}", tm.hour, tm.minute, tm.second).unwrap();
        if tm.microsecond != 0 {
            write!(o, ".{:06}", tm.microsecond).unwrap();
        }
        if let Some(off) = tm.offset_minutes {
            let (s, a) = if off < 0 { ('-', -off) } else { ('+', off) };
            write!(o, "{s}{:02}:{:02}", a / 60, a % 60).unwrap();
        }
    }
    o
}

pub fn value(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => format!("i:{i}"),
        Value::BigInt(s) => format!("i:{s}"),
        Value::Float(f) if f.is_nan() => "f:nan".into(),
        Value::Float(f) => format!("f:{:016x}", f.to_bits()),
        Value::Str(s) => format!("s:{}", jstr(s)),
        Value::Bytes(b) => format!(
            "b:{}",
            b.iter().map(|x| format!("{x:02x}")).collect::<String>()
        ),
        Value::Timestamp(t) => format!("t:{}", ts(t)),
        Value::Seq(s) => format!("[{}]", s.iter().map(value).collect::<Vec<_>>().join(", ")),
        Value::Map(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{} => {}", value(k), value(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Set(s) => {
            let mut items: Vec<_> = s.iter().map(value).collect();
            items.sort();
            format!("set{{{}}}", items.join(", "))
        }
    }
}

fn marks(n: &Node) -> String {
    format!(
        "{}:{}:{}-{}:{}:{}",
        n.start.line, n.start.column, n.start.index, n.end.line, n.end.column, n.end.index
    )
}

pub fn node(n: &Node, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    match &n.kind {
        NodeKind::Scalar { value, style } => {
            let st = match style {
                ScalarStyle::Plain => "-",
                ScalarStyle::SingleQuoted => "'",
                ScalarStyle::DoubleQuoted => "\"",
                ScalarStyle::Literal => "|",
                ScalarStyle::Folded => ">",
            };
            writeln!(out, "{pad}S {} {st} {} {}", n.tag, marks(n), jstr(value)).unwrap();
        }
        NodeKind::Sequence { items, flow } => {
            writeln!(
                out,
                "{pad}Q {} {} {}",
                n.tag,
                if *flow { "F" } else { "B" },
                marks(n)
            )
            .unwrap();
            for i in items {
                node(i, depth + 1, out);
            }
        }
        NodeKind::Mapping { pairs, flow } => {
            writeln!(
                out,
                "{pad}M {} {} {}",
                n.tag,
                if *flow { "F" } else { "B" },
                marks(n)
            )
            .unwrap();
            for (k, v) in pairs {
                node(k, depth + 1, out);
                node(v, depth + 1, out);
            }
        }
    }
}

pub fn canon_all(text: &str) -> String {
    let mut o = String::from("NODES\n");
    match compose_all(text) {
        Ok(docs) => {
            for d in docs {
                node(&d, 0, &mut o);
                o.push_str("---\n");
            }
        }
        Err(_) => o.push_str("ERROR\n"),
    }
    o.push_str("VALUES\n");
    match load_all(text) {
        Ok(vs) => vs.iter().for_each(|v| writeln!(o, "{}", value(v)).unwrap()),
        Err(_) => o.push_str("ERROR\n"),
    }
    o.push_str("PERMISSIVE\n");
    match load_all_permissive(text) {
        Ok(vs) => vs.iter().for_each(|v| writeln!(o, "{}", value(v)).unwrap()),
        Err(_) => o.push_str("ERROR\n"),
    }
    o
}
