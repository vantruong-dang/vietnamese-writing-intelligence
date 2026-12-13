//! Parser `.vsm` v1: header 64 B, vocab/feature section, tensor directory.
//!
//! Toàn bộ trọng số được mượn trực tiếp từ `&[u8]` của file; không copy.

use std::collections::HashMap;

use crate::crc32::crc32;

pub const MAGIC: &[u8; 4] = b"VSM1";
pub const FORMAT_VERSION: u16 = 1;
pub const ARCH_ID: u16 = 1;
pub const HEADER_SIZE: usize = 64;
pub const ALIGN: usize = 16;

#[derive(Debug, Clone)]
pub struct Header {
    pub format_version: u16,
    pub arch_id: u16,
    pub vocab_size: u32,
    pub checksum: u32,
    pub d_emb: usize,
    pub d_model: usize,
    pub n_layers: usize,
    pub n_heads: usize,
    pub d_ff: usize,
    pub max_seq_len: usize,
    pub n_onsets: usize,
    pub n_rimes: usize,
    pub n_tones: usize,
    pub n_shape_flags: usize,
    pub default_tau: f32,
    pub default_margin: f32,
    pub logit_scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct TensorDesc {
    pub dtype: u8, // 0 = F32, 1 = I8
    pub ndim: u8,
    pub shape: [usize; 4],
    pub scale: f32,
    pub offset: usize,
    pub len: usize,
}

impl TensorDesc {
    pub fn rows(&self) -> usize {
        self.shape[0]
    }

