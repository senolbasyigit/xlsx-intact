//! Raw deflate (RFC 1951) on top of `miniz_oxide`; the only module that uses it.

use crate::error::{Error, Result};
use miniz_oxide::inflate::{TINFLStatus, decompress_to_vec_with_limit};

/// Compression effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Level {
    /// miniz level 1.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "parts are written at Default; tests cover both")
    )]
    Fast,
    /// miniz level 6.
    Default,
}

/// Inflates a raw deflate stream (no zlib header) into at most `max_len` bytes.
///
/// `expected_len` is the size the container declared: if it exceeds `max_len` the
/// call fails before inflating, and if the real output differs the stream is
/// reported as corrupt. Exceeding `max_len` yields `LimitExceeded`.
pub(crate) fn inflate(
    input: &[u8],
    expected_len: Option<usize>,
    max_len: usize,
) -> Result<Vec<u8>> {
    if expected_len.is_some_and(|n| n > max_len) {
        return Err(Error::limit("max_part_size"));
    }
    // With a declared size, never allow more output than that: a stream that
    // inflates past it is a lie and is cut off early.
    let cap = expected_len.map_or(max_len, |n| n.saturating_add(1).min(max_len));
    let out = match decompress_to_vec_with_limit(input, cap) {
        Ok(out) => out,
        Err(e) if e.status == TINFLStatus::HasMoreOutput => {
            return Err(if expected_len.is_some() {
                Error::corrupt("deflate stream is longer than its declared size")
            } else {
                Error::limit("max_part_size")
            });
        }
        Err(e) => {
            return Err(Error::corrupt(format!(
                "invalid deflate stream ({:?})",
                e.status
            )));
        }
    };
    if let Some(n) = expected_len
        && out.len() != n
    {
        return Err(Error::corrupt(format!(
            "deflate stream inflated to {} bytes but {n} were declared",
            out.len()
        )));
    }
    Ok(out)
}

/// Compresses `input` as a raw deflate stream (no zlib header).
pub(crate) fn deflate(input: &[u8], level: Level) -> Vec<u8> {
    let level = match level {
        Level::Fast => 1,
        Level::Default => 6,
    };
    miniz_oxide::deflate::compress_to_vec(input, level)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    /// Tiny xorshift64 so tests need no `rand` dependency.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| (self.next() >> 24) as u8).collect()
        }
    }

    #[test]
    fn inflate_python_raw_deflate() {
        // Generated with Python 3.13 (raw deflate: wbits=-15, no zlib header):
        //   t = PYTHON_TEXT below
        //   c = zlib.compressobj(9, zlib.DEFLATED, -15); d = c.compress(t) + c.flush()
        const COMPRESSED: &[u8] = &[
            0xab, 0xc8, 0x29, 0xae, 0xd0, 0xcd, 0xcc, 0x2b, 0x49, 0x4c, 0x2e, 0x51, 0xc8, 0x4e,
            0x4d, 0x2d, 0x28, 0x56, 0x28, 0xcf, 0x48, 0x2c, 0x51, 0xa8, 0xcc, 0x2f, 0x55, 0x48,
            0xc9, 0x4c, 0x51, 0xc8, 0xcb, 0x2f, 0x51, 0x28, 0xc9, 0x2f, 0x4d, 0xce, 0xd0, 0x53,
            0xa8, 0x20, 0x56, 0x25, 0x00,
        ];
        const PYTHON_TEXT: &[u8] = b"xlsx-intact keeps what you did not touch. \
xlsx-intact keeps what you did not touch.";
        let out = inflate(COMPRESSED, Some(PYTHON_TEXT.len()), 1 << 20).unwrap();
        assert_eq!(out, PYTHON_TEXT);
        assert_eq!(inflate(COMPRESSED, None, 1 << 20).unwrap(), PYTHON_TEXT);
    }

    #[test]
    fn deflate_roundtrip() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let inputs: Vec<Vec<u8>> = vec![
            Vec::new(),
            vec![0x42],
            b"abcdefgh"
                .iter()
                .copied()
                .cycle()
                .take(100 * 1024)
                .collect(),
            rng.bytes(100 * 1024),
        ];
        for level in [Level::Fast, Level::Default] {
            for x in &inputs {
                let packed = deflate(x, level);
                let back = inflate(&packed, Some(x.len()), 1 << 20).unwrap();
                assert_eq!(&back, x, "len {}", x.len());
            }
        }
        // repetitive data actually shrinks
        assert!(deflate(&inputs[2], Level::Default).len() < 1024);
    }

    #[test]
    fn deflate_is_raw_not_zlib() {
        // Raw deflate has no 2-byte zlib header (0x78 ..) or Adler-32 trailer: the
        // empty input is just a final fixed-Huffman block holding only end-of-block.
        assert_eq!(deflate(b"", Level::Default), [0x03, 0x00]);
    }

    #[test]
    fn inflate_respects_output_limit() {
        let bomb = deflate(&vec![0u8; 10 * 1024 * 1024], Level::Default);
        assert!(
            bomb.len() <= 16 * 1024,
            "bomb input is {} bytes",
            bomb.len()
        );
        let err = inflate(&bomb, None, 1024 * 1024).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::LimitExceeded(_)), "{err}");
        // declared size above the limit is rejected before inflating
        let err = inflate(&bomb, Some(10 * 1024 * 1024), 1024 * 1024).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::LimitExceeded(_)), "{err}");
        // and it inflates fine when the limit allows
        assert_eq!(
            inflate(&bomb, None, 10 * 1024 * 1024).unwrap().len(),
            10 * 1024 * 1024
        );
    }

    #[test]
    fn inflate_rejects_length_mismatch() {
        let packed = deflate(b"hello world", Level::Default);
        let err = inflate(&packed, Some(5), 1 << 20).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
        let err = inflate(&packed, Some(50), 1 << 20).unwrap_err();
        assert!(matches!(err.kind(), ErrorKind::Corrupt(_)), "{err}");
    }

    #[test]
    fn inflate_rejects_garbage() {
        let mut corrupt = 0;
        for seed in 1..=1000u64 {
            let mut rng = Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1);
            let junk = rng.bytes(64);
            // A random prefix can occasionally form a valid short stream (Ok).
            // Otherwise it must fail as Corrupt (or the limit), never panic.
            if let Err(e) = inflate(&junk, None, 1 << 20) {
                assert!(
                    matches!(
                        e.kind(),
                        ErrorKind::Corrupt(_) | ErrorKind::LimitExceeded(_)
                    ),
                    "seed {seed}: {e}"
                );
                if matches!(e.kind(), ErrorKind::Corrupt(_)) {
                    corrupt += 1;
                }
            }
        }
        assert!(corrupt > 500, "only {corrupt} of 1000 seeds were Corrupt");
    }
}
