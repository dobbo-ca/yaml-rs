//! Value view: PyYAML `SafeConstructor` semantics over a [`Node`] tree.

use crate::error::{Error, ErrorKind};
use crate::node::*;
use crate::resolve::timestamp_parts;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A constructed YAML value (what `yaml.safe_load` would hand back, with Python types mapped
/// to the nearest Rust ones).
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// An integer that does not fit `i64`, as its decimal text (sign included). Only plain
    /// decimal literals can produce this.
    BigInt(String),
    Float(f64),
    Str(String),
    /// `!!binary`
    Bytes(Vec<u8>),
    Timestamp(Timestamp),
    Seq(Vec<Value>),
    /// Insertion-ordered, like a Python `dict`: a repeated key keeps its first position and takes
    /// the last value; `1`, `1.0` and `true` are the same key.
    Map(Vec<(Value, Value)>),
    /// `!!set` (keys in order).
    Set(Vec<Value>),
}

/// `datetime.date` (no `time`) or `datetime.datetime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Timestamp {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub time: Option<Time>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub microsecond: u32,
    /// UTC offset in minutes; `None` is a naive datetime.
    pub offset_minutes: Option<i32>,
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_seq(&self) -> Option<&[Value]> {
        match self {
            Value::Seq(v) => Some(v),
            _ => None,
        }
    }
    pub fn as_map(&self) -> Option<&[(Value, Value)]> {
        match self {
            Value::Map(v) => Some(v),
            _ => None,
        }
    }
    /// Look up a string key in a map.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_map()?
            .iter()
            .find(|(k, _)| k.as_str() == Some(key))
            .map(|(_, v)| v)
    }
}

impl Node {
    /// Construct with PyYAML's `SafeLoader`: unknown tags are an error.
    pub fn to_value(&self) -> Result<Value, Error> {
        construct(self, &mut Cx::new(self, false, SPARE_TEXT))
    }

    /// Construct like graphify's permissive loader: any unknown `!`-prefixed tag is built as
    /// if the tag were absent (`!!python/...` and other `tag:` URIs still fail).
    pub fn to_value_permissive(&self) -> Result<Value, Error> {
        construct(self, &mut Cx::new(self, true, SPARE_TEXT))
    }

    /// The pairs of a mapping node with `<<` merge keys expanded, as PyYAML's
    /// `flatten_mapping` does (merged pairs first, `=` keys retagged as `str`). Duplicate keys
    /// are kept; the caller (or [`Node::to_value`]) applies "last wins".
    pub fn flatten_mapping(&self) -> Result<Pairs, Error> {
        // Merging an alias repeatedly is exponential in the chain length; bound the work like
        // construction does (the output is bounded by it too).
        self.flatten(&mut Merge::new(distinct_nodes(self).0))
    }

    fn flatten(&self, m: &mut Merge) -> Result<Pairs, Error> {
        let NodeKind::Mapping { pairs, .. } = &self.kind else {
            return Err(cerr(
                None,
                self,
                format!("expected a mapping node, but found {}", self.kind_name()),
            ));
        };
        m.left = m
            .left
            .checked_sub(pairs.len() + 1)
            .ok_or_else(|| cerr(None, self, "merge expansion too large"))?;
        let mut merge: Pairs = Vec::new();
        let mut rest = Vec::with_capacity(pairs.len());
        for (k, v) in pairs {
            if k.tag == TAG_MERGE {
                match &v.kind {
                    NodeKind::Mapping { .. } => merge.extend(v.flatten(m)?),
                    NodeKind::Sequence { items, .. } => {
                        let mut sub = Vec::new();
                        for item in items {
                            if !item.is_mapping() {
                                return Err(cerr(
                                    Some("while constructing a mapping"),
                                    self,
                                    format!(
                                        "expected a mapping for merging, but found {}",
                                        item.kind_name()
                                    ),
                                ));
                            }
                            sub.push(item.flatten(m)?);
                        }
                        sub.reverse();
                        merge.extend(sub.into_iter().flatten());
                    }
                    NodeKind::Scalar { .. } => {
                        return Err(cerr(
                            Some("while constructing a mapping"),
                            self,
                            format!(
                                "expected a mapping or list of mappings for merging, but found {}",
                                v.kind_name()
                            ),
                        ));
                    }
                }
            } else if k.tag == TAG_VALUE {
                let nk = m.retagged.entry(Rc::as_ptr(k)).or_insert_with(|| {
                    let mut nk = (**k).clone();
                    nk.tag = TAG_STR.into();
                    Rc::new(nk)
                });
                rest.push((nk.clone(), v.clone()));
            } else {
                rest.push((k.clone(), v.clone()));
            }
        }
        merge.extend(rest);
        Ok(merge)
    }

