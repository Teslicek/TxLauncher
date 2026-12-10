//! SHA-1 (file checks against Mojang/Modrinth hashes) and MD5 (offline UUIDs).
//! SHA-1 uses the CPU's SHA instructions when present (most CPUs since 2017-2019) and a
//! plain implementation otherwise.

pub struct Sha1 {
    state: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
    #[cfg(target_arch = "x86_64")]
    hw: bool,
}

impl Default for Sha1 {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha1 {
    pub fn new() -> Self {
        Sha1 {
            state: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0],
            buf: [0; 64],
            buf_len: 0,
            total: 0,
            #[cfg(target_arch = "x86_64")]
            hw: std::arch::is_x86_feature_detected!("sha")
                && std::arch::is_x86_feature_detected!("sse4.1")
                && std::arch::is_x86_feature_detected!("ssse3"),
        }
    }

    fn blocks(&mut self, data: &[u8]) {
        debug_assert!(data.len().is_multiple_of(64));
        #[cfg(target_arch = "x86_64")]
        if self.hw {
            // SAFETY: the CPU features were checked in `new`.
            unsafe { compress_sha_ni(&mut self.state, data) };
            return;
        }
        for block in data.chunks_exact(64) {
            compress_soft(&mut self.state, block);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len < 64 {
                return;
            }
            let block = self.buf;
            self.blocks(&block);
            self.buf_len = 0;
        }
        let whole = data.len() & !63;
        self.blocks(&data[..whole]);
        let rest = &data[whole..];
        self.buf[..rest.len()].copy_from_slice(rest);
        self.buf_len = rest.len();
    }

    pub fn finish(mut self) -> [u8; 20] {
        let bits = self.total.wrapping_mul(8);
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let pad_len = if self.buf_len < 56 {
            56 - self.buf_len
        } else {
            120 - self.buf_len
        };
        self.update(&pad[..pad_len]);
        self.update(&bits.to_be_bytes());
        debug_assert_eq!(self.buf_len, 0);
        let mut out = [0u8; 20];
        for (o, s) in out.chunks_exact_mut(4).zip(self.state) {
            o.copy_from_slice(&s.to_be_bytes());
        }
        out
    }
}

