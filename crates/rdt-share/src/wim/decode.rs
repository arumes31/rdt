//! The two compressions a bootable WIM can have: LZX and XPRESS with Huffman codes. Decoding only.
//!
//! Both work on chunks of 32 KB that do not depend on each other.

use std::io;

/// Largest chunk, and the window both formats look back into.
pub(super) const CHUNK: usize = 32 * 1024;
/// File size that LZX in a WIM assumes when it turns the targets of x86 calls into absolute ones.
const CALL_RANGE: i32 = 12_000_000;
const OFFSET_SLOTS: usize = 30;
const MAIN: usize = 256 + 8 * OFFSET_SLOTS;
const LENGTHS: usize = 249;

fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("damaged compressed data ({what})"))
}

/// Bits from 16-bit words, highest first. At least 16 are loaded before each read, no word more: XPRESS puts
/// single bytes between the words.
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    buffer: u32,
    left: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            at: 0,
            buffer: 0,
            left: 0,
        }
    }

    fn fill(&mut self) {
        if self.left < 16 {
            // Behind the end come zeros. A damaged chunk then fails at its codes or its length.
            let byte = |at: usize| u32::from(self.data.get(at).copied().unwrap_or(0));
            let word = byte(self.at) | byte(self.at + 1) << 8;
            self.at += 2;
            self.buffer |= word << (16 - self.left);
            self.left += 16;
        }
    }

    fn take(&mut self, count: u32) -> u32 {
        debug_assert!(count <= 16);
        self.fill();
        if count == 0 {
            return 0;
        }
        let value = self.buffer >> (32 - count);
        self.buffer <<= count;
        self.left -= count;
        value
    }

    fn byte(&mut self) -> io::Result<u8> {
        let byte = *self.data.get(self.at).ok_or_else(|| damaged("cut off"))?;
        self.at += 1;
        Ok(byte)
    }

    fn check(&self) -> io::Result<()> {
        // Up to two words are loaded ahead.
        if self.at > self.data.len() + 5 {
            return Err(damaged("cut off"));
        }
        Ok(())
    }

    /// Go on at the next whole word, as before raw bytes. A read that ended on one skips a word.
    fn align(&mut self) {
        if self.left == 0 {
            self.at += 2;
        }
        self.at -= (self.left / 16) as usize * 2;
        if self.left > 0 && self.left.is_multiple_of(16) {
            self.at += 2;
        }
        (self.buffer, self.left) = (0, 0);
    }

    fn u32(&mut self) -> io::Result<u32> {
        let mut bytes = [0; 4];
        for byte in &mut bytes {
            *byte = self.byte()?;
        }
        Ok(u32::from_le_bytes(bytes))
    }
}

/// A canonical Huffman code: how many codes each length has, and the symbols in order.
struct Code {
    counts: [u16; 17],
    symbols: Vec<u16>,
}

impl Code {
    fn new(lengths: &[u8]) -> io::Result<Self> {
        let mut counts = [0u16; 17];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        counts[0] = 0;
        let mut starts = [0u16; 17];
        let mut room = 1i32;
        for length in 1..17 {
            starts[length] = starts[length - 1] + counts[length - 1];
            room = room * 2 - i32::from(counts[length]);
            if room < 0 {
                return Err(damaged("impossible code"));
            }
        }
        let mut symbols = vec![0; lengths.iter().filter(|length| **length > 0).count()];
        for (symbol, length) in lengths.iter().enumerate().filter(|(_, length)| **length > 0) {
            let place = &mut starts[usize::from(*length)];
            symbols[usize::from(*place)] = symbol as u16;
            *place += 1;
        }
        Ok(Code { counts, symbols })
    }

