//! Differential table: tricky scalars run through yaml-rs and compared with PyYAML 6.0.3
//! (`yaml.safe_load` on CPython 3.15) outputs, pasted below as constants. Each row is
//! `(document, PyYAML result)`, where the result is `null`, `bool:..`, `int:..`, `float:..`
//! (Python `repr`, `nan` for NaN), `str:..`, `date:..` / `dt:..` (`isoformat`) or `err`.
//! A one-element top-level list is unwrapped on both sides.

use yaml_rs::*;

fn repr(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => format!("bool:{b}"),
        Value::Int(i) => format!("int:{i}"),
        Value::BigInt(s) => format!("int:{s}"),
        Value::Float(f) if f.is_nan() => "float:nan".into(),
        Value::Float(f) => format!("float:{f:?}"),
        Value::Str(s) => format!("str:{s}"),
        Value::Timestamp(t) => {
            let d = format!("{:04}-{:02}-{:02}", t.year, t.month, t.day);
            match t.time {
                None => format!("date:{d}"),
                Some(t) => {
                    let mut s = format!("dt:{d}T{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
                    if t.microsecond != 0 {
                        s += &format!(".{:06}", t.microsecond);
                    }
                    if let Some(o) = t.offset_minutes {
                        s += &format!(
                            "{}{:02}:{:02}",
                            if o < 0 { '-' } else { '+' },
                            o.abs() / 60,
                            o.abs() % 60
                        );
                    }
                    s
                }
            }
        }
        other => format!("other:{other:?}"),
    }
}