    fn kind_name(&self) -> &'static str {
        match self.kind {
            NodeKind::Scalar { .. } => "scalar",
            NodeKind::Sequence { .. } => "sequence",
            NodeKind::Mapping { .. } => "mapping",
        }
    }
}

fn cerr(ctx: Option<&str>, n: &Node, problem: impl Into<String>) -> Error {
    Error::new(
        ErrorKind::Constructor,
        ctx,
        Some(n.start),
        problem,
        Some(n.start),
    )
}

/// The text of a scalar, charged to the construction budgets.
fn scalar<'a>(n: &'a Node, cx: &mut Cx) -> Result<&'a str, Error> {
    let too_large = || cerr(None, n, "alias expansion too large");
    match &n.kind {
        NodeKind::Scalar { value, .. } => {
            cx.text_left = cx
                .text_left
                .checked_sub(value.len())
                .ok_or_else(too_large)?;
            Ok(value)
        }
        // PyYAML's `construct_scalar` reads a mapping through its `=` key.
        NodeKind::Mapping { pairs, .. } => {
            let at = pairs.iter().position(|(k, _)| k.tag == TAG_VALUE);
            cx.left = cx
                .left
                .checked_sub(at.map_or(pairs.len(), |at| at + 1))
                .ok_or_else(too_large)?;
            match at {
                Some(at) => scalar(&pairs[at].1, cx),
                None => Err(cerr(None, n, "expected a scalar node, but found mapping")),
            }
        }
        _ => Err(cerr(
            None,
            n,
            format!("expected a scalar node, but found {}", n.kind_name()),
        )),
    }
}

/// Construction state: aliased nodes are rebuilt per reference, so cap the total work at
/// `EXPANSION` times the number of distinct nodes (billion laughs).
struct Cx {
    permissive: bool,
    left: usize,
    /// Bytes of scalar text still allowed: `EXPANSION` times the document's own, plus spare ones.
    text_left: usize,
    merge: Merge,
    /// Whether any node has an alias.
    aliases: bool,
    /// Long numbers by the address of their text: converting one costs far more than copying it.
    /// The same text can be read as both types (`!!int {=: *a}`).
    long_ints: HashMap<*const u8, Value, PtrBuild>,
    long_floats: HashMap<*const u8, Value, PtrBuild>,
}

/// Flattening state, shared by all the mappings of one construction.
struct Merge {
    left: usize,
    /// The `str` copy of each `=` key, so that merging it again does not copy its text again.
    retagged: HashMap<*const Node, Rc<Node>, PtrBuild>,
}

const EXPANSION: usize = 32;
/// Spare scalar text for a whole stream, so that a file which uses one long text many times loads.
const SPARE_TEXT: usize = 64 << 20;
/// Numbers with longer text are converted once, however many aliases they have.
const LONG_NUMBER: usize = 32;

impl Merge {
    fn new(nodes: usize) -> Merge {
        Merge {
            left: nodes * EXPANSION + 1024,
            retagged: HashMap::default(),
        }
    }
}

impl Cx {
    fn new(root: &Node, permissive: bool, spare_text: usize) -> Cx {
        let (nodes, shared, text) = distinct_nodes(root);
        Cx {
            permissive,
            left: nodes * EXPANSION + 1024,
            text_left: text.saturating_mul(EXPANSION).saturating_add(spare_text),
            merge: Merge::new(nodes),
            aliases: shared > 0,
            long_ints: HashMap::default(),
            long_floats: HashMap::default(),
        }
    }
}

/// Construct every document of a stream; they share the spare text.
pub(crate) fn construct_all(docs: &[Rc<Node>], permissive: bool) -> Result<Vec<Value>, Error> {
    let mut spare = SPARE_TEXT;
    docs.iter()
        .map(|n| {
            let mut cx = Cx::new(n, permissive, spare);
            let v = construct(n, &mut cx)?;
            spare = spare.min(cx.text_left);
            Ok(v)
        })
        .collect()
}

