//! QR codes (ISO/IEC 18004): bytes, error correction level M, versions 1 to 10. That is up to 213 bytes, and a
//! larger code would not fit a label anyway.

const MAX_VERSION: usize = 10;
/// Level M, by version from 1: error correction bytes of a block, and the number of blocks.
const EC_BYTES: [usize; MAX_VERSION] = [10, 16, 26, 18, 24, 16, 18, 22, 22, 26];
const BLOCKS: [usize; MAX_VERSION] = [1, 1, 1, 2, 2, 4, 4, 4, 5, 5];

/// `true` is dark. Without the quiet zone.
pub(super) struct Code {
    pub size: usize,
    dark: Vec<bool>,
    /// Modules that hold no data.
    fixed: Vec<bool>,
}

fn multiply(a: u8, b: u8) -> u8 {
    let mut out = 0u8;
    for bit in (0..8).rev() {
        out = (out << 1) ^ (if out & 0x80 != 0 { 0x1d } else { 0 });
        if b >> bit & 1 != 0 {
            out ^= a;
        }
    }
    out
}

/// The Reed-Solomon remainder of `data`.
fn correction(data: &[u8], count: usize) -> Vec<u8> {
    let mut divisor = vec![0u8; count];
    divisor[count - 1] = 1;
    let mut root = 1u8;
    for _ in 0..count {
        for i in 0..count {
            divisor[i] = multiply(divisor[i], root) ^ divisor.get(i + 1).copied().unwrap_or(0);
        }
        root = multiply(root, 2);
    }
    let mut out = vec![0u8; count];
    for byte in data {
        let factor = byte ^ out.remove(0);
        out.push(0);
        for (value, part) in out.iter_mut().zip(&divisor) {
            *value ^= multiply(*part, factor);
        }
    }
    out
}

/// Bytes a version holds, data and error correction together.
fn capacity(version: usize) -> usize {
    let mut modules = (16 * version + 128) * version + 64;
    if version >= 2 {
        let patterns = version / 7 + 2;
        modules -= (25 * patterns - 10) * patterns - 55;
        if version >= 7 {
            modules -= 36;
        }
    }
    modules / 8
}

fn data_capacity(version: usize) -> usize {
    capacity(version) - EC_BYTES[version - 1] * BLOCKS[version - 1]
}

fn alignment(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let count = version / 7 + 2;
    let step = (version * 8 + count * 3 + 5) / (count * 4 - 4) * 2;
    let last = version * 4 + 10;
    let mut out: Vec<usize> = (0..count - 1).map(|i| last - i * step).collect();
    out.push(6);
    out.reverse();
    out
}

fn codewords(text: &[u8], version: usize) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut push = |value: usize, count: usize| bits.extend((0..count).rev().map(|i| value >> i & 1 != 0));
    push(4, 4);
    push(text.len(), if version < 10 { 8 } else { 16 });
    for byte in text {
        push(usize::from(*byte), 8);
    }
    let room = data_capacity(version) * 8;
    let end = 4.min(room - bits.len());
    bits.resize(bits.len() + end, false);
    bits.resize(bits.len().next_multiple_of(8), false);
    let mut data: Vec<u8> = bits
        .chunks(8)
        .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | u8::from(*bit)))
        .collect();
    for filler in [0xec, 0x11].into_iter().cycle().take(room / 8 - data.len()) {
        data.push(filler);
    }
    // The shorter blocks come first. All blocks have the same amount of error correction.
    let (blocks, extra) = (BLOCKS[version - 1], EC_BYTES[version - 1]);
    let (short, long_blocks) = (data.len() / blocks, data.len() % blocks);
    let (mut parts, mut at) = (Vec::new(), 0);
    for block in 0..blocks {
        let length = short + usize::from(block >= blocks - long_blocks);
        let part = &data[at..at + length];
        parts.push((part, correction(part, extra)));
        at += length;
    }
    let mut out = Vec::with_capacity(capacity(version));
    for i in 0..=short {
        out.extend(parts.iter().filter_map(|(part, _)| part.get(i)));
    }
    for i in 0..extra {
        out.extend(parts.iter().map(|(_, ec)| ec[i]));
    }
    out
}

fn masked(mask: usize, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => (x / 3 + y / 2).is_multiple_of(2),
        5 => x * y % 2 + x * y % 3 == 0,
        6 => (x * y % 2 + x * y % 3).is_multiple_of(2),
        _ => ((x + y) % 2 + x * y % 3).is_multiple_of(2),
    }
}

