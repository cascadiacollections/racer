//! Deterministic codec vectors. rustc and Rattle both compile this file
//! and must print the same lines, including the FNV-1a digest of those
//! lines. Keep it inside the Rust dialect: no `format!` of custom types,
//! no crates, integer-only.

use crate::codec::{
    base32, crc16, frame, get_exp_golomb, get_gamma, get_rice, get_wide, put_exp_golomb, put_gamma,
    put_rice, put_wide, unbase32, unframe, unzigzag, zigzag, BitReader, BitWriter, FrameError,
    RAW_BITS,
};

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x00000100000001b3;

struct Digest(u64);

impl Digest {
    fn new() -> Self {
        Digest(FNV_OFFSET)
    }

    fn write_u8(&mut self, v: u8) {
        self.0 ^= v as u64;
        self.0 = self.0.wrapping_mul(FNV_PRIME);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u8(b);
        }
    }

    fn write_u64(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.write_u8(b);
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

fn hex64(v: u64) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::from("0x");
    for i in (0..16).rev() {
        let nibble = ((v >> (i * 4)) & 0xf) as usize;
        out.push(HEX[nibble] as char);
    }
    out
}

fn hex16(v: u16) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::from("0x");
    for i in (0..4).rev() {
        let nibble = ((v >> (i * 4)) & 0xf) as usize;
        out.push(HEX[nibble] as char);
    }
    out
}

fn emit(digest: &mut Digest, line: &str) {
    digest.write_bytes(line.as_bytes());
    digest.write_u8(b'\n');
    println!("{line}");
}

fn emit_u64(digest: &mut Digest, key: &str, v: u64) {
    let mut line = String::from(key);
    line.push(' ');
    line.push_str(&hex64(v));
    emit(digest, &line);
}

fn emit_u16(digest: &mut Digest, key: &str, v: u16) {
    let mut line = String::from(key);
    line.push(' ');
    line.push_str(&hex16(v));
    emit(digest, &line);
}

fn emit_bool(digest: &mut Digest, key: &str, v: bool) {
    let mut line = String::from(key);
    line.push(' ');
    line.push_str(if v { "true" } else { "false" });
    emit(digest, &line);
}