/// Number of distinct nodes (by identity) reachable from `root`, how many of them have more than
/// one owner, and the bytes of their scalars.
fn distinct_nodes(root: &Node) -> (usize, usize, usize) {
    // `seen` only holds nodes with more than one owner; a sole-owned node is visited exactly once.
    #[derive(Default)]
    struct Count {
        seen: HashSet<*const Node, PtrBuild>,
        unique: usize,
        text: usize,
    }
    fn walk(n: &Node, c: &mut Count) {
        match &n.kind {
            NodeKind::Scalar { value, .. } => c.text += value.len(),
            NodeKind::Sequence { items, .. } => items.iter().for_each(|i| child(i, c)),
            NodeKind::Mapping { pairs, .. } => pairs.iter().for_each(|(k, v)| {
                child(k, c);
                child(v, c);
            }),
        }
    }
    fn child(n: &Rc<Node>, c: &mut Count) {
        if Rc::strong_count(n) == 1 {
            c.unique += 1;
        } else if !c.seen.insert(Rc::as_ptr(n)) {
            return;
        }
        walk(n, c);
    }
    let mut c = Count::default();
    walk(root, &mut c);
    (c.seen.len() + c.unique + 1, c.seen.len(), c.text) // + 1: root
}

fn construct(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    cx.left = cx
        .left
        .checked_sub(1)
        .ok_or_else(|| cerr(None, n, "alias expansion too large"))?;
    match &*n.tag {
        TAG_NULL => {
            scalar(n, cx)?;
            Ok(Value::Null)
        }
        TAG_BOOL => construct_bool(n, cx),
        TAG_INT => construct_number(n, cx, false),
        TAG_FLOAT => construct_number(n, cx, true),
        TAG_BINARY => construct_binary(n, cx),
        TAG_TIMESTAMP => construct_timestamp(n, cx),
        TAG_STR => Ok(Value::Str(scalar(n, cx)?.to_string())),
        TAG_SEQ => match &n.kind {
            NodeKind::Sequence { .. } => construct_seq(n, cx),
            _ => Err(cerr(
                None,
                n,
                format!("expected a sequence node, but found {}", n.kind_name()),
            )),
        },
        TAG_MAP => construct_map(n, cx),
        TAG_OMAP | TAG_PAIRS => construct_pairs(n, cx),
        TAG_SET => match construct_map(n, cx)? {
            Value::Map(m) => Ok(Value::Set(m.into_iter().map(|(k, _)| k).collect())),
            _ => unreachable!(),
        },
        t if cx.permissive && t.starts_with('!') => match &n.kind {
            NodeKind::Scalar { .. } => Ok(Value::Str(scalar(n, cx)?.to_string())),
            NodeKind::Sequence { .. } => construct_seq(n, cx),
            NodeKind::Mapping { .. } => construct_map(n, cx),
        },
        t => Err(cerr(
            None,
            n,
            format!("could not determine a constructor for the tag '{t}'"),
        )),
    }
}

fn construct_seq(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    let items = n.items().expect("sequence");
    items
        .iter()
        .map(|i| construct(i, cx))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Seq)
}

fn construct_bool(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    match scalar(n, cx)?.to_lowercase().as_str() {
        "yes" | "true" | "on" => Ok(Value::Bool(true)),
        "no" | "false" | "off" => Ok(Value::Bool(false)),
        v => Err(cerr(None, n, format!("invalid boolean '{v}'"))),
    }
}

/// Python's `int(s, base)` for a string without underscores: surrounding whitespace, a sign, the
/// base's own prefix (`0x` for 16, `0o` for 8, `0b` for 2; any case), then digits. Returns the
/// sign and the digits. Digits beyond ASCII (Python accepts any Unicode decimal) are refused.
/// Decimal text over `sys.int_max_str_digits` (4300) digits, leading zeros included, is refused.
fn py_int(s: &str, base: u32) -> Option<(bool, &str)> {
    let s = s.trim_matches(char::is_whitespace);
    let (neg, s) = match s.chars().next() {
        Some('-') => (true, &s[1..]),
        Some('+') => (false, &s[1..]),
        _ => (false, s),
    };
    let prefix = match base {
        2 => "0b",
        8 => "0o",
        16 => "0x",
        _ => "",
    };
    let s = match s.get(..2) {
        Some(h) if h.eq_ignore_ascii_case(prefix) => &s[2..],
        _ => s,
    };
    (!s.is_empty() && (base != 10 || s.len() <= 4300) && s.chars().all(|c| c.is_digit(base)))
        .then_some((neg, s))
}

