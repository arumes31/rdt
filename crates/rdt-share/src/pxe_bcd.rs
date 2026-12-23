//! Minimal REGF (Windows registry hive) patcher that writes
//! `ramdisktftpblocksize` and `ramdisktftpwindowsize` into the staged UEFI BCD
//! so `bootmgfw.efi` negotiates larger blocks and RFC 7440 windowing over TFTP.

use std::io;

const HIVE_HEADER_LEN: usize = 0x1000;
const HBIN_LEN: usize = 0x1000;
const RAMDISK_OPTIONS_GUID: &str = "{7619dcc8-fafe-11d9-b411-000476eba25f}";
const ELEM_TFTP_BLOCKSIZE: &str = "35000007";
const ELEM_TFTP_WINDOWSIZE: &str = "35000008";
const REG_BINARY: u32 = 3;
const KEY_COMP_NAME: u16 = 0x0020;
const VALUE_COMP_NAME: u16 = 0x0001;
const NONE: u32 = u32::MAX;

/// Default TFTP block size written into `{ramdiskoptions}` in the staged BCD.
pub const DEFAULT_TFTP_BLOCKSIZE: u64 = 4096;
/// Default RFC 7440 TFTP window size written into `{ramdiskoptions}` in the staged BCD.
pub const DEFAULT_TFTP_WINDOWSIZE: u64 = 16;

fn read_u16(buf: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(buf.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(buf.get(off..off + 4)?.try_into().ok()?))
}

fn write_u16(buf: &mut [u8], off: usize, val: u16) {
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
}

fn write_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}

fn regf_checksum(buf: &[u8]) -> u32 {
    let mut sum = 0u32;
    for off in (0..508).step_by(4) {
        sum ^= u32::from_le_bytes(buf[off..off + 4].try_into().expect("4 bytes"));
    }
    sum
}

fn lh_hash(name: &str) -> u32 {
    name.bytes().fold(0u32, |h, b| {
        h.wrapping_mul(37).wrapping_add(u32::from(b.to_ascii_uppercase()))
    })
}

fn find_subkeys(buf: &[u8], nk_off: u32) -> io::Result<Vec<(String, u32)>> {
    let base = HIVE_HEADER_LEN + nk_off as usize + 4;
    if buf.get(base..base + 2) != Some(b"nk") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid BCD nk cell"));
    }
    let count = read_u32(buf, base + 20).unwrap_or(0) as usize;
    let list_off = read_u32(buf, base + 28).unwrap_or(NONE);
    if count == 0 || list_off == NONE {
        return Ok(Vec::new());
    }
    let lp = HIVE_HEADER_LEN + list_off as usize + 4;
    let sig = buf
        .get(lp..lp + 2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated BCD subkey list"))?;
    let stride = match sig {
        b"li" => 4usize,
        b"lf" | b"lh" => 8usize,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported BCD subkey list signature {sig:?}"),
            ));
        }
    };
    let lcnt = read_u16(buf, lp + 2).unwrap_or(0) as usize;
    let mut out = Vec::with_capacity(lcnt);
    for i in 0..lcnt {
        let sub_off = read_u32(buf, lp + 4 + i * stride)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated BCD subkey entry"))?;
        let sp = HIVE_HEADER_LEN + sub_off as usize + 4;
        if buf.get(sp..sp + 2) != Some(b"nk") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid BCD child nk cell"));
        }
        let nlen = read_u16(buf, sp + 72).unwrap_or(0) as usize;
        let name_bytes = buf
            .get(sp + 76..sp + 76 + nlen)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated BCD subkey name"))?;
        out.push((String::from_utf8_lossy(name_bytes).to_ascii_lowercase(), sub_off));
    }
    Ok(out)
}

fn find_nk_path(buf: &[u8], parts: &[&str]) -> io::Result<Option<u32>> {
    let Some(mut cur) = read_u32(buf, 0x24) else {
        return Ok(None);
    };
    for part in parts {
        let want = part.to_ascii_lowercase();
        let Some((_, next)) = find_subkeys(buf, cur)?.into_iter().find(|(n, _)| *n == want) else {
            return Ok(None);
        };
        cur = next;
    }
    Ok(Some(cur))
}

struct HiveTail {
    orig_hbins: u32,
    hbin: Vec<u8>,
    cursor: usize,
}

