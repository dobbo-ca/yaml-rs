//! Implicit tag resolution for plain scalars: PyYAML's `Resolver` regexes, hand-matched.

use crate::node::*;

/// The tag PyYAML's `Resolver.resolve` gives a plain scalar with this text.
pub(crate) fn resolve_plain(v: &str) -> &'static str {
    // Python's `$` also matches before one trailing newline (`! |` scalars end in one).
    let v = match v.strip_suffix('\n') {
        Some(s) if !s.is_empty() => s,
        _ => v,
    };
    let b = v.as_bytes();
    let Some(&first) = b.first() else {
        return TAG_NULL;
    };
    // Registration order in PyYAML: bool, float, int, merge, null, timestamp, value.
    if matches!(
        first,
        b'y' | b'Y' | b'n' | b'N' | b't' | b'T' | b'f' | b'F' | b'o' | b'O'
    ) && is_bool(v)
    {
        return TAG_BOOL;
    }
    if matches!(first, b'-' | b'+' | b'.' | b'0'..=b'9') && is_float(b) {
        return TAG_FLOAT;
    }
    if matches!(first, b'-' | b'+' | b'0'..=b'9') && is_int(b) {
        return TAG_INT;
    }
    if v == "<<" {
        return TAG_MERGE;
    }
    if matches!(v, "~" | "null" | "Null" | "NULL") {
        return TAG_NULL;
    }
    if first.is_ascii_digit() && timestamp_parts(v).is_some_and(|t| t.has_time || t.strict_date) {
        return TAG_TIMESTAMP;
    }
    if v == "=" {
        return TAG_VALUE;
    }
    TAG_STR
}

fn is_bool(v: &str) -> bool {
    matches!(
        v,
        "yes"
            | "Yes"
            | "YES"
            | "no"
            | "No"
            | "NO"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
    )
}

fn all(b: &[u8], f: impl Fn(u8) -> bool) -> bool {
    b.iter().all(|&c| f(c))
}

/// `(?::[0-5]?[0-9])+` consuming all of `b`.
fn sexagesimal_tail(b: &[u8]) -> bool {
    if b.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        if b[i] != b':' {
            return false;
        }
        i += 1;
        let d1 = b.get(i).copied();
        let d2 = b.get(i + 1).copied();
        match (d1, d2) {
            (Some(b'0'..=b'5'), Some(c)) if c.is_ascii_digit() => i += 2,
            (Some(a), _) if a.is_ascii_digit() => i += 1,
            _ => return false,
        }
    }
    true
}

fn is_float(b: &[u8]) -> bool {
    // [-+]?\.(inf|Inf|INF) | \.(nan|NaN|NAN)
    let unsigned = if matches!(b[0], b'-' | b'+') {
        &b[1..]
    } else {
        b
    };
    if matches!(unsigned, b".inf" | b".Inf" | b".INF") {
        return true;
    }
    if matches!(b, b".nan" | b".NaN" | b".NAN") {
        return true;
    }
    // \.[0-9][0-9_]*(exp)?
    if b[0] == b'.' {
        return b.len() > 1 && b[1].is_ascii_digit() && mantissa_exp(&b[1..]);
    }
    // [-+]?[0-9][0-9_]*  then  \. ... | (:grp)+ \. [0-9_]*
    if unsigned.is_empty() || !unsigned[0].is_ascii_digit() {
        return false;
    }
    let n = unsigned
        .iter()
        .take_while(|&&c| c.is_ascii_digit() || c == b'_')
        .count();
    let rest = &unsigned[n..];
    match rest.first() {
        Some(b'.') => mantissa_exp_after_dot(&rest[1..]),
        Some(b':') => {
            // groups, then a dot, then [0-9_]*
            let Some(dot) = rest.iter().position(|&c| c == b'.') else {
                return false;
            };
            sexagesimal_tail(&rest[..dot])
                && all(&rest[dot + 1..], |c| c.is_ascii_digit() || c == b'_')
        }
        _ => false,
    }
}

/// `[0-9][0-9_]*(?:[eE][-+][0-9]+)?` (starting at the first digit).
fn mantissa_exp(b: &[u8]) -> bool {
    let n = b
        .iter()
        .take_while(|&&c| c.is_ascii_digit() || c == b'_')
        .count();
    exp_tail(&b[n..])
}