const LIMB: u64 = 1_000_000_000;

/// `acc = acc * mul + add`, base-1e9 little-endian limbs, any size (`mul` up to 2^30).
fn mul_add(acc: &mut Vec<u32>, mul: u32, add: &[u32]) {
    let mut carry = 0u64;
    for i in 0..acc.len().max(add.len()) {
        if i == acc.len() {
            acc.push(0);
        }
        let x = acc[i] as u64 * mul as u64 + add.get(i).map_or(0, |&a| a as u64) + carry;
        acc[i] = (x % LIMB) as u32;
        carry = x / LIMB;
    }
    while carry > 0 {
        acc.push((carry % LIMB) as u32);
        carry /= LIMB;
    }
    while acc.last() == Some(&0) {
        acc.pop();
    }
}

/// The number with these `digits` (most significant first) in base `base`. Digit by digit takes
/// quadratic time, so numbers over `2 * PART` digits (where `mul_limbs` pays off) go in halves.
fn from_digits<D: AsRef<[u32]>>(digits: &[D], base: u32) -> Vec<u32> {
    const PART: usize = 1024;
    let long = digits.len() > 2 * PART;
    // Parts from the right, so that each one weighs `base^PART` times the one before it.
    let mut parts: Vec<Vec<u32>> = digits
        .rchunks(if long { PART } else { 2 * PART })
        .map(|part| {
            let mut acc = Vec::new();
            part.iter()
                .for_each(|d| mul_add(&mut acc, base, d.as_ref()));
            acc
        })
        .collect();
    let mut weight = vec![1];
    if long {
        (0..PART).for_each(|_| mul_add(&mut weight, base, &[]));
    }
    while parts.len() > 1 {
        for i in 0..parts.len() / 2 {
            let mut sum = mul_limbs(&parts[2 * i + 1], &weight);
            mul_add(&mut sum, 1, &parts[2 * i]);
            parts[i] = sum;
        }
        if parts.len() % 2 == 1 {
            let mid = parts.len() / 2;
            parts.swap(mid, 2 * mid);
        }
        parts.truncate(parts.len().div_ceil(2));
        if parts.len() > 1 {
            weight = mul_limbs(&weight, &weight);
        }
    }
    parts.pop().unwrap_or_default()
}

/// `a * b` by number-theoretic transform modulo the prime `2^64 - 2^32 + 1`.
fn mul_limbs(a: &[u32], b: &[u32]) -> Vec<u32> {
    // Base 1000: a column of the product stays far below the prime.
    let n = (3 * (a.len() + b.len())).next_power_of_two();
    let root = ntt_pow(7, (NTT_PRIME - 1) / n as u64);
    let transform = |limbs: &[u32]| {
        let mut v = Vec::with_capacity(n);
        for &l in limbs {
            v.extend([l % 1000, l / 1000 % 1000, l / 1_000_000].map(u64::from));
        }
        v.resize(n, 0);
        ntt(&mut v, root);
        v
    };
    let (mut x, y) = (transform(a), transform(b));
    let scale = ntt_pow(n as u64, NTT_PRIME - 2); // 1 / n
    for (x, y) in x.iter_mut().zip(y) {
        *x = ntt_mul(ntt_mul(*x, y), scale);
    }
    ntt(&mut x, ntt_pow(root, NTT_PRIME - 2));
    let mut carry = 0;
    let mut out: Vec<u32> = x
        .chunks(3)
        .map(|c| {
            let mut limb = 0;
            for (&c, unit) in c.iter().zip([1, 1000, 1_000_000]) {
                carry += c;
                limb += carry % 1000 * unit;
                carry /= 1000;
            }
            limb as u32
        })
        .collect();
    while out.last() == Some(&0) {
        out.pop();
    }
    out
}

const NTT_PRIME: u64 = 0xffff_ffff_0000_0001;