    pub fn cols(&self) -> usize {
        self.shape[1]
    }
}

pub struct VsmFile<'a> {
    pub bytes: &'a [u8],
    pub header: Header,
    pub vocab: Vec<String>,
    pub onsets: Vec<String>,
    pub rimes: Vec<String>,
    pub tones: Vec<u32>,
    pub tensors: HashMap<String, TensorDesc>,
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn f32_at(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(u32_at(bytes, offset))
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(raw)
}

fn read_string(bytes: &[u8], cursor: &mut usize) -> Result<String, String> {
    if *cursor + 2 > bytes.len() {
        return Err("vocab/feature: thiếu length".into());
    }
    let len = u16_at(bytes, *cursor) as usize;
    *cursor += 2;
    if *cursor + len > bytes.len() {
        return Err("vocab/feature: chuỗi vượt biên".into());
    }
    let text = std::str::from_utf8(&bytes[*cursor..*cursor + len])
        .map_err(|err| format!("vocab/feature: UTF-8 lỗi: {err}"))?
        .to_string();
    *cursor += len;
    Ok(text)
}

impl<'a> VsmFile<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        if bytes.len() < HEADER_SIZE {
            return Err("file ngắn hơn header 64 B".into());
        }
        if &bytes[0..4] != MAGIC {
            return Err("magic không phải VSM1".into());
        }
        let format_version = u16_at(bytes, 4);
        let arch_id = u16_at(bytes, 6);
        if format_version != FORMAT_VERSION {
            return Err(format!("format_version {format_version} không hỗ trợ"));
        }
        if arch_id != ARCH_ID {
            return Err(format!("arch_id {arch_id} không hỗ trợ"));
        }
        let checksum = u32_at(bytes, 12);
        let actual = crc32(&bytes[HEADER_SIZE..]);
        if actual != checksum {
            return Err(format!(
                "CRC32 lệch: header 0x{checksum:08x}, thực tế 0x{actual:08x}"
            ));
        }
        if bytes[48..64].iter().any(|&byte| byte != 0) {
            return Err("reserved header phải bằng 0".into());
        }

        let header = Header {
            format_version,
            arch_id,
            vocab_size: u32_at(bytes, 8),
            checksum,
            d_emb: u16_at(bytes, 16) as usize,
            d_model: u16_at(bytes, 18) as usize,
            n_layers: u16_at(bytes, 20) as usize,
            n_heads: u16_at(bytes, 22) as usize,
            d_ff: u16_at(bytes, 24) as usize,
            max_seq_len: u16_at(bytes, 26) as usize,
            n_onsets: u16_at(bytes, 28) as usize,
            n_rimes: u16_at(bytes, 30) as usize,
            n_tones: u16_at(bytes, 32) as usize,
            n_shape_flags: u16_at(bytes, 34) as usize,
            default_tau: f32_at(bytes, 36),
            default_margin: f32_at(bytes, 40),
            logit_scale: f32_at(bytes, 44),
        };

        let mut cursor = HEADER_SIZE;
        let vocab_count = u32_at(bytes, cursor) as usize;
        cursor += 4;
        if vocab_count != header.vocab_size as usize {
            return Err("vocab count khác header".into());
        }
        let mut vocab = Vec::with_capacity(vocab_count);
        for _ in 0..vocab_count {
            vocab.push(read_string(bytes, &mut cursor)?);
        }

        let n_onsets = u16_at(bytes, cursor) as usize;
        cursor += 2;
        if n_onsets != header.n_onsets {
            return Err("n_onsets khác header".into());
        }
        let mut onsets = Vec::with_capacity(n_onsets);
        for _ in 0..n_onsets {
            onsets.push(read_string(bytes, &mut cursor)?);
        }

        let n_rimes = u16_at(bytes, cursor) as usize;
        cursor += 2;
        if n_rimes != header.n_rimes {
            return Err("n_rimes khác header".into());
        }
        let mut rimes = Vec::with_capacity(n_rimes);
        for _ in 0..n_rimes {
            rimes.push(read_string(bytes, &mut cursor)?);
        }

        let n_tones = u16_at(bytes, cursor) as usize;
        cursor += 2;
        if n_tones != header.n_tones {
            return Err("n_tones khác header".into());
        }
        let mut tones = Vec::with_capacity(n_tones);
        for _ in 0..n_tones {
            tones.push(u32_at(bytes, cursor));
            cursor += 4;
        }

        let tensor_count = u32_at(bytes, cursor) as usize;
        cursor += 4;
        let mut tensors = HashMap::with_capacity(tensor_count);
        for _ in 0..tensor_count {
            let name = read_string(bytes, &mut cursor)?;
            if cursor + 2 > bytes.len() {
                return Err("tensor descriptor cụt".into());
            }
            let dtype = bytes[cursor];
            let ndim = bytes[cursor + 1];
            cursor += 2;
            if ndim > 4 {
                return Err("ndim > 4".into());
            }
            let mut shape = [0usize; 4];
            for slot in shape.iter_mut().take(ndim as usize) {
                *slot = u32_at(bytes, cursor) as usize;
                cursor += 4;
            }
            let scale = f32_at(bytes, cursor);
            cursor += 4;
            let _zero_point = u32_at(bytes, cursor) as i32;
            cursor += 4;
            let offset = u64_at(bytes, cursor) as usize;
            cursor += 8;
            let len = u64_at(bytes, cursor) as usize;
            cursor += 8;
            if !offset.is_multiple_of(ALIGN) {
                return Err(format!("tensor {name}: offset không align 16"));
            }
            if offset + len > bytes.len() {
                return Err(format!("tensor {name}: vượt biên file"));
            }
            tensors.insert(
                name,
                TensorDesc {
                    dtype,
                    ndim,
                    shape,
                    scale,
                    offset,
                    len,
                },
            );
        }

        Ok(Self {
            bytes,
            header,
            vocab,
            onsets,
            rimes,
            tones,
            tensors,
        })
    }

    pub fn desc(&self, name: &str) -> &TensorDesc {
        self.tensors
            .get(name)
            .unwrap_or_else(|| panic!("thiếu tensor {name}"))
    }

    pub fn raw(&self, name: &str) -> &'a [u8] {
        let desc = self.desc(name);
        let bytes = self.bytes;
        &bytes[desc.offset..desc.offset + desc.len]
    }

    /// `i8` view trên vùng byte đã align 1.
    pub fn i8s(&self, name: &str) -> &'a [i8] {
        let raw = self.raw(name);
        // SAFETY: i8 có alignment 1; raw trỏ vào buffer sống theo 'a.
        unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const i8, raw.len()) }
    }

    /// `f32` view; mọi tensor F32 đều bắt đầu ở offset align 16.
    pub fn f32s(&self, name: &str) -> &'a [f32] {
        let raw = self.raw(name);
        assert!(raw.len().is_multiple_of(4), "tensor {name} không chia hết 4 byte");
        // SAFETY: offset align 16 => align 4; độ dài đã kiểm tra; buffer sống theo 'a.
        unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const f32, raw.len() / 4) }
    }
}