    fn read(&self, bits: &mut Bits) -> io::Result<usize> {
        bits.fill();
        let (mut code, mut first, mut index) = (0u32, 0u32, 0u32);
        for length in 1..17u32 {
            code |= bits.buffer >> (32 - length) & 1;
            let count = u32::from(self.counts[length as usize]);
            if code < first + count {
                bits.take(length);
                return Ok(usize::from(self.symbols[(index + code - first) as usize]));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(damaged("unknown code"))
    }
}

fn copy_match(out: &mut Vec<u8>, offset: usize, length: usize, size: usize) -> io::Result<()> {
    if offset == 0 || offset > out.len() || out.len() + length > size {
        return Err(damaged("impossible copy"));
    }
    for _ in 0..length {
        out.push(out[out.len() - offset]);
    }
    Ok(())
}

/// The first distance and the number of extra bits of each offset slot.
fn slots() -> [(u32, u32); OFFSET_SLOTS] {
    let mut table = [(0, 0); OFFSET_SLOTS];
    let mut base = 0;
    for (slot, entry) in table.iter_mut().enumerate() {
        let extra = if slot < 4 { 0 } else { slot as u32 / 2 - 1 };
        *entry = (base, extra);
        base += 1 << extra;
    }
    table
}

/// Read the lengths of a code. They are written as differences to those of the block before.
fn read_lengths(bits: &mut Bits, lengths: &mut [u8]) -> io::Result<()> {
    let mut first = [0u8; 20];
    for length in &mut first {
        *length = bits.take(4) as u8;
    }
    let code = Code::new(&first)?;
    let next = |old: u8, symbol: usize| ((usize::from(old) + 17 - symbol) % 17) as u8;
    let mut at = 0;
    while at < lengths.len() {
        bits.check()?;
        let (run, value) = match code.read(bits)? {
            17 => (4 + bits.take(4) as usize, 0),
            18 => (20 + bits.take(5) as usize, 0),
            19 => {
                let run = 4 + bits.take(1) as usize;
                let symbol = code.read(bits)?;
                if symbol > 16 {
                    return Err(damaged("code lengths"));
                }
                (run, next(lengths[at], symbol))
            }
            symbol => (1, next(lengths[at], symbol)),
        };
        let end = (at + run).min(lengths.len());
        lengths[at..end].fill(value);
        at = end;
    }
    Ok(())
}

/// How the container around LZX writes the size of a block. Cabinet files serve the tests: Windows can make them.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Container {
    Wim,
    #[cfg(test)]
    Cabinet,
}

fn block_size(bits: &mut Bits, container: Container) -> usize {
    match container {
        Container::Wim if bits.take(1) == 1 => CHUNK,
        Container::Wim => bits.take(16) as usize,
        #[cfg(test)]
        Container::Cabinet => (bits.take(8) << 16 | bits.take(16)) as usize,
    }
}

pub(super) fn lzx(data: &[u8], size: usize, container: Container) -> io::Result<Vec<u8>> {
    let mut bits = Bits::new(data);
    let mut out = Vec::with_capacity(size);
    let mut recent = [1u32; 3];
    let (mut main, mut long) = ([0u8; MAIN], [0u8; LENGTHS]);
    let slots = slots();
    #[cfg_attr(not(test), allow(unused_mut))]
    let mut call_range = CALL_RANGE;
    #[cfg(test)]
    if container == Container::Cabinet {
        // A cabinet says whether calls were translated, and with which file size.
        call_range = match bits.take(1) {
            1 => (bits.take(16) << 16 | bits.take(16)) as i32,
            _ => 0,
        };
    }
    while out.len() < size {
        let kind = bits.take(3);
        let end = out.len() + block_size(&mut bits, container);
        if end == out.len() || end > size {
            return Err(damaged("block size"));
        }
        if kind == 3 {
            bits.align();
            for offset in &mut recent {
                *offset = bits.u32()?;
            }
            let length = end - out.len();
            let raw = data.get(bits.at..bits.at + length).ok_or_else(|| damaged("cut off"))?;
            out.extend_from_slice(raw);
            bits.at += length + length % 2;
            continue;
        }
        if kind != 1 && kind != 2 {
            return Err(damaged("block type"));
        }
        let aligned = if kind == 2 {
            let mut lengths = [0u8; 8];
            for length in &mut lengths {
                *length = bits.take(3) as u8;
            }
            Some(Code::new(&lengths)?)
        } else {
            None
        };
        read_lengths(&mut bits, &mut main[..256])?;
        read_lengths(&mut bits, &mut main[256..])?;
        read_lengths(&mut bits, &mut long)?;
        let (main_code, long_code) = (Code::new(&main)?, Code::new(&long)?);
        while out.len() < end {
            bits.check()?;
            let symbol = main_code.read(&mut bits)?;
            if symbol < 256 {
                out.push(symbol as u8);
                continue;
            }
            let (header, slot) = ((symbol - 256) % 8, (symbol - 256) / 8);
            let length = 2 + if header == 7 {
                7 + long_code.read(&mut bits)?
            } else {
                header
            };
            let offset = if slot < 3 {
                recent.swap(0, slot);
                recent[0]
            } else {
                let (base, extra) = slots[slot];
                let more = match &aligned {
                    Some(code) if extra >= 3 => (bits.take(extra - 3) << 3) + code.read(&mut bits)? as u32,
                    _ => bits.take(extra),
                };
                recent = [base + more - 2, recent[0], recent[1]];
                recent[0]
            };
            copy_match(&mut out, offset as usize, length, end)?;
        }
    }
    if call_range > 0 {
        relative_calls(&mut out, call_range);
    }
    Ok(out)
}

/// The compressor writes the targets of x86 calls (E8) as absolute addresses, which repeat more often.
fn relative_calls(data: &mut [u8], range: i32) {
    if data.len() <= 10 {
        return;
    }
    let mut at = 0;
    while at < data.len() - 10 {
        if data[at] != 0xE8 {
            at += 1;
            continue;
        }
        let here = at as i32;
        let target = i32::from_le_bytes(data[at + 1..at + 5].try_into().expect("4 bytes"));
        if target >= -here && target < range {
            let relative = if target >= 0 { target - here } else { target + range };
            data[at + 1..at + 5].copy_from_slice(&relative.to_le_bytes());
        }
        at += 5;
    }
}

pub(super) fn xpress(data: &[u8], size: usize) -> io::Result<Vec<u8>> {
    let table = data.get(..256).ok_or_else(|| damaged("cut off"))?;
    let lengths: Vec<u8> = table.iter().flat_map(|byte| [byte & 15, byte >> 4]).collect();
    let code = Code::new(&lengths)?;
    let mut bits = Bits::new(&data[256..]);
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        bits.check()?;
        let symbol = code.read(&mut bits)?;
        if symbol < 256 {
            out.push(symbol as u8);
            continue;
        }
        bits.fill();
        let mut length = symbol % 16;
        if length == 15 {
            length += usize::from(bits.byte()?);
            if length == 15 + 255 {
                length = usize::from(bits.byte()?) | usize::from(bits.byte()?) << 8;
            }
        }
        let extra = (symbol as u32 - 256) / 16;
        let offset = 1usize << extra | bits.take(extra) as usize;
        copy_match(&mut out, offset, length + 3, size)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text, repeated records and noise, so that an encoder needs all kinds of blocks and codes.
    fn sample() -> Vec<u8> {
        let mut out = Vec::new();
        let mut state = 12345u32;
        let mut random = move || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        };
        for line in 0..400u32 {
            out.extend_from_slice(format!("line {line}: the quick brown fox {}\r\n", line * line % 97).as_bytes());
        }
        for record in 0..600u32 {
            if record % 3 == 0 {
                // A call to the same function from different places.
                let call = 5000i32.wrapping_sub(out.len() as i32);
                out.push(0xE8);
                out.extend_from_slice(&call.to_le_bytes());
            }
            out.extend_from_slice(&(record * 8).to_le_bytes());
            out.extend_from_slice(&[1, 0, 0, random() & 3]);
        }
        out.extend(std::iter::repeat_with(random).take(3000));
        out.extend(std::iter::repeat_n(b'z', 2000));
        out
    }

