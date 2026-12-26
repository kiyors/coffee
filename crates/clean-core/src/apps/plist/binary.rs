use super::*;

// ---------------------------------------------------------------------------
// Binary plist (`bplist00`) parser
// ---------------------------------------------------------------------------

use std::cell::Cell;

/// Maximum total object expansions allowed when parsing a single `bplist00`
/// to prevent exponential DAG blowup from aliased object references.
const MAX_BPLIST_OPS: usize = 200_000;

struct BplistParser<'a> {
    bytes: &'a [u8],
    offset_table_offset: usize,
    object_ref_size: usize,
    offsets: Vec<usize>,
    remaining_ops: Cell<usize>,
    remaining_bytes: Cell<usize>,
}

pub(super) fn parse_bplist(bytes: &[u8]) -> Result<PlistValue, String> {
    if bytes.len() < 40 || !bytes.starts_with(b"bplist00") {
        return Err("invalid bplist00 header".to_string());
    }
    let trailer = &bytes[bytes.len() - 32..];
    let offset_int_size = usize::from(trailer[6]);
    let object_ref_size = usize::from(trailer[7]);
    if offset_int_size == 0 || offset_int_size > 8 || object_ref_size == 0 || object_ref_size > 8 {
        return Err("invalid bplist00 trailer widths".to_string());
    }
    let num_objects = usize::try_from(u64::from_be_bytes(
        trailer[8..16].try_into().map_err(|_| "trailer")?,
    ))
    .map_err(|_| "bplist00 object count overflow".to_string())?;
    let top_object = usize::try_from(u64::from_be_bytes(
        trailer[16..24].try_into().map_err(|_| "trailer")?,
    ))
    .map_err(|_| "bplist00 top object overflow".to_string())?;
    let offset_table_offset = usize::try_from(u64::from_be_bytes(
        trailer[24..32].try_into().map_err(|_| "trailer")?,
    ))
    .map_err(|_| "bplist00 offset table overflow".to_string())?;

    let table_len = num_objects
        .checked_mul(offset_int_size)
        .ok_or_else(|| "bplist00 table overflow".to_string())?;
    let table_end = offset_table_offset
        .checked_add(table_len)
        .ok_or_else(|| "bplist00 table overflow".to_string())?;
    if table_end > bytes.len() - 32 || top_object >= num_objects {
        return Err("bplist00 offset table out of bounds".to_string());
    }

    if num_objects > MAX_BPLIST_OPS {
        return Err("bplist00 exceeds object table budget".into());
    }
    let mut offsets = Vec::with_capacity(num_objects);
    for i in 0..num_objects {
        let start = offset_table_offset + i * offset_int_size;
        let off = read_be_usize(&bytes[start..start + offset_int_size])?;
        if off < 8 || off >= offset_table_offset {
            return Err("bplist00 object offset out of bounds".to_string());
        }
        offsets.push(off);
    }

    let parser = BplistParser {
        bytes,
        offset_table_offset,
        object_ref_size,
        offsets,
        remaining_ops: Cell::new(MAX_BPLIST_OPS),
        remaining_bytes: Cell::new(4 * MAX_PLIST_BYTES),
    };
    parser.read_object(top_object, 0)
}