impl HiveTail {
    fn new(orig_hbins: u32) -> Self {
        let mut hbin = vec![0u8; HBIN_LEN];
        hbin[0..4].copy_from_slice(b"hbin");
        write_u32(&mut hbin, 4, orig_hbins);
        write_u32(&mut hbin, 8, HBIN_LEN as u32);
        Self {
            orig_hbins,
            hbin,
            cursor: 32,
        }
    }

    fn alloc(&mut self, payload: &[u8]) -> io::Result<u32> {
        let total = (4 + payload.len() + 7) & !7;
        if self.cursor + total > self.hbin.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "BCD hbin page full"));
        }
        let cell_off = self.orig_hbins + self.cursor as u32;
        self.hbin[self.cursor..self.cursor + 4].copy_from_slice(&(-(total as i32)).to_le_bytes());
        self.hbin[self.cursor + 4..self.cursor + 4 + payload.len()].copy_from_slice(payload);
        self.cursor += total;
        Ok(cell_off)
    }

    fn add_binary_value(&mut self, name: &str, data: &[u8]) -> io::Result<u32> {
        let nb = name.as_bytes();
        let (dlen, doff) = if data.len() <= 4 {
            let mut raw = [0u8; 4];
            raw[..data.len()].copy_from_slice(data);
            (0x8000_0000 | data.len() as u32, u32::from_le_bytes(raw))
        } else {
            (data.len() as u32, self.alloc(data)?)
        };
        let mut vk = vec![0u8; 20 + nb.len()];
        vk[0..2].copy_from_slice(b"vk");
        write_u16(&mut vk, 2, nb.len() as u16);
        write_u32(&mut vk, 4, dlen);
        write_u32(&mut vk, 8, doff);
        write_u32(&mut vk, 12, REG_BINARY);
        write_u16(&mut vk, 16, VALUE_COMP_NAME);
        vk[20..].copy_from_slice(nb);
        self.alloc(&vk)
    }

    fn add_element_nk(&mut self, parent_off: u32, security_off: u32, name: &str, data: &[u8]) -> io::Result<u32> {
        let vk_off = self.add_binary_value("Element", data)?;
        let vlist_off = self.alloc(&vk_off.to_le_bytes())?;
        let nb = name.as_bytes();
        let mut nk = vec![0u8; 76 + nb.len()];
        nk[0..2].copy_from_slice(b"nk");
        write_u16(&mut nk, 2, KEY_COMP_NAME);
        write_u32(&mut nk, 16, parent_off);
        write_u32(&mut nk, 28, NONE);
        write_u32(&mut nk, 32, NONE);
        write_u32(&mut nk, 36, 1);
        write_u32(&mut nk, 40, vlist_off);
        write_u32(&mut nk, 44, security_off);
        write_u32(&mut nk, 48, NONE);
        write_u32(&mut nk, 64, data.len() as u32);
        write_u16(&mut nk, 72, nb.len() as u16);
        nk[76..].copy_from_slice(nb);
        self.alloc(&nk)
    }

    fn finish(mut self, mut buf: Vec<u8>) -> Vec<u8> {
        let rem = (self.hbin.len() - self.cursor) as i32;
        self.hbin[self.cursor..self.cursor + 4].copy_from_slice(&rem.to_le_bytes());
        buf.extend_from_slice(&self.hbin);
        write_u32(&mut buf, 0x28, self.orig_hbins + self.hbin.len() as u32);
        let seq = read_u32(&buf, 0x04).unwrap_or(0).wrapping_add(1);
        write_u32(&mut buf, 0x04, seq);
        write_u32(&mut buf, 0x08, seq);
        let csum = regf_checksum(&buf);
        write_u32(&mut buf, 0x1FC, csum);
        buf
    }
}

