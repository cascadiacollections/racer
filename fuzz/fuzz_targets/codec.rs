//! The bit reader and the number codes under any bytes and any order of
//! reads: every read is a value or `None`, never a panic or an endless
//! loop, and every code reads back what it wrote. Then base32 and the
//! frame around a code, as text.
#![no_main]

use libfuzzer_sys::fuzz_target;
use racer_sim::codec::{
    base32, crc16, frame, get_exp_golomb, get_gamma, get_rice, get_wide, put_exp_golomb, put_gamma,
    put_rice, put_wide, unbase32, unframe, unzigzag, zigzag, BitReader, BitWriter, FrameError,
    RAW_BITS,
};

fuzz_target!(|data: &[u8]| {
    let Some((&n, rest)) = data.split_first() else {
        return;
    };
    // The first `n` bytes choose the reads, the rest are what is read.
    let (ops, bytes) = rest.split_at((n as usize).min(rest.len()));

    // Reads, in any order, of bytes nobody wrote.
    let mut r = BitReader::new(bytes);
    for &op in ops {
        let k = (op >> 3) as u32 % 16;
        let before = r.left();
        match op % 6 {
            0 => drop(r.get((op >> 3) as u32 % 33)),
            1 => drop(get_rice(&mut r, k)),
            2 => drop(get_gamma(&mut r)),
            3 => drop(get_exp_golomb(&mut r, k)),
            4 => drop(get_wide(&mut r)),
            _ => drop(r.rest_is_padding()),
        }
        assert!(r.left() <= before, "a read moved backwards");
    }

    // Writes, then the same reads: each value comes back.
    let mut w = BitWriter::default();
    let mut wrote = Vec::new();
    for (i, &op) in ops.iter().enumerate() {
        let k = (op >> 3) as u32 % 16;
        let word = |at: usize| {
            let b = |j: usize| *bytes.get((at + j) % bytes.len().max(1)).unwrap_or(&0) as u64;
            (0..8).fold(0u64, |v, j| (v << 8) | b(j))
        };
        let v = word(i);
        let before = w.bits();
        match op % 5 {
            0 => {
                let n = (op >> 3) as u32 % 33;
                let v = if n == 32 {
                    v as u32
                } else {
                    v as u32 & ((1 << n) - 1)
                };
                w.put(v, n);
                wrote.push((0, n, v as u64));
            }
            1 => {
                let v = v as u32 & ((1 << RAW_BITS) - 1);
                put_rice(&mut w, v, k);
                assert_eq!(w.bits() - before, racer_sim::codec::rice_len(v, k) as usize);
                wrote.push((1, k, v as u64));
            }
            2 => {
                let v = (v as u32).min(u32::MAX - 1);
                put_gamma(&mut w, v);
                wrote.push((2, 0, v as u64));
            }
            3 => {
                let v = (v as u32).min(u32::MAX - 1);
                put_exp_golomb(&mut w, v, k);
                assert_eq!(
                    w.bits() - before,
                    racer_sim::codec::exp_golomb_len(v, k) as usize
                );
                wrote.push((3, k, v as u64));
            }
            _ => {
                put_wide(&mut w, v);
                wrote.push((4, 0, v));
            }
        }
        let z = zigzag(v as i32 as i64);
        assert_eq!(unzigzag(z), v as i32 as i64);
    }
    let bits = w.bits();
    let packed = w.finish();
    assert_eq!(packed.len(), bits.div_ceil(8));
    let mut r = BitReader::new(&packed);
    for (kind, k, v) in wrote {
        let got = match kind {
            0 => r.get(k).map(u64::from),
            1 => get_rice(&mut r, k).map(u64::from),
            2 => get_gamma(&mut r).map(u64::from),
            3 => get_exp_golomb(&mut r, k).map(u64::from),
            _ => get_wide(&mut r),
        };
        assert_eq!(got, Some(v), "kind {kind}, k {k}");
    }
    assert!(r.rest_is_padding(), "bits left over after the last value");

    // Base32: what it writes it reads, and what it reads has one spelling
    // apart from case, the look-alike letters and the separators.
    assert_eq!(unbase32(&base32(bytes)).as_deref(), Ok(bytes));
    if let Ok(text) = std::str::from_utf8(bytes) {
        if let Ok(decoded) = unbase32(text) {
            assert_eq!(unbase32(&base32(&decoded)), Ok(decoded));
        }
        for prefix in ["RL", "RD"] {
            if let Ok(body) = unframe(prefix, text) {
                assert_eq!(unframe(prefix, &frame(prefix, body.clone())), Ok(body));
            }
        }
    }
    // A framed body comes back (a frame holds at least its format byte),
    // and one flipped bit of it is caught.
    let framed = frame("RL", bytes.to_vec());
    if bytes.is_empty() {
        assert_eq!(unframe("RL", &framed), Err(FrameError::Short));
        return;
    }
    assert_eq!(unframe("RL", &framed).as_deref(), Ok(bytes));
    if let Some(&at) = ops.first() {
        let mut damaged = bytes.to_vec();
        damaged.extend(crc16(bytes).to_be_bytes());
        let i = at as usize % damaged.len();
        damaged[i] ^= 1 << (at % 8);
        assert_eq!(
            unframe("RL", &format!("RL{}", base32(&damaged))),
            Err(FrameError::Checksum)
        );
    }
});