fn ntt_mul(a: u64, b: u64) -> u64 {
    // 2^64 = 2^32 - 1 and 2^96 = -1 modulo the prime.
    let x = a as u128 * b as u128;
    let (low, mid, high) = (x as u64, (x >> 64) as u64 & 0xffff_ffff, (x >> 96) as u64);
    let (mut r, borrow) = low.overflowing_sub(high);
    if borrow {
        r = r.wrapping_add(NTT_PRIME);
    }
    let (mut r, carry) = r.overflowing_add(mid * 0xffff_ffff);
    if carry || r >= NTT_PRIME {
        r = r.wrapping_sub(NTT_PRIME);
    }
    r
}

fn ntt_pow(mut b: u64, mut e: u64) -> u64 {
    let mut r = 1;
    while e > 0 {
        if e & 1 == 1 {
            r = ntt_mul(r, b);
        }
        b = ntt_mul(b, b);
        e >>= 1;
    }
    r
}

/// In-place transform; `root` is a primitive root of unity of order `v.len()`, a power of two.
fn ntt(v: &mut [u64], root: u64) {
    let bits = v.len().trailing_zeros();
    for i in 0..v.len() {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            v.swap(i, j);
        }
    }
    for level in 1..=bits {
        let step = ntt_pow(root, v.len() as u64 >> level);
        let mut powers = vec![1; 1 << (level - 1)];
        for i in 1..powers.len() {
            powers[i] = ntt_mul(powers[i - 1], step);
        }
        for block in v.chunks_mut(1 << level) {
            let (lo, hi) = block.split_at_mut(powers.len());
            for ((a, b), &w) in lo.iter_mut().zip(hi).zip(&powers) {
                let t = ntt_mul(*b, w);
                let neg = NTT_PRIME - t;
                *b = if *a >= t { *a - t } else { *a + neg };
                *a = if *a >= neg { *a - neg } else { *a + t };
            }
        }
    }
}

/// `a -= b` for `a >= b`.
fn sub_limbs(a: &mut Vec<u32>, b: &[u32]) {
    let mut borrow = 0i64;
    for (i, l) in a.iter_mut().enumerate() {
        let mut x = *l as i64 - b.get(i).map_or(0, |&v| v as i64) - borrow;
        borrow = i64::from(x < 0);
        if x < 0 {
            x += LIMB as i64;
        }
        *l = x as u32;
    }
    while a.last() == Some(&0) {
        a.pop();
    }
}

fn limbs_text(l: &[u32]) -> String {
    let mut text = l.last().map_or("0".into(), |t| t.to_string());
    for x in l.iter().rev().skip(1) {
        text.push_str(&format!("{x:09}"));
    }
    text
}

fn construct_number(n: &Node, cx: &mut Cx, float: bool) -> Result<Value, Error> {
    let text = scalar(n, cx)?;
    let (seen, convert): (_, fn(&Node, &str) -> _) = if float {
        (&mut cx.long_floats, float_value)
    } else {
        (&mut cx.long_ints, int_value)
    };
    if text.len() <= LONG_NUMBER || !cx.aliases {
        return convert(n, text);
    }
    if let Some(v) = seen.get(&text.as_ptr()) {
        return Ok(v.clone());
    }
    let v = convert(n, text)?;
    seen.insert(text.as_ptr(), v.clone());
    Ok(v)
}