impl Code {
    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }

    fn set(&mut self, x: usize, y: usize, dark: bool) {
        let at = y * self.size + x;
        self.dark[at] = dark;
        self.fixed[at] = true;
    }

    fn patterns(&mut self, version: usize) {
        let size = self.size;
        for i in 0..size {
            self.set(6, i, i.is_multiple_of(2));
            self.set(i, 6, i.is_multiple_of(2));
        }
        for (cx, cy) in [(3, 3), (size as i32 - 4, 3), (3, size as i32 - 4)] {
            for (dx, dy) in (-4..=4).flat_map(|dy| (-4..=4).map(move |dx| (dx, dy))) {
                let (x, y): (i32, i32) = (cx + dx, cy + dy);
                if (0..size as i32).contains(&x) && (0..size as i32).contains(&y) {
                    let ring = dx.abs().max(dy.abs());
                    self.set(x as usize, y as usize, ring != 2 && ring != 4);
                }
            }
        }
        let centres = alignment(version);
        let last = centres.len().saturating_sub(1);
        for (i, cy) in centres.iter().enumerate() {
            for (j, cx) in centres.iter().enumerate() {
                if matches!((i, j), (0, 0)) || (i, j) == (0, last) || (i, j) == (last, 0) {
                    continue; // A finder pattern is there.
                }
                for (dx, dy) in (0..5usize).flat_map(|dy| (0..5usize).map(move |dx| (dx, dy))) {
                    let ring = dx.abs_diff(2).max(dy.abs_diff(2));
                    self.set(cx + dx - 2, cy + dy - 2, ring != 1);
                }
            }
        }
        if version >= 7 {
            let mut rest = version;
            for _ in 0..12 {
                rest = (rest << 1) ^ ((rest >> 11) * 0x1f25);
            }
            let bits = version << 12 | rest;
            for i in 0..18 {
                let (a, b) = (size - 11 + i % 3, i / 3);
                self.set(a, b, bits >> i & 1 != 0);
                self.set(b, a, bits >> i & 1 != 0);
            }
        }
        self.format(0);
    }

    fn format(&mut self, mask: usize) {
        // Level M is 00.
        let mut rest = mask;
        for _ in 0..10 {
            rest = (rest << 1) ^ ((rest >> 9) * 0x537);
        }
        let bits = (mask << 10 | rest) ^ 0x5412;
        let bit = |i: usize| bits >> i & 1 != 0;
        let size = self.size;
        for i in 0..6 {
            self.set(8, i, bit(i));
        }
        self.set(8, 7, bit(6));
        self.set(8, 8, bit(7));
        self.set(7, 8, bit(8));
        for i in 9..15 {
            self.set(14 - i, 8, bit(i));
        }
        for i in 0..8 {
            self.set(size - 1 - i, 8, bit(i));
        }
        for i in 8..15 {
            self.set(8, size - 15 + i, bit(i));
        }
        self.set(8, size - 8, true);
    }

    /// The places of the data bits, in order.
    fn path(&self) -> Vec<usize> {
        let size = self.size;
        let mut out = Vec::new();
        let mut right = size as i32 - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for step in 0..size {
                let up = (right + 1) & 2 == 0;
                let y = if up { size - 1 - step } else { step };
                for x in [right, right - 1] {
                    let at = y * size + x as usize;
                    if !self.fixed[at] {
                        out.push(at);
                    }
                }
            }
            right -= 2;
        }
        out
    }

    fn mask(&mut self, mask: usize) {
        for y in 0..self.size {
            for x in 0..self.size {
                let at = y * self.size + x;
                self.dark[at] ^= !self.fixed[at] && masked(mask, x, y);
            }
        }
    }

    /// How hard the pattern is to read: runs, blocks, shapes like a corner, and too much of one colour.
    fn penalty(&self) -> usize {
        let size = self.size;
        let mut out = 0;
        for turned in [false, true] {
            let at = |a: usize, b: usize| if turned { self.dark(b, a) } else { self.dark(a, b) };
            for line in 0..size {
                let mut run = 1;
                for i in 1..=size {
                    if i < size && at(i, line) == at(i - 1, line) {
                        run += 1;
                        continue;
                    }
                    if run >= 5 {
                        out += run - 2;
                    }
                    run = 1;
                }
                const CORNER: [bool; 11] = [true, false, true, true, true, false, true, false, false, false, false];
                for i in 0..=size - 11 {
                    let is =
                        |mirrored: bool| (0..11).all(|k| at(i + k, line) == CORNER[if mirrored { 10 - k } else { k }]);
                    out += 40 * (usize::from(is(false)) + usize::from(is(true)));
                }
            }
        }
        for y in 1..size {
            for x in 1..size {
                let dark = self.dark(x, y);
                let same = [(x - 1, y), (x, y - 1), (x - 1, y - 1)];
                out += 3 * usize::from(same.iter().all(|(x, y)| self.dark(*x, *y) == dark));
            }
        }
        let dark = self.dark.iter().filter(|d| **d).count();
        out + (dark * 20).abs_diff(size * size * 10) / (size * size) * 10
    }
}