const PYYAML: &[(&str, &str)] = &[
    ("!!int \" 017\"\n", "int:17"),
    ("!!int \" 0x1F\"\n", "err"),
    ("!!int \" -0x1F\"\n", "err"),
    ("!!int \"0x 1F\"\n", "int:31"),
    ("!!int \"0x0x1F\"\n", "int:31"),
    ("!!int \"0b0b11\"\n", "int:3"),
    ("!!int \"0o17\"\n", "int:15"),
    ("!!int \"017 \"\n", "int:15"),
    ("!!int \"0 \"\n", "int:0"),
    ("!!int \"- 5\"\n", "int:-5"),
    ("!!int \"--5\"\n", "int:5"),
    ("!!int \"+-5\"\n", "int:-5"),
    ("!!int \" 12 \"\n", "int:12"),
    ("!!int \"0x-1F\"\n", "int:-31"),
    ("!!int \"-0x-1F\"\n", "int:31"),
    ("!!int \"0X1F\"\n", "err"),
    ("!!int \"0b\"\n", "err"),
    ("!!int \"0x\"\n", "err"),
    ("!!int \"-\"\n", "err"),
    ("!!int \"\"\n", "err"),
    ("!!int \"1:-30\"\n", "int:30"),
    ("!!int \"1:+30\"\n", "int:90"),
    ("!!int \"-1:-30\"\n", "int:-30"),
    ("!!int \"1: 30\"\n", "int:90"),
    ("!!int \"1:30 \"\n", "int:90"),
    ("!!int \"1::30\"\n", "err"),
    ("!!int \"1:\"\n", "err"),
    ("!!int \":30\"\n", "err"),
    ("!!int \"0:30\"\n", "err"),
    (
        "!!int \"1:18446744073709551615\"\n",
        "int:18446744073709551675",
    ),
    (
        "!!int \"1:99999999999999999999999999999\"\n",
        "int:100000000000000000000000000059",
    ),
    (
        "!!int \"-1:99999999999999999999\"\n",
        "int:-100000000000000000059",
    ),
    (
        "!!int \"1:2:-99999999999999999999\"\n",
        "int:-99999999999999996279",
    ),
    (
        "!!int \"99999999999999999999:-99999999999999999999\"\n",
        "int:5899999999999999999941",
    ),
    ("!!int \"1_0:3_0\"\n", "int:630"),
    (
        "!!int \"18446744073709551615:18446744073709551615:18446744073709551615\"\n",
        "int:67533530053850668462515",
    ),
    ("!!int \" 000000000000000000000000012\"\n", "int:12"),
    (
        "!!int \" 123456789012345678901234567890\"\n",
        "int:123456789012345678901234567890",
    ),
    ("!!int \"9223372036854775808\"\n", "int:9223372036854775808"),
    (
        "!!int \"-9223372036854775808\"\n",
        "int:-9223372036854775808",
    ),
    ("!!int \"1:-1:-1\"\n", "int:3539"),
    ("!!int \"1:0\"\n", "int:60"),
    ("!!int \"a\"\n", "err"),
    ("!!int \"1.5\"\n", "err"),
    ("!!float \" .inf\"\n", "err"),
    ("!!float \" 1.5\"\n", "float:1.5"),
    ("!!float \"1.5 \"\n", "float:1.5"),
    ("!!float \"inf\"\n", "float:inf"),
    ("!!float \"-inf\"\n", "float:-inf"),
    ("!!float \"infinity\"\n", "float:inf"),
    ("!!float \"nan\"\n", "float:nan"),
    ("!!float \"+.5\"\n", "float:0.5"),
    ("!!float \"1:30.5\"\n", "float:90.5"),
    ("!!float \"1: 30\"\n", "float:90.0"),
    ("!!float \"1:-30.5\"\n", "float:29.5"),
    ("!!float \"- 1.5\"\n", "float:-1.5"),
    ("!!float \"--1.5\"\n", "float:1.5"),
    ("!!float \".INF\"\n", "float:inf"),
    ("!!float \"-.inf\"\n", "float:-inf"),
    ("!!float \"1e3\"\n", "float:1000.0"),
    ("!!float \"0x10\"\n", "err"),
    ("!!float \"1_000.5\"\n", "float:1000.5"),
    ("!!float \"1:\"\n", "err"),
    ("!!float \"\"\n", "err"),
    ("!!float \"1:inf\"\n", "float:inf"),
    ("!!float |\n  .inf\n", "err"),
    ("!!float |\n  1.5\n", "float:1.5"),
    ("!!int |\n  12\n", "int:12"),
    ("- ! |\n  2001-12-14\n", "date:2001-12-14"),
    (
        "- ! |\n  2001-12-14 21:59:43.10 -5\n",
        "dt:2001-12-14T21:59:43.100000-05:00",
    ),
    (
        "- ! |\n  2001-12-14t21:59:43.10-05:00\n",
        "dt:2001-12-14T21:59:43.100000-05:00",
    ),
    ("- ! |\n  .inf\n", "err"),
    ("- ! |\n  1.5\n", "float:1.5"),
    ("- ! |\n  yes\n", "err"),
    ("- ! |\n  ~\n", "null"),
    ("- ! |\n  1:30\n", "int:90"),
    ("- ! |\n  0x1F\n", "int:31"),
    ("- ! |\n  017\n", "int:15"),
    ("- ! |\n  1_000\n", "int:1000"),
    ("- ! >\n  12\n", "int:12"),
    ("- ! |\n  abc\n", "str:abc\n"),
    ("- ! |\n  1:30.5\n", "float:90.5"),
    ("!!timestamp \"2001-12-14\n\"\n", "err"),
    ("!!timestamp \" 2001-12-14\"\n", "err"),
    ("!!timestamp \"2001-12-14 \"\n", "err"),
    ("!!bool \"yes\n\"\n", "err"),
    ("!!null \"x\"\n", "null"),
    ("- 0b101\n", "int:5"),
    ("- 0x1F\n", "int:31"),
    ("- 017\n", "int:15"),
    ("- 1:30\n", "int:90"),
    ("- -1:30\n", "int:-90"),
    ("- 190:20:30.15\n", "float:685230.15"),
    ("- 2001-12-14\n", "date:2001-12-14"),
    (
        "- 2002-12-14t21:59:43.10-05:00\n",
        "dt:2002-12-14T21:59:43.100000-05:00",
    ),
];

#[test]
fn scalars_match_pyyaml() {
    let mut bad = Vec::new();
    for (src, want) in PYYAML {
        let got = match load(src) {
            Ok(Value::Seq(mut v)) if v.len() == 1 => repr(&v.remove(0)),
            Ok(v) => repr(&v),
            Err(_) => "err".into(),
        };
        if got != *want {
            bad.push(format!("{src:?}: yaml-rs {got}, PyYAML {want}"));
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches:\n{}",
        bad.len(),
        bad.join("\n")
    );
}