fn int_value(n: &Node, text: &str) -> Result<Value, Error> {
    let bad = || {
        cerr(
            None,
            n,
            format!("invalid integer '{}'", n.as_scalar().unwrap_or("")),
        )
    };
    // PyYAML looks at the raw text; only the final `int()` call strips whitespace.
    let raw = text.replace('_', "");
    let (neg, v) = match raw.as_bytes().first() {
        Some(b'-') => (true, &raw[1..]),
        Some(b'+') => (false, &raw[1..]),
        Some(_) => (false, &raw[..]),
        None => return Err(bad()),
    };
    // Any integer text: `Int` when it fits `i64` (including `i64::MIN`), else `BigInt`.
    let dec = |neg: bool, digits: &str| {
        let text = format!("{}{digits}", if neg { "-" } else { "" });
        text.parse::<i64>().map_or_else(
            |_| {
                let d = digits.trim_start_matches('0');
                Value::BigInt(format!("{}{d}", if neg { "-" } else { "" }))
            },
            Value::Int,
        )
    };
    let radix = |digits: &str, r: u32| -> Result<Value, Error> {
        let (dneg, digits) = py_int(digits, r).ok_or_else(bad)?;
        Ok(dec(neg ^ dneg, &radix_to_decimal(digits, r)))
    };
    if v == "0" {
        Ok(Value::Int(0))
    } else if let Some(d) = v.strip_prefix("0b") {
        radix(d, 2)
    } else if let Some(d) = v.strip_prefix("0x") {
        radix(d, 16)
    } else if v.starts_with('0') {
        radix(v, 8)
    } else if v.contains(':') {
        // Short ones, such as times of day, without limb arithmetic.
        let small = v.split(':').try_fold(0i64, |sum, part| {
            let (pneg, digits) = py_int(part, 10)?;
            let d: i64 = digits.parse().ok()?;
            sum.checked_mul(60)?.checked_add(if pneg { -d } else { d })
        });
        if let Some(i) = small.and_then(|i| i.checked_mul(if neg { -1 } else { 1 })) {
            return Ok(Value::Int(i));
        }
        // Python sums `int(part) * 60^k` over signed parts; keep the positive and negative
        // contributions apart so that every step is unsigned limb arithmetic.
        let (mut pos, mut neg_sum): (Vec<Vec<u32>>, Vec<Vec<u32>>) = (Vec::new(), Vec::new());
        for part in v.split(':') {
            let (pneg, digits) = py_int(part, 10).ok_or_else(bad)?;
            let l: Vec<u32> = digits
                .as_bytes()
                .rchunks(9)
                .map(|c| std::str::from_utf8(c).unwrap().parse().unwrap())
                .collect();
            let (hit, other) = if pneg {
                (&mut neg_sum, &mut pos)
            } else {
                (&mut pos, &mut neg_sum)
            };
            hit.push(l);
            other.push(Vec::new());
        }
        let (mut pos, mut neg_sum) = (from_digits(&pos, 60), from_digits(&neg_sum, 60));
        let below = pos
            .len()
            .cmp(&neg_sum.len())
            .then_with(|| pos.iter().rev().cmp(neg_sum.iter().rev()))
            .is_lt();
        if below {
            sub_limbs(&mut neg_sum, &pos);
            Ok(dec(neg ^ true, &limbs_text(&neg_sum)))
        } else {
            sub_limbs(&mut pos, &neg_sum);
            Ok(dec(neg, &limbs_text(&pos)))
        }
    } else {
        let (pneg, digits) = py_int(v, 10).ok_or_else(bad)?;
        Ok(dec(neg ^ pneg, digits))
    }
}

/// Decimal text of the unsigned integer `digits` in base `r` (2, 8 or 16).
fn radix_to_decimal(digits: &str, r: u32) -> String {
    if let Ok(i) = u128::from_str_radix(digits, r) {
        return i.to_string();
    }
    // Read up to 30 bits of digits as one digit of a larger base.
    let width = match r {
        2 => 30,
        8 => 10,
        _ => 7,
    };
    let digits: Vec<[u32; 1]> = digits
        .as_bytes()
        .rchunks(width)
        .rev()
        .map(|c| [u32::from_str_radix(std::str::from_utf8(c).unwrap(), r).unwrap()])
        .collect();
    limbs_text(&from_digits(&digits, r.pow(width as u32)))
}

fn float_value(n: &Node, text: &str) -> Result<Value, Error> {
    let bad = || {
        cerr(
            None,
            n,
            format!("invalid float '{}'", n.as_scalar().unwrap_or("")),
        )
    };
    // PyYAML looks at the raw text; only the final `float()` call strips whitespace.
    let raw = text.replace('_', "").to_lowercase();
    let (neg, v) = match raw.as_bytes().first() {
        Some(b'-') => (true, &raw[1..]),
        Some(b'+') => (false, &raw[1..]),
        Some(_) => (false, &raw[..]),
        None => return Err(bad()),
    };
    let py_float = |s: &str| {
        s.trim_matches(char::is_whitespace)
            .parse::<f64>()
            .map_err(|_| bad())
    };
    let sign = |x: f64| Value::Float(if neg { -x } else { x });
    if v == ".inf" {
        Ok(sign(f64::INFINITY))
    } else if v == ".nan" {
        Ok(Value::Float(f64::NAN))
    } else if v.contains(':') {
        // Python multiplies each part by the exact int 60^k, converted to f64 once.
        let mut total = 0.0;
        let mut base = vec![1u32];
        for (k, part) in v.split(':').rev().enumerate() {
            // Both conversions round to the nearest float; the first one is fast.
            let b = match 60u128.checked_pow(k as u32) {
                Some(b) => b as f64,
                None => limbs_text(&base).parse().unwrap(),
            };
            if b.is_infinite() {
                return Err(cerr(None, n, "int too large to convert to float"));
            }
            total += py_float(part)? * b;
            mul_add(&mut base, 60, &[]);
        }
        Ok(sign(total))
    } else {
        py_float(v).map(sign)
    }
}