/// Run every vector. Returns 0 on success, 1 if a round-trip failed.
pub fn run() -> u8 {
    let mut digest = Digest::new();
    let mut failed = false;

    let crc = crc16(b"123456789");
    emit_u16(&mut digest, "crc16-check", crc);
    if crc != 0x29B1 {
        failed = true;
    }

    for (v, z) in [
        (0i64, 0u32),
        (-1, 1),
        (1, 2),
        (-2, 3),
        (131_070, 262_140),
        (-131_070, 262_139),
    ] {
        let got_z = zigzag(v);
        let back = unzigzag(got_z);
        emit_u64(&mut digest, "zigzag-z", got_z as u64);
        emit_u64(&mut digest, "zigzag-back", back as u64);
        if got_z != z || back != v {
            failed = true;
        }
    }

    for k in [0u32, 3, 15] {
        for z in [
            0u32,
            1,
            23,
            (24 << k).min((1 << RAW_BITS) - 1),
            (1 << RAW_BITS) - 1,
        ] {
            let mut b = BitWriter::default();
            put_rice(&mut b, z, k);
            let bits = b.bits() as u64;
            let bytes = b.finish();
            let got = get_rice(&mut BitReader::new(&bytes), k);
            emit_u64(&mut digest, "rice-bits", bits);
            emit_u64(&mut digest, "rice-got", got.unwrap_or(u32::MAX) as u64);
            if got != Some(z) {
                failed = true;
            }
        }
    }

    {
        let mut b = BitWriter::default();
        let small = [0u32, 1, 2, 3, 6, 7, 1000, u32::MAX - 1];
        let wide = [0u64, 1, 2, 20_734, 1 << 32, (1 << 33) + 5, u64::MAX];
        for &v in &small {
            put_gamma(&mut b, v);
        }
        for &v in &wide {
            put_wide(&mut b, v);
        }
        let bytes = b.finish();
        let mut r = BitReader::new(&bytes);
        for &v in &small {
            let got = get_gamma(&mut r);
            emit_u64(&mut digest, "gamma-got", got.unwrap_or(u32::MAX) as u64);
            if got != Some(v) {
                failed = true;
            }
        }
        for &v in &wide {
            let got = get_wide(&mut r);
            emit_u64(&mut digest, "wide-got", got.unwrap_or(u64::MAX));
            if got != Some(v) {
                failed = true;
            }
        }
        emit_bool(&mut digest, "gamma-wide-padding", r.rest_is_padding());
        if !r.rest_is_padding() {
            failed = true;
        }
    }

    for k in [0u32, 1, 4, 15] {
        for v in [0u32, 1, 2, 7, 8, 120, 3600, 262_143, u32::MAX >> 1] {
            let mut b = BitWriter::default();
            put_exp_golomb(&mut b, v, k);
            let bits = b.bits() as u64;
            let bytes = b.finish();
            let got = if k < 32 {
                get_exp_golomb(&mut BitReader::new(&bytes), k)
            } else {
                None
            };
            emit_u64(&mut digest, "golomb-bits", bits);
            emit_u64(&mut digest, "golomb-got", got.unwrap_or(u32::MAX) as u64);
            if got != Some(v) {
                failed = true;
            }
        }
    }

    for len in 0..12 {
        let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
        let text = base32(&bytes);
        emit(&mut digest, &{
            let mut line = String::from("base32 ");
            line.push_str(&text);
            line
        });
        match unbase32(&text) {
            Ok(back) if back == bytes => emit_bool(&mut digest, "base32-back", true),
            _ => {
                emit_bool(&mut digest, "base32-back", false);
                failed = true;
            }
        }
        match unbase32(&text.to_ascii_lowercase()) {
            Ok(back) if back == bytes => emit_bool(&mut digest, "base32-lower", true),
            _ => {
                emit_bool(&mut digest, "base32-lower", false);
                failed = true;
            }
        }
    }
    emit_bool(
        &mut digest,
        "base32-O0",
        unbase32("O0") == unbase32("00"),
    );
    emit_bool(
        &mut digest,
        "base32-il",
        unbase32("il00") == unbase32("1100"),
    );
    emit_bool(
        &mut digest,
        "base32-sep",
        unbase32("00-0 0") == unbase32("0000"),
    );
    emit_bool(
        &mut digest,
        "base32-U",
        unbase32("U").is_err(),
    );
    emit_bool(
        &mut digest,
        "base32-pad",
        unbase32("01").is_err(),
    );

    let framed = frame("SR", vec![1, 2, 3]);
    emit(&mut digest, &{
        let mut line = String::from("frame ");
        line.push_str(&framed);
        line
    });
    match unframe("SR", &framed) {
        Ok(body) if body == vec![1, 2, 3] => emit_bool(&mut digest, "unframe-back", true),
        _ => {
            emit_bool(&mut digest, "unframe-back", false);
            failed = true;
        }
    }
    emit_bool(
        &mut digest,
        "unframe-prefix",
        unframe("SL", &framed) == Err(FrameError::Prefix),
    );
    emit_bool(
        &mut digest,
        "unframe-short",
        unframe("SR", "SR") == Err(FrameError::Short),
    );

    // Hostile reads: every prefix of a short buffer, every width 0..=32.
    // A panic here fails the process; a proved Rattle build has already
    // shown these calls never panic.
    let hostile: &[u8] = &[0x00, 0xff, 0xa5, 0x5a, 0x7e];
    for n in 0..=32u32 {
        let mut r = BitReader::new(hostile);
        let mut steps = 0u64;
        while r.left() > 0 && steps < 64 {
            let before = r.left();
            if n <= 32 {
                let _ = r.get(n);
            }
            if r.left() > before {
                failed = true;
            }
            steps += 1;
        }
        emit_u64(&mut digest, "hostile-left", r.left() as u64);
        let _ = get_rice(&mut BitReader::new(hostile), n % 16);
        let _ = get_gamma(&mut BitReader::new(hostile));
        let _ = get_exp_golomb(&mut BitReader::new(hostile), n % 16);
        let _ = get_wide(&mut BitReader::new(hostile));
        let _ = BitReader::new(hostile).rest_is_padding();
    }
    emit_bool(
        &mut digest,
        "hostile-empty-gamma",
        get_gamma(&mut BitReader::new(&[0; 8])).is_none(),
    );

    // Layout share-code prefixes, still only the codec frame: a body of
    // a few bytes round-trips, and one flipped payload bit is a checksum
    // error. The layout body itself is rustc-only (`layout/code.rs`).
    for prefix in ["RL", "RD"] {
        let body = vec![1u8, 2, 3, 4, 5];
        let code = frame(prefix, body.clone());
        emit(&mut digest, &{
            let mut line = String::from("layout-frame ");
            line.push_str(&code);
            line
        });
        match unframe(prefix, &code) {
            Ok(back) if back == body => emit_bool(&mut digest, "layout-unframe", true),
            _ => {
                emit_bool(&mut digest, "layout-unframe", false);
                failed = true;
            }
        }
        let mut damaged = body.clone();
        damaged.extend(crc16(&body).to_be_bytes());
        damaged[0] ^= 1;
        let bad = {
            let mut s = String::from(prefix);
            s.push_str(&base32(&damaged));
            s
        };
        emit_bool(
            &mut digest,
            "layout-flipped",
            unframe(prefix, &bad) == Err(FrameError::Checksum),
        );
        if unframe(prefix, &bad) != Err(FrameError::Checksum) {
            failed = true;
        }
    }

    let finished = digest.finish();
    println!("digest {}", hex64(finished));
    if failed {
        1
    } else {
        0
    }
}