impl BplistParser<'_> {
    // Many references can point at the same large payload. Count each
    // expansion before allocating, including pending nested array capacity.
    fn charge(&self, bytes: usize) -> Result<(), String> {
        let left = self
            .remaining_bytes
            .get()
            .checked_sub(bytes)
            .ok_or_else(|| "bplist00 exceeds expanded byte budget".to_string())?;
        self.remaining_bytes.set(left);
        Ok(())
    }

    fn read_object(&self, index: usize, depth: usize) -> Result<PlistValue, String> {
        if depth > MAX_NESTING_DEPTH {
            return Err("bplist00 exceeds maximum nesting depth".to_string());
        }
        let ops = self.remaining_ops.get();
        if ops == 0 {
            return Err("bplist00 exceeds maximum object expansion budget".to_string());
        }
        self.remaining_ops.set(ops - 1);
        let off = *self
            .offsets
            .get(index)
            .ok_or_else(|| "bplist00 object index out of range".to_string())?;
        let marker = *self
            .bytes
            .get(off)
            .ok_or_else(|| "bplist00 marker out of range".to_string())?;
        let kind = marker & 0xF0;
        let low = marker & 0x0F;

        match kind {
            0x00 => match low {
                0x00 | 0x0F => Ok(PlistValue::Null),
                0x08 => Ok(PlistValue::Bool(false)),
                0x09 => Ok(PlistValue::Bool(true)),
                _ => Ok(PlistValue::Null),
            },
            0x10 => {
                let width = 1usize
                    .checked_shl(u32::from(low))
                    .ok_or_else(|| "bplist00 int width overflow".to_string())?;
                let end = off
                    .checked_add(1)
                    .and_then(|s| s.checked_add(width))
                    .ok_or_else(|| "bplist00 int bounds overflow".to_string())?;
                let slice = self
                    .bytes
                    .get(off + 1..end)
                    .ok_or_else(|| "bplist00 int out of range".to_string())?;
                let val = read_be_i64(slice)?;
                Ok(PlistValue::Integer(val))
            }
            0x20 => {
                let width = 1usize
                    .checked_shl(u32::from(low))
                    .ok_or_else(|| "bplist00 real width overflow".to_string())?;
                let end = off
                    .checked_add(1)
                    .and_then(|s| s.checked_add(width))
                    .ok_or_else(|| "bplist00 real bounds overflow".to_string())?;
                let slice = self
                    .bytes
                    .get(off + 1..end)
                    .ok_or_else(|| "bplist00 real out of range".to_string())?;
                let val = match width {
                    4 => f64::from(f32::from_be_bytes(slice.try_into().map_err(|_| "real4")?)),
                    8 => f64::from_be_bytes(slice.try_into().map_err(|_| "real8")?),
                    _ => return Err("unsupported bplist00 real width".to_string()),
                };
                Ok(PlistValue::Real(val))
            }
            0x30 => Ok(PlistValue::Null), // date
            0x40 => {
                let (len, start) = self.read_count(off + 1, low)?;
                let end = start
                    .checked_add(len)
                    .filter(|&e| e <= self.offset_table_offset)
                    .ok_or_else(|| "bplist00 data out of range".to_string())?;
                self.charge(len)?;
                Ok(PlistValue::Data(self.bytes[start..end].to_vec()))
            }
            0x50 => {
                let (len, start) = self.read_count(off + 1, low)?;
                let end = start
                    .checked_add(len)
                    .filter(|&e| e <= self.offset_table_offset)
                    .ok_or_else(|| "bplist00 ASCII string out of range".to_string())?;
                self.charge(len)?;
                let s = std::str::from_utf8(&self.bytes[start..end])
                    .map_err(|_| "bplist00 ASCII string is not valid UTF-8".to_string())?;
                Ok(PlistValue::String(s.to_owned()))
            }
            0x60 => {
                let (char_count, start) = self.read_count(off + 1, low)?;
                let byte_len = char_count
                    .checked_mul(2)
                    .ok_or_else(|| "bplist00 utf16 length overflow".to_string())?;
                let end = start
                    .checked_add(byte_len)
                    .filter(|&e| e <= self.offset_table_offset)
                    .ok_or_else(|| "bplist00 utf16 string out of range".to_string())?;
                // One UTF-16 code unit expands to at most three UTF-8 bytes.
                self.charge(char_count * 3)?;
                let units: Vec<u16> = self.bytes[start..end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                let s = String::from_utf16(&units)
                    .map_err(|_| "bplist00 UTF-16 string is invalid".to_string())?;
                Ok(PlistValue::String(s))
            }
            0x80 => Ok(PlistValue::Null), // CF$UID
            0xA0 | 0xC0 => {
                let (count, start) = self.read_count(off + 1, low)?;
                let byte_len = count
                    .checked_mul(self.object_ref_size)
                    .ok_or_else(|| "bplist00 array overflow".to_string())?;
                let _end = start
                    .checked_add(byte_len)
                    .filter(|&e| e <= self.offset_table_offset)
                    .ok_or_else(|| "bplist00 array out of range".to_string())?;
                if count > self.remaining_ops.get() {
                    return Err("bplist00 exceeds object expansion budget".into());
                }
                self.charge(count * std::mem::size_of::<PlistValue>())?;
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    let rs = start + i * self.object_ref_size;
                    let idx = read_be_usize(&self.bytes[rs..rs + self.object_ref_size])?;
                    out.push(self.read_object(idx, depth + 1)?);
                }
                Ok(PlistValue::Array(out))
            }
            0xD0 => {
                let (count, start) = self.read_count(off + 1, low)?;
                let pair_bytes = count
                    .checked_mul(2)
                    .and_then(|n| n.checked_mul(self.object_ref_size))
                    .ok_or_else(|| "bplist00 dict overflow".to_string())?;
                let _end = start
                    .checked_add(pair_bytes)
                    .filter(|&e| e <= self.offset_table_offset)
                    .ok_or_else(|| "bplist00 dict out of range".to_string())?;
                let vals_start = start + count * self.object_ref_size;
                let mut map = BTreeMap::new();
                for i in 0..count {
                    let ks = start + i * self.object_ref_size;
                    let vs = vals_start + i * self.object_ref_size;
                    let k_idx = read_be_usize(&self.bytes[ks..ks + self.object_ref_size])?;
                    let v_idx = read_be_usize(&self.bytes[vs..vs + self.object_ref_size])?;
                    let key_val = self.read_object(k_idx, depth + 1)?;
                    let PlistValue::String(key) = key_val else {
                        return Err("bplist00 dict key is not a string".to_string());
                    };
                    let val = self.read_object(v_idx, depth + 1)?;
                    map.insert(key, val);
                }
                Ok(PlistValue::Dict(map))
            }
            _ => Err(format!("unsupported bplist00 marker 0x{marker:02x}")),
        }
    }

    fn read_count(&self, pos: usize, low: u8) -> Result<(usize, usize), String> {
        if low != 0x0F {
            return Ok((usize::from(low), pos));
        }
        let int_marker = *self
            .bytes
            .get(pos)
            .ok_or_else(|| "bplist00 count marker out of range".to_string())?;
        if (int_marker & 0xF0) != 0x10 {
            return Err("bplist00 extended count is not an integer".to_string());
        }
        let width = 1usize
            .checked_shl(u32::from(int_marker & 0x0F))
            .ok_or_else(|| "bplist00 count width overflow".to_string())?;
        let end = pos
            .checked_add(1)
            .and_then(|s| s.checked_add(width))
            .ok_or_else(|| "bplist00 count bounds overflow".to_string())?;
        let slice = self
            .bytes
            .get(pos + 1..end)
            .ok_or_else(|| "bplist00 count out of range".to_string())?;
        let count = read_be_usize(slice)?;
        Ok((count, end))
    }
}

pub(super) fn read_be_usize(slice: &[u8]) -> Result<usize, String> {
    if slice.is_empty() || slice.len() > 8 {
        return Err("integer width out of bounds".to_string());
    }
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | u64::from(b);
    }
    usize::try_from(val).map_err(|_| "integer overflows usize".to_string())
}

pub(super) fn read_be_i64(slice: &[u8]) -> Result<i64, String> {
    if slice.len() == 16 {
        let raw = i128::from_be_bytes(slice.try_into().map_err(|_| "int16")?);
        return i64::try_from(raw)
            .map_err(|_| "bplist00 16-byte integer overflows i64".to_string());
    }
    if slice.is_empty() || slice.len() > 8 {
        return Err("integer width out of bounds".to_string());
    }
    let mut val = 0u64;
    for &b in slice {
        val = (val << 8) | u64::from(b);
    }
    Ok(val as i64)
}