/// `[0-9_]*(?:[eE][-+][0-9]+)?` after the dot.
fn mantissa_exp_after_dot(b: &[u8]) -> bool {
    let n = b
        .iter()
        .take_while(|&&c| c.is_ascii_digit() || c == b'_')
        .count();
    exp_tail(&b[n..])
}

fn exp_tail(b: &[u8]) -> bool {
    b.is_empty()
        || (b.len() >= 3
            && matches!(b[0], b'e' | b'E')
            && matches!(b[1], b'-' | b'+')
            && all(&b[2..], |c| c.is_ascii_digit()))
}

fn is_int(b: &[u8]) -> bool {
    let u = if matches!(b[0], b'-' | b'+') {
        &b[1..]
    } else {
        b
    };
    if u.is_empty() {
        return false;
    }
    if u.len() > 2
        && u[0] == b'0'
        && u[1] == b'b'
        && all(&u[2..], |c| matches!(c, b'0' | b'1' | b'_'))
    {
        return true;
    }
    if u.len() > 2
        && u[0] == b'0'
        && u[1] == b'x'
        && all(&u[2..], |c| c.is_ascii_hexdigit() || c == b'_')
    {
        return true;
    }
    if u[0] == b'0' {
        return u.len() == 1 || all(&u[1..], |c| matches!(c, b'0'..=b'7' | b'_'));
    }
    if !(b'1'..=b'9').contains(&u[0]) {
        return false;
    }
    let n = u
        .iter()
        .take_while(|&&c| c.is_ascii_digit() || c == b'_')
        .count();
    n == u.len() || sexagesimal_tail(&u[n..])
}

/// Syntactic parts of a timestamp (PyYAML's `timestamp_regexp`); validity is checked by the constructor.
#[derive(Debug, Clone, Default)]
pub(crate) struct TsParts {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub has_time: bool,
    /// Date-only with 2-digit month and day (what the *resolver* accepts without a time).
    pub strict_date: bool,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub micro: u32,
    /// Offset in minutes (`Z` is 0); `None` when no zone is given.
    pub offset: Option<i32>,
}

pub(crate) fn timestamp_parts(v: &str) -> Option<TsParts> {
    let b = v.as_bytes();
    let mut i = 0;
    let digits = |i: &mut usize, min: usize, max: usize| -> Option<u32> {
        let s = *i;
        while *i < b.len() && *i - s < max && b[*i].is_ascii_digit() {
            *i += 1;
        }
        if *i - s < min {
            return None;
        }
        Some(v[s..*i].parse().expect("digits"))
    };
    let mut t = TsParts {
        year: digits(&mut i, 4, 4)?,
        ..Default::default()
    };
    if b.get(i) != Some(&b'-') {
        return None;
    }
    i += 1;
    let ms = i;
    t.month = digits(&mut i, 1, 2)?;
    let mlen = i - ms;
    if b.get(i) != Some(&b'-') {
        return None;
    }
    i += 1;
    let ds = i;
    t.day = digits(&mut i, 1, 2)?;
    t.strict_date = mlen == 2 && i - ds == 2;
    if i == b.len() {
        return Some(t);
    }
    // separator: [Tt] | [ \t]+
    match b[i] {
        b'T' | b't' => i += 1,
        b' ' | b'\t' => {
            while i < b.len() && matches!(b[i], b' ' | b'\t') {
                i += 1;
            }
        }
        _ => return None,
    }
    t.has_time = true;
    t.strict_date = false;
    t.hour = digits(&mut i, 1, 2)?;
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    t.minute = digits(&mut i, 2, 2)?;
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    t.second = digits(&mut i, 2, 2)?;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let s = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let mut f: String = v[s..i].chars().take(6).collect();
        while f.len() < 6 {
            f.push('0');
        }
        t.micro = f.parse().expect("digits");
    }
    let save = i;
    while i < b.len() && matches!(b[i], b' ' | b'\t') {
        i += 1;
    }
    match b.get(i) {
        Some(b'Z') => {
            i += 1;
            t.offset = Some(0);
        }
        Some(&s @ (b'-' | b'+')) => {
            i += 1;
            let h = digits(&mut i, 1, 2)?;
            let mut m = 0;
            if b.get(i) == Some(&b':') {
                i += 1;
                m = digits(&mut i, 2, 2)?;
            }
            let off = (h * 60 + m) as i32;
            t.offset = Some(if s == b'-' { -off } else { off });
        }
        _ => i = save,
    }
    (i == b.len()).then_some(t)
}