/// `None` when the text is too long.
pub(super) fn encode(text: &str) -> Option<Code> {
    let bytes = text.as_bytes();
    let version = (1..=MAX_VERSION).find(|v| {
        let head = if *v < 10 { 12 } else { 20 };
        head + bytes.len() * 8 <= data_capacity(*v) * 8
    })?;
    let size = version * 4 + 17;
    let mut code = Code {
        size,
        dark: vec![false; size * size],
        fixed: vec![false; size * size],
    };
    code.patterns(version);
    let words = codewords(bytes, version);
    let bits = words
        .iter()
        .flat_map(|word| (0..8).rev().map(move |i| word >> i & 1 != 0));
    for (at, bit) in code.path().into_iter().zip(bits) {
        code.dark[at] = bit;
    }
    let mut score = |mask: usize| {
        code.mask(mask);
        code.format(mask);
        let penalty = code.penalty();
        code.mask(mask); // Twice is as before.
        penalty
    };
    let best = (0..8).min_by_key(|mask| score(*mask))?;
    code.mask(best);
    code.format(best);
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_correction_is_the_one_of_the_standard() {
        // "HELLO WORLD", version 1, level M.
        let data = [32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17];
        assert_eq!(correction(&data, 10), [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]);
        let sizes: Vec<_> = (1..=10).map(data_capacity).collect();
        assert_eq!(sizes, [16, 28, 44, 64, 86, 108, 124, 154, 182, 216]);
        assert_eq!(alignment(7), [6, 22, 38]);
        assert_eq!(alignment(10), [6, 28, 50]);
    }

    /// Reads a code the way a scanner does, from its modules alone.
    fn decode(code: &Code) -> String {
        let size = code.size;
        let version = (size - 17) / 4;
        let format = (0..15).fold(0usize, |bits, i| {
            let dark = match i {
                0..6 => code.dark(8, i),
                6 => code.dark(8, 7),
                7 => code.dark(8, 8),
                8 => code.dark(7, 8),
                i => code.dark(14 - i, 8),
            };
            bits | usize::from(dark) << i
        });
        let second = (0..15).fold(0usize, |bits, i| {
            let dark = if i < 8 {
                code.dark(size - 1 - i, 8)
            } else {
                code.dark(8, size - 15 + i)
            };
            bits | usize::from(dark) << i
        });
        assert_eq!(format, second);
        let format = format ^ 0x5412;
        assert_eq!(format >> 13, 0, "level M");
        let mask = format >> 10 & 7;
        let mut fresh = Code {
            size,
            dark: vec![false; size * size],
            fixed: vec![false; size * size],
        };
        fresh.patterns(version);
        let bits: Vec<bool> = fresh
            .path()
            .iter()
            .map(|at| code.dark[*at] ^ masked(mask, at % size, at / size))
            .collect();
        let words: Vec<u8> = bits
            .as_chunks::<8>()
            .0
            .iter()
            .map(|byte| byte.iter().fold(0, |value, bit| value << 1 | u8::from(*bit)))
            .collect();
        let (blocks, extra) = (BLOCKS[version - 1], EC_BYTES[version - 1]);
        let total = data_capacity(version);
        let mut parts = vec![Vec::new(); blocks];
        let (short, long) = (total / blocks, total % blocks);
        let mut words = words.into_iter();
        for i in 0..=short {
            for (block, part) in parts.iter_mut().enumerate() {
                if i < short || block >= blocks - long {
                    part.push(words.next().unwrap());
                }
            }
        }
        let mut data: Vec<u8> = Vec::new();
        let mut checks = vec![Vec::new(); blocks];
        for _ in 0..extra {
            for check in &mut checks {
                check.push(words.next().unwrap());
            }
        }
        for (part, check) in parts.iter().zip(&checks) {
            assert_eq!(&correction(part, extra), check);
            data.extend(part);
        }
        assert_eq!(data[0] >> 4, 4, "bytes");
        let wide = version >= 10;
        let nibbles: Vec<u8> = data.iter().flat_map(|b| [b >> 4, b & 15]).collect();
        let count = nibbles[1..if wide { 5 } else { 3 }]
            .iter()
            .fold(0usize, |n, v| n << 4 | usize::from(*v));
        let from = if wide { 5 } else { 3 };
        let text = nibbles[from..from + 2 * count]
            .chunks(2)
            .map(|n| n[0] << 4 | n[1])
            .collect();
        String::from_utf8(text).unwrap()
    }

    #[test]
    fn every_size_reads_back() {
        for length in [1, 14, 15, 26, 42, 62, 84, 106, 122, 152, 180, 213] {
            let text: String = "PC-0042;SN 5CG1234XYZ;äß".chars().cycle().take(length).collect();
            let text = &text[..text.floor_char_boundary(length)];
            let code = encode(text).unwrap();
            assert_eq!(decode(&code), text, "{length}");
            // The three corners and the dark module.
            assert!(code.dark(0, 0) && code.dark(code.size - 1, 0) && code.dark(0, code.size - 1));
            assert!(code.dark(8, code.size - 8) && !code.dark(7, 7));
        }
        assert!(encode(&"x".repeat(214)).is_none());
        assert_eq!(encode("x").unwrap().size, 21);
    }
}