// The last rounds store schedule words that are never read again.
#[allow(unused_assignments)]
fn compress_soft(state: &mut [u32; 5], block: &[u8]) {
    let mut w = [0u32; 16];
    for (i, c) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes(c.try_into().unwrap());
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    // Fully unrolled, with the message schedule kept in a 16-word ring and computed as the
    // rounds need it; the variables rotate by name instead of being moved.
    macro_rules! r {
        ($i:expr, $a:ident, $b:ident, $c:ident, $d:ident, $e:ident, $f:expr, $k:expr) => {
            let wi = if $i < 16 {
                w[$i & 15]
            } else {
                let x = (w[($i + 13) & 15] ^ w[($i + 8) & 15] ^ w[($i + 2) & 15] ^ w[$i & 15])
                    .rotate_left(1);
                w[$i & 15] = x;
                x
            };
            $e = $e
                .wrapping_add($a.rotate_left(5))
                .wrapping_add($f)
                .wrapping_add($k)
                .wrapping_add(wi);
            $b = $b.rotate_left(30);
        };
    }
    macro_rules! five {
        ($i:expr, $k:expr, |$x:ident, $y:ident, $z:ident| $f:expr) => {
            r!(
                $i,
                a,
                b,
                c,
                d,
                e,
                {
                    let ($x, $y, $z) = (b, c, d);
                    $f
                },
                $k
            );
            r!(
                $i + 1,
                e,
                a,
                b,
                c,
                d,
                {
                    let ($x, $y, $z) = (a, b, c);
                    $f
                },
                $k
            );
            r!(
                $i + 2,
                d,
                e,
                a,
                b,
                c,
                {
                    let ($x, $y, $z) = (e, a, b);
                    $f
                },
                $k
            );
            r!(
                $i + 3,
                c,
                d,
                e,
                a,
                b,
                {
                    let ($x, $y, $z) = (d, e, a);
                    $f
                },
                $k
            );
            r!(
                $i + 4,
                b,
                c,
                d,
                e,
                a,
                {
                    let ($x, $y, $z) = (c, d, e);
                    $f
                },
                $k
            );
        };
    }
    macro_rules! twenty {
        ($i:expr, $k:expr, |$x:ident, $y:ident, $z:ident| $f:expr) => {
            five!($i, $k, |$x, $y, $z| $f);
            five!($i + 5, $k, |$x, $y, $z| $f);
            five!($i + 10, $k, |$x, $y, $z| $f);
            five!($i + 15, $k, |$x, $y, $z| $f);
        };
    }
    twenty!(0, 0x5A827999u32, |x, y, z| z ^ (x & (y ^ z)));
    twenty!(20, 0x6ED9EBA1u32, |x, y, z| x ^ y ^ z);
    twenty!(40, 0x8F1BBCDCu32, |x, y, z| (x & y) | (z & (x | y)));
    twenty!(60, 0xCA62C1D6u32, |x, y, z| x ^ y ^ z);
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

/// SHA-1 with the SHA-NI instructions, following Intel's reference sequence. Each group of
/// four rounds uses one message word vector; the message schedule for later groups is built
/// alongside (msg1/xor/msg2), in the order and with the bounds of the reference code.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sha,sse2,ssse3,sse4.1")]
// The last groups compute schedule values nothing reads; the macro keeps groups uniform.
#[allow(unused_assignments)]
unsafe fn compress_sha_ni(state: &mut [u32; 5], data: &[u8]) {
    use std::arch::x86_64::*;
    let mask = _mm_set_epi64x(0x0001_0203_0405_0607, 0x0809_0a0b_0c0d_0e0f);
    // SAFETY: state has 5 u32s; the first four are read as one unaligned vector.
    let mut abcd = unsafe { _mm_loadu_si128(state.as_ptr().cast()) };
    abcd = _mm_shuffle_epi32(abcd, 0x1B);
    let mut e0 = _mm_set_epi32(state[4] as i32, 0, 0, 0);

    for block in data.chunks_exact(64) {
        let (abcd_save, e0_save) = (abcd, e0);
        let mut msg = [_mm_setzero_si128(); 4];
        for (i, m) in msg.iter_mut().enumerate() {
            // SAFETY: block is 64 bytes, so each 16-byte load is in bounds.
            *m = _mm_shuffle_epi8(
                unsafe { _mm_loadu_si128(block.as_ptr().add(i * 16).cast()) },
                mask,
            );
        }
        let [mut m0, mut m1, mut m2, mut m3] = msg;
        let (mut e_a, mut e_b) = (e0, _mm_setzero_si128());
        // One group of four rounds. Written out per group so every value stays in a register.
        macro_rules! group {
            ($q:literal, $f:literal, $cur:ident, $other:ident, $m:ident, $next:ident, $after:ident, $prev:ident) => {{
                $cur = if $q == 0 {
                    _mm_add_epi32($cur, $m)
                } else {
                    _mm_sha1nexte_epu32($cur, $m)
                };
                $other = abcd;
                if $q >= 3 && $q <= 18 {
                    $next = _mm_sha1msg2_epu32($next, $m);
                }
                abcd = _mm_sha1rnds4_epu32(abcd, $cur, $f);
                if $q >= 1 && $q <= 16 {
                    $prev = _mm_sha1msg1_epu32($prev, $m);
                }
                if $q >= 2 && $q <= 17 {
                    $after = _mm_xor_si128($after, $m);
                }
            }};
        }
        // Arguments: group, round function, E in use, other E, current message vector,
        // then the vectors at +1 (msg2), +2 (xor) and +3 (msg1) positions.
        group!(0, 0, e_a, e_b, m0, m1, m2, m3);
        group!(1, 0, e_b, e_a, m1, m2, m3, m0);
        group!(2, 0, e_a, e_b, m2, m3, m0, m1);
        group!(3, 0, e_b, e_a, m3, m0, m1, m2);
        group!(4, 0, e_a, e_b, m0, m1, m2, m3);
        group!(5, 1, e_b, e_a, m1, m2, m3, m0);
        group!(6, 1, e_a, e_b, m2, m3, m0, m1);
        group!(7, 1, e_b, e_a, m3, m0, m1, m2);
        group!(8, 1, e_a, e_b, m0, m1, m2, m3);
        group!(9, 1, e_b, e_a, m1, m2, m3, m0);
        group!(10, 2, e_a, e_b, m2, m3, m0, m1);
        group!(11, 2, e_b, e_a, m3, m0, m1, m2);
        group!(12, 2, e_a, e_b, m0, m1, m2, m3);
        group!(13, 2, e_b, e_a, m1, m2, m3, m0);
        group!(14, 2, e_a, e_b, m2, m3, m0, m1);
        group!(15, 3, e_b, e_a, m3, m0, m1, m2);
        group!(16, 3, e_a, e_b, m0, m1, m2, m3);
        group!(17, 3, e_b, e_a, m1, m2, m3, m0);
        group!(18, 3, e_a, e_b, m2, m3, m0, m1);
        group!(19, 3, e_b, e_a, m3, m0, m1, m2);
        let e = [e_a, e_b];
        // After group 19, e[0] holds the value the next block's E is derived from.
        e0 = _mm_sha1nexte_epu32(e[0], e0_save);
        abcd = _mm_add_epi32(abcd, abcd_save);
    }

    abcd = _mm_shuffle_epi32(abcd, 0x1B);
    // SAFETY: writes the first four u32s of state.
    unsafe { _mm_storeu_si128(state.as_mut_ptr().cast(), abcd) };
    state[4] = _mm_extract_epi32(e0, 3) as u32;
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(data);
    h.finish()
}

pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: [u32; 64] =
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32);
    let mut st: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(((data.len() as u64).wrapping_mul(8)).to_le_bytes());
    for block in msg.chunks_exact(64) {
        let m: [u32; 16] = std::array::from_fn(|i| {
            u32::from_le_bytes(block[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let [mut a, mut b, mut c, mut d] = st;
        for i in 0..64 {
            let (f, g) = match i {
                0..16 => ((b & c) | (!b & d), i),
                16..32 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..48 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        for (s, v) in st.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0u8; 16];
    for (o, s) in out.chunks_exact_mut(4).zip(st) {
        o.copy_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::hex;

    fn soft(data: &[u8]) -> [u8; 20] {
        let mut h = Sha1::new();
        #[cfg(target_arch = "x86_64")]
        {
            h.hw = false;
        }
        h.update(data);
        h.finish()
    }

    #[test]
    fn sha1_vectors() {
        let cases: [(&[u8], &str); 4] = [
            (b"", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            (b"abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            ),
            (
                b"The quick brown fox jumps over the lazy dog",
                "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12",
            ),
        ];
        for (input, want) in cases {
            assert_eq!(hex(&sha1(input)), want);
            assert_eq!(hex(&soft(input)), want);
        }
        // One million 'a's, fed in uneven pieces.
        let mut h = Sha1::new();
        for piece in [&[b'a'; 1][..], &[b'a'; 63], &[b'a'; 999_936]] {
            h.update(piece);
        }
        assert_eq!(hex(&h.finish()), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn hardware_and_software_agree() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 31 % 251) as u8).collect();
        for len in [0, 1, 55, 56, 63, 64, 65, 127, 128, 1000, 10_000] {
            assert_eq!(sha1(&data[..len]), soft(&data[..len]), "length {len}");
        }
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex(&md5(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            )),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }
}

#[cfg(test)]
mod bench {
    #[test]
    #[ignore]
    fn speed() {
        let data = vec![7u8; 256 << 20];
        let t = std::time::Instant::now();
        let h = super::sha1(&data);
        let hw = t.elapsed();
        let t = std::time::Instant::now();
        let mut s = super::Sha1::new();
        #[cfg(target_arch = "x86_64")]
        {
            s.hw = false;
        }
        s.update(&data);
        assert_eq!(s.finish(), h);
        let sw = t.elapsed();
        eprintln!("256 MiB: hardware {hw:?}, plain {sw:?}");
    }
}

/// Speed of the hot paths: SHA-1 (file checks), unzipping (mod jars), JSON (version files).
/// Compare build settings with: cargo test --release hot_paths -- --ignored --nocapture
#[cfg(test)]
mod speed {
    use std::io::Write;
    use std::time::Instant;

    fn time(name: &str, bytes: usize, f: impl Fn()) {
        f();
        let t = Instant::now();
        for _ in 0..3 {
            f();
        }
        let s = t.elapsed().as_secs_f64() / 3.0;
        println!("{name:8} {:7.0} MB/s", bytes as f64 / s / 1e6);
    }

    #[test]
    #[ignore]
    fn hot_paths() {
        let data: Vec<u8> = (0..256u32 << 20 >> 2)
            .flat_map(|i| (i.wrapping_mul(2654435761) >> 7).to_le_bytes())
            .collect();
        time("sha1", data.len(), || {
            std::hint::black_box(super::sha1(&data));
        });
        // CPUs without SHA instructions (most Intel desktop chips before 2021) take this path.
        time("sha1-sw", data.len(), || {
            let mut s = super::Sha1::new();
            #[cfg(target_arch = "x86_64")]
            {
                s.hw = false;
            }
            s.update(&data);
            std::hint::black_box(s.finish());
        });

        // A jar-like zip: many small, compressible class files.
        let dir = std::env::temp_dir().join(format!("tx-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bench.zip");
        let text: Vec<u8> = (0..4096)
            .flat_map(|i| format!("class{} extends Object {{}}\n", i % 97).into_bytes())
            .collect();
        let files = 2000;
        {
            let mut w = std::fs::File::create(&path).unwrap();
            let mut central = Vec::new();
            let mut off = 0u32;
            for i in 0..files {
                let name = format!("pkg/C{i}.class");
                let mut enc =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(&text).unwrap();
                let comp = enc.finish().unwrap();
                let crc = {
                    let mut c = flate2::Crc::new();
                    c.update(&text);
                    c.sum()
                };
                let mut h = vec![];
                h.extend(0x04034b50u32.to_le_bytes());
                h.extend([20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
                h.extend(crc.to_le_bytes());
                h.extend((comp.len() as u32).to_le_bytes());
                h.extend((text.len() as u32).to_le_bytes());
                h.extend((name.len() as u16).to_le_bytes());
                h.extend([0, 0]);
                h.extend(name.as_bytes());
                w.write_all(&h).unwrap();
                w.write_all(&comp).unwrap();
                let mut c = vec![];
                c.extend(0x02014b50u32.to_le_bytes());
                c.extend([20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
                c.extend(crc.to_le_bytes());
                c.extend((comp.len() as u32).to_le_bytes());
                c.extend((text.len() as u32).to_le_bytes());
                c.extend((name.len() as u16).to_le_bytes());
                c.extend([0u8; 12]);
                c.extend(off.to_le_bytes());
                c.extend(name.as_bytes());
                central.extend(c);
                off += (h.len() + comp.len()) as u32;
            }
            w.write_all(&central).unwrap();
            let mut e = vec![];
            e.extend(0x06054b50u32.to_le_bytes());
            e.extend([0u8; 4]);
            e.extend((files as u16).to_le_bytes());
            e.extend((files as u16).to_le_bytes());
            e.extend((central.len() as u32).to_le_bytes());
            e.extend(off.to_le_bytes());
            e.extend([0, 0]);
            w.write_all(&e).unwrap();
        }
        time("unzip", files * text.len(), || {
            let mut z = crate::zipread::Zip::open(&path).unwrap();
            for i in 0..z.entries.len() {
                z.extract(i, &mut std::io::sink(), u64::MAX).unwrap();
            }
        });
        std::fs::remove_dir_all(&dir).unwrap();

        let objects = (0..20000u32).map(|i| {
            let object = crate::json::object([("hash", format!("{i:040x}").into()), ("size", i.into())]);
            (format!("minecraft/sounds/x{i}.ogg"), object)
        });
        let json = crate::json::object([("objects", crate::json::object(objects))]).to_string();
        time("json", json.len(), || {
            let v: std::collections::HashMap<
                String,
                std::collections::HashMap<String, crate::json::Value>,
            > = crate::json::from_str(&json).unwrap();
            std::hint::black_box(v);
        });
    }
}