/// `binascii.a2b_base64` (non-strict), as `base64.decodebytes` uses it.
fn construct_binary(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    let text = scalar(n, cx)?;
    if !text.is_ascii() {
        return Err(cerr(None, n, "failed to convert base64 data into ascii"));
    }
    let mut out = Vec::new();
    let (mut quad, mut pads, mut left) = (0, 0, 0u8);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                if quad >= 2 {
                    pads += 1;
                    if quad + pads >= 4 {
                        return Ok(Value::Bytes(out));
                    }
                }
                continue;
            }
            _ => continue, // whitespace and other non-alphabet bytes are skipped
        };
        pads = 0;
        match quad {
            0 => left = v,
            1 => {
                out.push(left << 2 | v >> 4);
                left = v & 0x0f;
            }
            2 => {
                out.push(left << 4 | v >> 2);
                left = v & 0x03;
            }
            _ => out.push(left << 6 | v),
        }
        quad = (quad + 1) % 4;
    }
    if quad != 0 {
        return Err(cerr(
            None,
            n,
            "failed to decode base64 data: incorrect padding",
        ));
    }
    Ok(Value::Bytes(out))
}

fn construct_timestamp(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    let bad = |what: &str| cerr(None, n, format!("invalid timestamp: {what}"));
    // Python's `$` also matches before one trailing newline (`! |` scalars end in one).
    let text = scalar(n, cx)?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    let t = timestamp_parts(text).ok_or_else(|| bad("bad format"))?;
    let leap = |y: u32| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
    let dim = match t.month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap(t.year) => 29,
        2 => 28,
        _ => return Err(bad("month must be in 1..12")),
    };
    if t.year == 0 {
        return Err(bad("year 0 is out of range"));
    }
    if t.day == 0 || t.day > dim {
        return Err(bad("day is out of range for month"));
    }
    let time = if t.has_time {
        if t.hour > 23 || t.minute > 59 || t.second > 59 {
            return Err(bad("time out of range"));
        }
        if t.offset.is_some_and(|o| o.abs() >= 24 * 60) {
            return Err(bad("offset must be strictly between -24h and 24h"));
        }
        Some(Time {
            hour: t.hour as u8,
            minute: t.minute as u8,
            second: t.second as u8,
            microsecond: t.micro,
            offset_minutes: t.offset,
        })
    } else {
        None
    };
    Ok(Value::Timestamp(Timestamp {
        year: t.year as i32,
        month: t.month as u8,
        day: t.day as u8,
        time,
    }))
}

fn construct_pairs(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    let what = if n.tag == TAG_OMAP {
        "ordered map"
    } else {
        "pairs"
    };
    let ctx = format!(
        "while constructing {}",
        if what == "pairs" {
            "pairs"
        } else {
            "an ordered map"
        }
    );
    let Some(items) = n.items() else {
        return Err(cerr(
            Some(&ctx),
            n,
            format!("expected a sequence, but found {}", n.kind_name()),
        ));
    };
    let mut out = Vec::new();
    for sub in items {
        let Some(pairs) = sub.pairs() else {
            return Err(cerr(
                Some(&ctx),
                sub,
                format!(
                    "expected a mapping of length 1, but found {}",
                    sub.kind_name()
                ),
            ));
        };
        if pairs.len() != 1 {
            return Err(cerr(
                Some(&ctx),
                sub,
                format!(
                    "expected a single mapping item, but found {} items",
                    pairs.len()
                ),
            ));
        }
        out.push(Value::Seq(vec![
            construct(&pairs[0].0, cx)?,
            construct(&pairs[0].1, cx)?,
        ]));
    }
    Ok(Value::Seq(out))
}

