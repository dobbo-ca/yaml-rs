//! Byte-class search: the first byte of a haystack that belongs to a fixed set of ASCII bytes.
//!
//! The only module with `unsafe`. The safe entry point is [`ByteSet::find`]; it picks NEON on
//! aarch64 when the CPU reports it and otherwise (or with the `scalar-only` feature, or when a
//! test forces it) the scalar loop, which is always compiled. Both give identical results.

// Only the NEON path reads these and only tests write them.
#[cfg(any(test, target_arch = "aarch64"))]
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// A set of ASCII bytes, with the nibble tables the vector path indexes (`table_lo[b & 15] &
/// table_hi[b >> 4] != 0` iff `b` is in the set; bytes >= 0x80 are never members).
pub(crate) struct ByteSet {
    table_lo: [u8; 16],
    table_hi: [u8; 16],
    member: [bool; 256],
}

impl ByteSet {
    pub(crate) const fn new(bytes: &[u8]) -> ByteSet {
        let mut s = ByteSet {
            table_lo: [0; 16],
            table_hi: [0; 16],
            member: [false; 256],
        };
        let mut h = 0;
        while h < 8 {
            s.table_hi[h] = 1 << h;
            h += 1;
        }
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            assert!(b < 0x80);
            s.table_lo[(b & 15) as usize] |= 1 << (b >> 4);
            s.member[b as usize] = true;
            i += 1;
        }
        s
    }

    /// Index of the first member of the set in `hay`, or `hay.len()` if there is none.
    #[inline]
    pub(crate) fn find(&self, hay: &[u8]) -> usize {
        #[cfg(target_arch = "aarch64")]
        if hay.len() >= 16 && use_vector() {
            return self.find_neon(hay);
        }
        self.find_scalar(hay)
    }

    /// The scalar path (always compiled; also the tail of the vector path).
    #[inline]
    pub(crate) fn find_scalar(&self, hay: &[u8]) -> usize {
        hay.iter()
            .position(|&b| self.member[b as usize])
            .unwrap_or(hay.len())
    }

    #[cfg(target_arch = "aarch64")]
    #[inline]
    fn find_neon(&self, hay: &[u8]) -> usize {
        use std::arch::aarch64::*;
        let mut i = 0;
        // SAFETY: `use_vector()` confirmed NEON is available (it is baseline on aarch64 anyway).
        // The tables are 16-byte arrays, so the two table loads read exactly their 16 bytes, and
        // every 16-byte load of `hay` starts at `i` with `i + 16 <= hay.len()`.
        unsafe {
            let lo = vld1q_u8(self.table_lo.as_ptr());
            let hi = vld1q_u8(self.table_hi.as_ptr());
            while i + 16 <= hay.len() {
                let v = vld1q_u8(hay.as_ptr().add(i));
                let class = vandq_u8(
                    vqtbl1q_u8(lo, vandq_u8(v, vdupq_n_u8(15))),
                    vqtbl1q_u8(hi, vshrq_n_u8::<4>(v)),
                );
                // 0xFF per member lane, narrowed to 4 bits per lane in a u64.
                let m = vtstq_u8(class, class);
                let bits = vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(
                    vreinterpretq_u16_u8(m),
                )));
                if bits != 0 {
                    return i + (bits.trailing_zeros() / 4) as usize;
                }
                i += 16;
            }
        }
        i + self.find_scalar(&hay[i..])
    }
}

#[cfg(any(test, target_arch = "aarch64"))]
static FORCE_SCALAR: AtomicBool = AtomicBool::new(false);

/// Test hook: route [`ByteSet::find`] through the scalar path.
#[cfg(test)]
pub(crate) fn force_scalar(on: bool) {
    FORCE_SCALAR.store(on, Relaxed);
}

#[cfg(target_arch = "aarch64")]
#[inline]
fn use_vector() -> bool {
    use std::sync::atomic::AtomicU8;
    static DETECTED: AtomicU8 = AtomicU8::new(0); // 0 unknown, 1 no, 2 yes
    if cfg!(feature = "scalar-only") || FORCE_SCALAR.load(Relaxed) {
        return false;
    }
    match DETECTED.load(Relaxed) {
        0 => {
            let yes = std::arch::is_aarch64_feature_detected!("neon");
            DETECTED.store(if yes { 2 } else { 1 }, Relaxed);
            yes
        }
        d => d == 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SETS: &[&[u8]] = &[
        b" \t\r\n:",
        b" \t\r\n:,?[]{}",
        b"\r\n",
        b" \t\r\n'\"\\",
        b"\x00\x7f",
        b"",
    ];

    fn rng(x: &mut u64) -> usize {
        *x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*x >> 33) as usize
    }

    /// Vector and scalar agree on random haystacks (all bytes, incl. >= 0x80) at every offset.
    #[test]
    fn vector_matches_scalar() {
        let mut x = 7;
        for set in SETS {
            let s = ByteSet::new(set);
            for _ in 0..400 {
                let len = rng(&mut x) % 90;
                let sparse = rng(&mut x).is_multiple_of(2);
                let hay: Vec<u8> = (0..len)
                    .map(|_| {
                        if sparse && !rng(&mut x).is_multiple_of(8) {
                            b'a'
                        } else {
                            rng(&mut x) as u8
                        }
                    })
                    .collect();
                for off in 0..=len.min(20) {
                    let h = &hay[off..];
                    force_scalar(false);
                    let v = s.find(h);
                    force_scalar(true);
                    let sc = s.find(h);
                    force_scalar(false);
                    assert_eq!(v, s.find_scalar(h));
                    assert_eq!(sc, s.find_scalar(h));
                }
            }
        }
    }

    /// The match lands in every lane position of a 16-byte block, and at the very end.
    #[test]
    fn every_position() {
        let s = ByteSet::new(b":");
        for len in 0..70 {
            for at in 0..len {
                let mut h = vec![b'x'; len];
                h[at] = b':';
                assert_eq!(s.find(&h), at);
            }
            assert_eq!(s.find(&vec![b'x'; len]), len);
        }
    }

    /// Whole-parser outputs (nodes with marks, values and errors) are the same on both paths.
    #[test]
    fn parser_same_on_both_paths() {
        let docs = [
            "a: plain scalar with: colon\nb: 'single quoted with spaces and a longer tail'\n# a long comment line that spans more than sixteen bytes\nc: \"double \\\" quoted with text\"\nd: |\n  block scalar line number one that is long\n  second\n",
            "[aaaaaaaaaaaaaaaaaaaaaaaa, {bbbbbbbbbbbbbbbbbbbbbbbbbbbb: cccccccccccccccccc}, d:e]\n",
            "key: \"unterminated and long enough to cross a block\n",
            "k: v\u{e9}rsion long text here and more text here\n",
        ];
        for d in docs {
            force_scalar(false);
            let a = format!("{:?}{:?}", crate::compose_all(d), crate::load_all(d));
            force_scalar(true);
            let b = format!("{:?}{:?}", crate::compose_all(d), crate::load_all(d));
            force_scalar(false);
            assert_eq!(a, b);
        }
    }
}
