//! Differential tests: every case in `golden.txt` was run through PyYAML 6 (`tests/gen_golden.py`);
//! the Rust node tree (tags, styles, marks) and constructed values must match exactly.

mod support;

fn unjson(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    assert_eq!(b[0], '"');
    let mut out = String::new();
    let mut units: Vec<u16> = Vec::new();
    let flush = |units: &mut Vec<u16>, out: &mut String| {
        if !units.is_empty() {
            out.push_str(&String::from_utf16(units).expect("valid utf16"));
            units.clear();
        }
    };
    let mut i = 1;
    while i < b.len() - 1 {
        if b[i] == '\\' {
            i += 1;
            if b[i] == 'u' {
                let h: String = b[i + 1..i + 5].iter().collect();
                units.push(u16::from_str_radix(&h, 16).unwrap());
                i += 5;
                continue;
            }
            flush(&mut units, &mut out);
            out.push(match b[i] {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                c => c,
            });
        } else {
            flush(&mut units, &mut out);
            out.push(b[i]);
        }
        i += 1;
    }
    flush(&mut units, &mut out);
    out
}

#[test]
fn matches_pyyaml() {
    let golden = include_str!("golden.txt");
    let mut failures = Vec::new();
    let mut n = 0;
    for line in golden.lines() {
        let mut f = line.split('\t');
        let (name, yaml, want) = (
            f.next().unwrap(),
            unjson(f.next().unwrap()),
            unjson(f.next().unwrap()),
        );
        n += 1;
        let got = support::canon_all(&yaml);
        if got != want {
            let diff = want
                .lines()
                .zip(got.lines())
                .find(|(w, g)| w != g)
                .map(|(w, g)| format!("want: {w}\ngot:  {g}"))
                .unwrap_or_else(|| format!("length differs\n{want}--\n{got}"));
            failures.push(format!("--- {name}\ninput: {yaml:?}\n{diff}"));
        }
    }
    assert!(n > 300, "golden corpus missing");
    assert!(
        failures.is_empty(),
        "{} of {n} cases differ from PyYAML:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