fn update_existing_element(
    buf: &mut [u8],
    elem_nk_off: u32,
    data: &[u8; 8],
    tail: &mut Option<HiveTail>,
    orig_hbins: u32,
) -> io::Result<()> {
    let np = HIVE_HEADER_LEN + elem_nk_off as usize + 4;
    let vcount = read_u32(buf, np + 36).unwrap_or(0);
    let vlist = read_u32(buf, np + 40).unwrap_or(NONE);
    if vcount != 1 || vlist == NONE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected BCD element value list",
        ));
    }
    let vk_off = read_u32(buf, HIVE_HEADER_LEN + vlist as usize + 4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated BCD value list"))?;
    let vp = HIVE_HEADER_LEN + vk_off as usize + 4;
    let dlen = read_u32(buf, vp + 4).unwrap_or(0);
    let doff = read_u32(buf, vp + 8).unwrap_or(NONE);
    if dlen & 0x8000_0000 == 0 && dlen == 8 && doff != NONE {
        let dp = HIVE_HEADER_LEN + doff as usize + 4;
        if let Some(slot) = buf.get_mut(dp..dp + 8) {
            slot.copy_from_slice(data);
            return Ok(());
        }
    }
    let t = tail.get_or_insert_with(|| HiveTail::new(orig_hbins));
    let new_doff = t.alloc(data)?;
    write_u32(buf, vp + 4, 8);
    write_u32(buf, vp + 8, new_doff);
    write_u32(buf, vp + 12, REG_BINARY);
    Ok(())
}