/// Hashable identity of a dict key, following Python equality (`1 == 1.0 == True`).
#[derive(Hash, PartialEq, Eq)]
enum Key {
    Null,
    Int(i64),
    Big(String),
    Float(u64),
    /// PyYAML hands out one shared NaN object for `.nan`, so every NaN key is the same key.
    Nan,
    Str(String),
    Bytes(Vec<u8>),
    Ts(Timestamp),
    /// An aware datetime as microseconds since the epoch: Python compares it by UTC instant.
    Utc(i128),
}

/// `None` for an unhashable key (a collection).
fn key_of(v: &Value) -> Option<Key> {
    Some(match v {
        Value::Null => Key::Null,
        Value::Bool(b) => Key::Int(*b as i64),
        Value::Int(i) => Key::Int(*i),
        Value::BigInt(s) => Key::Big(s.clone()),
        Value::Float(f) if f.is_nan() => Key::Nan,
        // Python compares a float and an int by their exact values, whatever their size.
        Value::Float(f) if f.fract() == 0.0 => {
            let i64s = i64::MIN as f64..-(i64::MIN as f64);
            if i64s.contains(f) {
                Key::Int(*f as i64)
            } else {
                Key::Big(format!("{f:.0}"))
            }
        }
        Value::Float(f) => Key::Float(f.to_bits()),
        Value::Str(s) => Key::Str(s.clone()),
        Value::Bytes(b) => Key::Bytes(b.clone()),
        Value::Timestamp(Timestamp {
            year,
            month,
            day,
            time:
                Some(Time {
                    hour,
                    minute,
                    second,
                    microsecond,
                    offset_minutes: Some(off),
                }),
        }) => {
            let (y, m) = (*year as i64 - (*month <= 2) as i64, *month as i64);
            let era = y.div_euclid(400);
            let yoe = y - era * 400;
            let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + *day as i64 - 1;
            let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy;
            let secs = days as i128 * 86400
                + *hour as i128 * 3600
                + *minute as i128 * 60
                + *second as i128
                - *off as i128 * 60;
            Key::Utc(secs * 1_000_000 + *microsecond as i128)
        }
        Value::Timestamp(t) => Key::Ts(*t),
        Value::Seq(_) | Value::Map(_) | Value::Set(_) => return None,
    })
}

fn construct_map(n: &Node, cx: &mut Cx) -> Result<Value, Error> {
    if !n.is_mapping() {
        return Err(cerr(
            None,
            n,
            format!("expected a mapping node, but found {}", n.kind_name()),
        ));
    }
    let mut out: Vec<(Value, Value)> = Vec::new();
    let mut seen: HashMap<Key, usize> = HashMap::new();
    // Without `<<` or `=` keys flattening is the identity, so skip its copy. It needs no budget
    // either: constructing the pairs takes more from `cx.left` than flattening them would take.
    let flat;
    let pairs = match n.pairs() {
        Some(p)
            if !p
                .iter()
                .any(|(k, _)| k.tag == TAG_MERGE || k.tag == TAG_VALUE) =>
        {
            p
        }
        _ => {
            flat = n.flatten(&mut cx.merge)?;
            &flat
        }
    };
    // Small maps (nearly all of them) are deduplicated by scanning `out`: no hashing, and string
    // keys are compared in place instead of cloned.
    let small = pairs.len() <= 8;
    for (k, v) in pairs {
        let key = construct(k, cx)?;
        if matches!(key, Value::Seq(_) | Value::Map(_) | Value::Set(_)) {
            return Err(cerr(
                Some("while constructing a mapping"),
                n,
                "found unhashable key",
            ));
        }
        let value = construct(v, cx)?;
        let pos = if small {
            out.iter().position(|(o, _)| match (o, &key) {
                (Value::Str(a), Value::Str(b)) => a == b,
                (Value::Str(_), _) | (_, Value::Str(_)) => false,
                _ => key_of(o) == key_of(&key),
            })
        } else {
            let id = key_of(&key).expect("hashable");
            let pos = *seen.entry(id).or_insert(out.len());
            (pos < out.len()).then_some(pos)
        };
        match pos {
            Some(pos) => out[pos].1 = value,
            None => out.push((key, value)),
        }
    }
    Ok(Value::Map(out))
}