    #[test]
    #[ignore = "writes the file that makecab made tests/data/lzx.cab from"]
    fn write_sample() {
        std::fs::write(std::env::var_os("RDT_SAMPLE").unwrap(), sample()).unwrap();
    }

    /// `makecab /D CompressionType=LZX /D CompressionMemory=15` made the cabinet: one folder, one frame.
    #[test]
    fn reads_what_windows_compressed_with_lzx() {
        let cabinet = include_bytes!("../../tests/data/lzx.cab");
        let word = |at: usize| usize::from(u16::from_le_bytes([cabinet[at], cabinet[at + 1]]));
        let start = u32::from_le_bytes(cabinet[36..40].try_into().unwrap()) as usize;
        let (packed, size) = (word(start + 4), word(start + 6));
        let data = &cabinet[start + 8..start + 8 + packed];
        assert_eq!(lzx(data, size, Container::Cabinet).unwrap(), sample());
        assert!(lzx(&data[..packed / 2], size, Container::Cabinet).is_err());
    }

    #[test]
    fn raw_blocks_and_calls_in_a_wim_chunk() {
        let mut code = vec![0x90u8; 32];
        code[4] = 0xE8;
        code[5..9].copy_from_slice(&1000i32.to_le_bytes());
        // Block type 3, then a zero bit and the size in 16 bits: 20 bits, highest first.
        let header = 3u32 << 29 | (code.len() as u32) << 12;
        let mut data = Vec::new();
        data.extend_from_slice(&((header >> 16) as u16).to_le_bytes());
        data.extend_from_slice(&(header as u16).to_le_bytes());
        for _ in 0..3 {
            data.extend_from_slice(&1u32.to_le_bytes());
        }
        data.extend_from_slice(&code);
        let out = lzx(&data, code.len(), Container::Wim).unwrap();
        assert_eq!(out[5..9], 996i32.to_le_bytes(), "relative to the call at 4");
        assert_eq!(out[9..], code[9..]);
        assert!(lzx(&data[..20], code.len(), Container::Wim).is_err());
        assert!(lzx(&[0; 8], 100, Container::Wim).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn reads_what_windows_compressed_with_xpress() {
        #[link(name = "ntdll")]
        extern "system" {
            fn RtlGetCompressionWorkSpaceSize(format: u16, buffer: *mut u32, fragment: *mut u32) -> i32;
            fn RtlCompressBuffer(
                format: u16,
                input: *const u8,
                input_size: u32,
                output: *mut u8,
                output_size: u32,
                chunk: u32,
                written: *mut u32,
                work: *mut u8,
            ) -> i32;
        }
        const XPRESS_HUFFMAN: u16 = 4;
        let text = sample();
        let (mut work, mut fragment, mut written) = (0, 0, 0);
        let mut packed = vec![0u8; text.len() + 4096];
        // SAFETY: all pointers are to live buffers of the sizes given.
        unsafe {
            assert_eq!(
                RtlGetCompressionWorkSpaceSize(XPRESS_HUFFMAN, &mut work, &mut fragment),
                0
            );
            let mut space = vec![0u8; work as usize];
            let status = RtlCompressBuffer(
                XPRESS_HUFFMAN,
                text.as_ptr(),
                text.len() as u32,
                packed.as_mut_ptr(),
                packed.len() as u32,
                4096,
                &mut written,
                space.as_mut_ptr(),
            );
            assert_eq!(status, 0);
        }
        packed.truncate(written as usize);
        assert!(packed.len() < text.len() / 2 + 3000);
        assert_eq!(xpress(&packed, text.len()).unwrap(), text);
        assert!(xpress(&packed[..300], text.len()).is_err());
    }
}