/// Set `ramdisktftpblocksize` and `ramdisktftpwindowsize` in a UEFI BCD hive's
/// `{ramdiskoptions}` object. Returns `Ok(None)` when `bcd` is not a REGF hive
/// or lacks `{ramdiskoptions}\Elements` (so synthetic unit-test fixtures pass through).
pub fn patch_tftp_options(bcd: &[u8], blocksize: u64, windowsize: u64) -> io::Result<Option<Vec<u8>>> {
    if bcd.len() < HIVE_HEADER_LEN || &bcd[..4] != b"regf" {
        return Ok(None);
    }
    let Some(elems_off) = find_nk_path(bcd, &["Objects", RAMDISK_OPTIONS_GUID, "Elements"])? else {
        return Ok(None);
    };
    let orig_hbins =
        read_u32(bcd, 0x28).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "truncated BCD header"))?;
    if HIVE_HEADER_LEN + orig_hbins as usize > bcd.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated BCD hive body"));
    }

    let mut buf = bcd[..HIVE_HEADER_LEN + orig_hbins as usize].to_vec();
    let mut existing = find_subkeys(&buf, elems_off)?;
    let security_off = read_u32(&buf, HIVE_HEADER_LEN + elems_off as usize + 4 + 44).unwrap_or(NONE);
    let mut tail: Option<HiveTail> = None;
    let mut added = 0u32;

    for (elem_id, value) in [(ELEM_TFTP_BLOCKSIZE, blocksize), (ELEM_TFTP_WINDOWSIZE, windowsize)] {
        let data = value.to_le_bytes();
        if let Some(&(_, sub_off)) = existing.iter().find(|(n, _)| n == elem_id) {
            update_existing_element(&mut buf, sub_off, &data, &mut tail, orig_hbins)?;
        } else {
            let t = tail.get_or_insert_with(|| HiveTail::new(orig_hbins));
            let nk_off = t.add_element_nk(elems_off, security_off, elem_id, &data)?;
            existing.push((elem_id.to_string(), nk_off));
            added += 1;
        }
    }

    if added > 0 {
        existing.sort_by(|a, b| a.0.cmp(&b.0));
        let t = tail.get_or_insert_with(|| HiveTail::new(orig_hbins));
        let mut lh = vec![0u8; 4 + 8 * existing.len()];
        lh[0..2].copy_from_slice(b"lh");
        write_u16(&mut lh, 2, existing.len() as u16);
        let mut max_name = 0u32;
        for (i, (name, off)) in existing.iter().enumerate() {
            write_u32(&mut lh, 4 + i * 8, *off);
            write_u32(&mut lh, 8 + i * 8, lh_hash(name));
            max_name = max_name.max(name.len() as u32);
        }
        let lh_off = t.alloc(&lh)?;
        let pb = HIVE_HEADER_LEN + elems_off as usize + 4;
        write_u32(&mut buf, pb + 20, existing.len() as u32);
        write_u32(&mut buf, pb + 28, lh_off);
        let cur_max = read_u32(&buf, pb + 52).unwrap_or(0);
        if cur_max < max_name * 2 {
            write_u32(&mut buf, pb + 52, max_name * 2);
        }
        if security_off != NONE {
            let sp = HIVE_HEADER_LEN + security_off as usize + 4;
            if buf.get(sp..sp + 2) == Some(b"sk") {
                if let Some(rc) = read_u32(&buf, sp + 12) {
                    write_u32(&mut buf, sp + 12, rc.saturating_add(added));
                }
            }
        }
    }

    let out = match tail {
        Some(t) => t.finish(buf),
        None => {
            let seq = read_u32(&buf, 0x04).unwrap_or(0).wrapping_add(1);
            write_u32(&mut buf, 0x04, seq);
            write_u32(&mut buf, 0x08, seq);
            let csum = regf_checksum(&buf);
            write_u32(&mut buf, 0x1FC, csum);
            buf
        }
    };
    Ok(Some(out))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn minimal_bcd_hive() -> Vec<u8> {
        let mut hdr = vec![0u8; HIVE_HEADER_LEN];
        hdr[0..4].copy_from_slice(b"regf");
        write_u32(&mut hdr, 0x04, 1);
        write_u32(&mut hdr, 0x08, 1);
        let mut tail = HiveTail::new(0);

        let root_nk = {
            let mut nk = vec![0u8; 76 + 4];
            nk[0..2].copy_from_slice(b"nk");
            write_u16(&mut nk, 2, KEY_COMP_NAME | 0x0004);
            write_u32(&mut nk, 16, NONE);
            write_u32(&mut nk, 28, NONE);
            write_u32(&mut nk, 32, NONE);
            write_u32(&mut nk, 40, NONE);
            write_u32(&mut nk, 44, NONE);
            write_u32(&mut nk, 48, NONE);
            write_u16(&mut nk, 72, 4);
            nk[76..].copy_from_slice(b"ROOT");
            tail.alloc(&nk).unwrap()
        };
        let objects_nk = make_key(&mut tail, root_nk, "Objects");
        let ramdisk_nk = make_key(&mut tail, objects_nk, RAMDISK_OPTIONS_GUID);
        let elems_nk = make_key(&mut tail, ramdisk_nk, "Elements");
        let e31 = tail.add_element_nk(elems_nk, NONE, "31000003", &[0u8; 8]).unwrap();
        let e32 = tail.add_element_nk(elems_nk, NONE, "32000004", &[1u8; 8]).unwrap();
        attach_children(&mut tail, elems_nk, &[("31000003", e31), ("32000004", e32)]);
        attach_children(&mut tail, ramdisk_nk, &[("Elements", elems_nk)]);
        attach_children(&mut tail, objects_nk, &[(RAMDISK_OPTIONS_GUID, ramdisk_nk)]);
        attach_children(&mut tail, root_nk, &[("Objects", objects_nk)]);

        write_u32(&mut hdr, 0x24, root_nk);
        tail.finish(hdr)
    }

    fn make_key(tail: &mut HiveTail, parent: u32, name: &str) -> u32 {
        let nb = name.as_bytes();
        let mut nk = vec![0u8; 76 + nb.len()];
        nk[0..2].copy_from_slice(b"nk");
        write_u16(&mut nk, 2, KEY_COMP_NAME);
        write_u32(&mut nk, 16, parent);
        write_u32(&mut nk, 28, NONE);
        write_u32(&mut nk, 32, NONE);
        write_u32(&mut nk, 40, NONE);
        write_u32(&mut nk, 44, NONE);
        write_u32(&mut nk, 48, NONE);
        write_u16(&mut nk, 72, nb.len() as u16);
        nk[76..].copy_from_slice(nb);
        tail.alloc(&nk).unwrap()
    }

    fn attach_children(tail: &mut HiveTail, parent_off: u32, kids: &[(&str, u32)]) {
        let mut lh = vec![0u8; 4 + 8 * kids.len()];
        lh[0..2].copy_from_slice(b"lh");
        write_u16(&mut lh, 2, kids.len() as u16);
        for (i, (name, off)) in kids.iter().enumerate() {
            write_u32(&mut lh, 4 + i * 8, *off);
            write_u32(&mut lh, 8 + i * 8, lh_hash(name));
        }
        let lh_off = tail.alloc(&lh).unwrap();
        let cell_base = 32 + (parent_off as usize - 32) + 4;
        write_u32(&mut tail.hbin, cell_base + 20, kids.len() as u32);
        write_u32(&mut tail.hbin, cell_base + 28, lh_off);
    }

    pub(crate) fn read_elem_u64(buf: &[u8], elem_id: &str) -> u64 {
        let nk = find_nk_path(buf, &["Objects", RAMDISK_OPTIONS_GUID, "Elements", elem_id])
            .unwrap()
            .unwrap();
        let vlist = read_u32(buf, HIVE_HEADER_LEN + nk as usize + 4 + 40).unwrap();
        let vk = read_u32(buf, HIVE_HEADER_LEN + vlist as usize + 4).unwrap();
        let doff = read_u32(buf, HIVE_HEADER_LEN + vk as usize + 4 + 8).unwrap();
        let dp = HIVE_HEADER_LEN + doff as usize + 4;
        u64::from_le_bytes(buf[dp..dp + 8].try_into().unwrap())
    }

    #[test]
    fn non_regf_returns_none() {
        assert_eq!(patch_tftp_options(b"uefi-bcd", 4096, 16).unwrap(), None);
    }

    #[test]
    fn patches_elements_and_is_idempotent() {
        let raw = minimal_bcd_hive();
        let patched = patch_tftp_options(&raw, 4096, 16).unwrap().unwrap();
        assert_eq!(read_u32(&patched, 0x1FC).unwrap(), regf_checksum(&patched));
        let elems = find_nk_path(&patched, &["Objects", RAMDISK_OPTIONS_GUID, "Elements"])
            .unwrap()
            .unwrap();
        let names: Vec<String> = find_subkeys(&patched, elems)
            .unwrap()
            .into_iter()
            .map(|(n, _)| n)
            .collect();
        assert_eq!(names, vec!["31000003", "32000004", "35000007", "35000008"]);
        assert_eq!(read_elem_u64(&patched, ELEM_TFTP_BLOCKSIZE), 4096);
        assert_eq!(read_elem_u64(&patched, ELEM_TFTP_WINDOWSIZE), 16);

        // Verify lh hash matches Windows BCD reference formula (12000004 -> 0xb706ad23).
        assert_eq!(lh_hash("12000004"), 0xb706_ad23);

        // Second patch updates values in place without appending another hbin.
        let again = patch_tftp_options(&patched, 8192, 8).unwrap().unwrap();
        assert_eq!(again.len(), patched.len());
        assert_eq!(read_u32(&again, 0x1FC).unwrap(), regf_checksum(&again));
        assert_eq!(read_elem_u64(&again, ELEM_TFTP_BLOCKSIZE), 8192);
        assert_eq!(read_elem_u64(&again, ELEM_TFTP_WINDOWSIZE), 8);
    }

    #[test]
    fn increments_sk_refcount_for_added_keys() {
        let mut hdr = vec![0u8; HIVE_HEADER_LEN];
        hdr[0..4].copy_from_slice(b"regf");
        write_u32(&mut hdr, 0x04, 1);
        write_u32(&mut hdr, 0x08, 1);
        let mut tail = HiveTail::new(0);

        let mut sk = vec![0u8; 20];
        sk[0..2].copy_from_slice(b"sk");
        write_u32(&mut sk, 12, 3);
        let sk_off = tail.alloc(&sk).unwrap();

        let root_nk = make_key(&mut tail, NONE, "ROOT");
        let objects_nk = make_key(&mut tail, root_nk, "Objects");
        let ramdisk_nk = make_key(&mut tail, objects_nk, RAMDISK_OPTIONS_GUID);
        let elems_nk = make_key(&mut tail, ramdisk_nk, "Elements");
        let elems_base = 32 + (elems_nk as usize - 32) + 4;
        write_u32(&mut tail.hbin, elems_base + 44, sk_off);
        attach_children(&mut tail, ramdisk_nk, &[("Elements", elems_nk)]);
        attach_children(&mut tail, objects_nk, &[(RAMDISK_OPTIONS_GUID, ramdisk_nk)]);
        attach_children(&mut tail, root_nk, &[("Objects", objects_nk)]);
        write_u32(&mut hdr, 0x24, root_nk);

        let raw = tail.finish(hdr);
        let sp = HIVE_HEADER_LEN + sk_off as usize + 4;
        assert_eq!(read_u32(&raw, sp + 12).unwrap(), 3);

        let patched = patch_tftp_options(&raw, 4096, 16).unwrap().unwrap();
        assert_eq!(read_u32(&patched, sp + 12).unwrap(), 5);

        let again = patch_tftp_options(&patched, 8192, 8).unwrap().unwrap();
        assert_eq!(read_u32(&again, sp + 12).unwrap(), 5);
    }
}
