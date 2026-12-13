//! Forward scalar cho `arch_id = 1` (PlainTransformer + CandidateScorer).
//!
//! Zero-copy: trọng số là view trên byte của file. Scratch buffer được cấp
//! phát một lần và tái sử dụng cho mọi câu (không allocation trong forward).

use std::collections::HashMap;

use crate::features::{FeatureScratch, TokenFeatures, extract};
use crate::format::VsmFile;

#[derive(Clone, Copy)]
enum Storage<'a> {
    I8 { q: &'a [i8], scales: &'a [f32] },
    F32(&'a [f32]),
}

#[derive(Clone, Copy)]
struct Mat<'a> {
    data: Storage<'a>,
    rows: usize,
    cols: usize,
}

#[derive(Clone, Copy)]
struct Dense<'a> {
    w: Mat<'a>,
    bias: Option<&'a [f32]>,
}

struct Block<'a> {
    norm1: &'a [f32],
    qkv: Mat<'a>,
    out: Mat<'a>,
    norm2: &'a [f32],
    w1: Mat<'a>,
    w2: Mat<'a>,
}

pub struct VsmModel<'a> {
    file: VsmFile<'a>,
    vocab_index: HashMap<String, usize>,
    token: Mat<'a>,
    onset: Mat<'a>,
    tone: Mat<'a>,
    rime_char: Mat<'a>,
    rime_proj: Dense<'a>,
    shape_proj: Dense<'a>,
    emb_norm_w: &'a [f32],
    emb_norm_b: &'a [f32],
    proj: Dense<'a>,
    blocks: Vec<Block<'a>>,
    tagger: Dense<'a>,
    cand_hidden_norm: &'a [f32],
    cand_emb_norm: &'a [f32],
    logit_scale: f32,
    rope_cos: Vec<f32>,
    rope_sin: Vec<f32>,
}

pub struct Scratch {
    pub features: Vec<TokenFeatures>,
    pub feat: FeatureScratch,
    emb: Vec<f32>,
    x: Vec<f32>,
    norm: Vec<f32>,
    qkv: Vec<f32>,
    context: Vec<f32>,
    proj_out: Vec<f32>,
    ff: Vec<f32>,
    gated: Vec<f32>,
    attn: Vec<f32>,
    pub logits: Vec<f32>,
    tmp_rime: Vec<f32>,
    tmp_emb: Vec<f32>,
    tmp_hidden: Vec<f32>,
    tmp_cand: Vec<f32>,
    xt4: Vec<f32>,
}

impl Scratch {
    pub fn new(max_len: usize, d_emb: usize, d_model: usize, d_ff: usize) -> Self {
        Self {
            features: vec![TokenFeatures::default(); max_len],
            feat: FeatureScratch::new(),
            emb: vec![0.0; max_len * d_emb],
            x: vec![0.0; max_len * d_model],
            norm: vec![0.0; max_len * d_model],
            qkv: vec![0.0; max_len * 3 * d_model],
            context: vec![0.0; max_len * d_model],
            proj_out: vec![0.0; max_len * d_model],
            ff: vec![0.0; max_len * d_ff * 2],
            gated: vec![0.0; max_len * d_ff],
            attn: vec![0.0; max_len],
            logits: vec![0.0; max_len * 3],
            tmp_rime: vec![0.0; d_emb / 4],
            tmp_emb: vec![0.0; d_emb],
            tmp_hidden: vec![0.0; d_model],
            tmp_cand: vec![0.0; d_model],
            xt4: vec![0.0; 4 * d_emb.max(d_model).max(d_ff)],
        }
    }
}

fn mat_from<'a>(file: &VsmFile<'a>, name: &str) -> Mat<'a> {
    let desc = file.desc(name);
    let data = if desc.dtype == 1 {
        Storage::I8 {
            q: file.i8s(name),
            scales: file.f32s(&format!("{name}.scales")),
        }
    } else {
        Storage::F32(file.f32s(name))
    };
    Mat {
        data,
        rows: desc.rows(),
        cols: desc.cols(),
    }
}

fn dense<'a>(file: &VsmFile<'a>, name: &str) -> Dense<'a> {
    let w = mat_from(file, name);
    let base = name.strip_suffix(".weight").unwrap_or(name);
    let bias_name = format!("{base}.bias");
    let bias = file.tensors.get(&bias_name).map(|_| file.f32s(&bias_name));
    Dense { w, bias }
}

fn build_rope(max_len: usize, head_dim: usize) -> (Vec<f32>, Vec<f32>) {
    let half = head_dim / 2;
    let inv_freq: Vec<f32> = (0..half)
        .map(|j| 1.0 / 10_000f32.powf((2 * j) as f32 / head_dim as f32))
        .collect();
    let mut cos = vec![0.0f32; max_len * head_dim];
    let mut sin = vec![0.0f32; max_len * head_dim];
    for t in 0..max_len {
        for j in 0..half {
            let angle = t as f32 * inv_freq[j];
            let (c, s) = (angle.cos(), angle.sin());
            cos[t * head_dim + j] = c;
            cos[t * head_dim + half + j] = c;
            sin[t * head_dim + j] = s;
            sin[t * head_dim + half + j] = s;
        }
    }
    (cos, sin)
}

#[inline]
fn linear(x: &[f32], layer: &Dense, out: &mut [f32]) {
    let w = &layer.w;
    for o in 0..w.rows {
        let mut acc = 0.0f32;
        match w.data {
            Storage::I8 { q, scales } => {
                let row = &q[o * w.cols..(o + 1) * w.cols];
                for i in 0..w.cols {
                    acc += x[i] * row[i] as f32;
                }
                acc *= scales[o];
            }
            Storage::F32(data) => {
                let row = &data[o * w.cols..(o + 1) * w.cols];
                for i in 0..w.cols {
                    acc += x[i] * row[i];
                }
            }
        }
        out[o] = acc + layer.bias.map(|b| b[o]).unwrap_or(0.0);
    }
}

#[inline]
fn linear_no_bias(x: &[f32], w: &Mat, out: &mut [f32]) {
    for o in 0..w.rows {
        let mut acc = 0.0f32;
        match w.data {
            Storage::I8 { q, scales } => {
                let row = &q[o * w.cols..(o + 1) * w.cols];
                for i in 0..w.cols {
                    acc += x[i] * row[i] as f32;
                }
                acc *= scales[o];
            }
            Storage::F32(data) => {
                let row = &data[o * w.cols..(o + 1) * w.cols];
                for i in 0..w.cols {
                    acc += x[i] * row[i];
                }
            }
        }
        out[o] = acc;
    }
}

#[inline]
fn add_row(mat: &Mat, row: usize, out: &mut [f32]) {
    match mat.data {
        Storage::I8 { q, scales } => {
            let values = &q[row * mat.cols..(row + 1) * mat.cols];
            let scale = scales[row];
            for i in 0..mat.cols {
                out[i] += values[i] as f32 * scale;
            }
        }
        Storage::F32(data) => {
            let values = &data[row * mat.cols..(row + 1) * mat.cols];
            for i in 0..mat.cols {
                out[i] += values[i];
            }
        }
    }
}

#[inline]
fn dot4_i8(row: &[i8], xt: &[f32], out: &mut [f32; 4]) {
    #[cfg(target_arch = "wasm32")]
    {
        dot4_i8_wasm(row, xt, out);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        out.fill(0.0);
        for (i, &weight) in row.iter().enumerate() {
            let w = weight as f32;
            out[0] += xt[i * 4] * w;
            out[1] += xt[i * 4 + 1] * w;
            out[2] += xt[i * 4 + 2] * w;
            out[3] += xt[i * 4 + 3] * w;
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn dot4_i8_wasm(row: &[i8], xt: &[f32], out: &mut [f32; 4]) {
    use core::arch::wasm32::*;
    // SAFETY: crate wasm32 được build với +simd128; xt có 4*row.len() phần tử.
    unsafe {
        let mut acc = f32x4_splat(0.0);
        for i in 0..row.len() {
            let x = v128_load(xt.as_ptr().add(i * 4) as *const v128);
            let w = f32x4_splat(row[i] as f32);
            acc = f32x4_add(acc, f32x4_mul(x, w));
        }
        v128_store(out.as_mut_ptr() as *mut v128, acc);
    }
}

#[inline]
fn dot4_f32(row: &[f32], xt: &[f32], out: &mut [f32; 4]) {
    #[cfg(target_arch = "wasm32")]
    {
        dot4_f32_wasm(row, xt, out);
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        out.fill(0.0);
        for (i, &w) in row.iter().enumerate() {
            out[0] += xt[i * 4] * w;
            out[1] += xt[i * 4 + 1] * w;
            out[2] += xt[i * 4 + 2] * w;
            out[3] += xt[i * 4 + 3] * w;
        }
    }
}

#[cfg(target_arch = "wasm32")]
#[inline]
fn dot4_f32_wasm(row: &[f32], xt: &[f32], out: &mut [f32; 4]) {
    use core::arch::wasm32::*;
    // SAFETY: crate wasm32 được build với +simd128; xt có 4*row.len() phần tử.
    unsafe {
        let mut acc = f32x4_splat(0.0);
        for i in 0..row.len() {
            let x = v128_load(xt.as_ptr().add(i * 4) as *const v128);
            let w = f32x4_splat(row[i]);
            acc = f32x4_add(acc, f32x4_mul(x, w));
        }
        v128_store(out.as_mut_ptr() as *mut v128, acc);
    }
}

#[inline]
fn linear4(x: &[f32], layer: &Dense, xt: &mut [f32], out: &mut [f32]) {
    let w = &layer.w;
    let (rows, cols) = (w.rows, w.cols);
    for t in 0..4 {
        for i in 0..cols {
            xt[i * 4 + t] = x[t * cols + i];
        }
    }
    let mut acc = [0.0f32; 4];
    for o in 0..rows {
        match w.data {
            Storage::I8 { q, scales } => {
                let row = &q[o * cols..(o + 1) * cols];
                dot4_i8(row, &xt[..cols * 4], &mut acc);
                let scale = scales[o];
                for value in acc.iter_mut() {
                    *value *= scale;
                }
            }
            Storage::F32(data) => {
                let row = &data[o * cols..(o + 1) * cols];
                dot4_f32(row, &xt[..cols * 4], &mut acc);
            }
        }
        let bias = layer.bias.map(|b| b[o]).unwrap_or(0.0);
        for t in 0..4 {
            out[t * rows + o] = acc[t] + bias;
        }
    }
}

#[inline]
fn linear4_no_bias(x: &[f32], w: &Mat, xt: &mut [f32], out: &mut [f32]) {
    let (rows, cols) = (w.rows, w.cols);
    for t in 0..4 {
        for i in 0..cols {
            xt[i * 4 + t] = x[t * cols + i];
        }
    }
    let mut acc = [0.0f32; 4];
    for o in 0..rows {
        match w.data {
            Storage::I8 { q, scales } => {
                let row = &q[o * cols..(o + 1) * cols];
                dot4_i8(row, &xt[..cols * 4], &mut acc);
                let scale = scales[o];
                for value in acc.iter_mut() {
                    *value *= scale;
                }
            }
            Storage::F32(data) => {
                let row = &data[o * cols..(o + 1) * cols];
                dot4_f32(row, &xt[..cols * 4], &mut acc);
            }
        }
        for t in 0..4 {
            out[t * rows + o] = acc[t];
        }
    }
}

#[inline]
fn rms_norm(x: &[f32], weight: &[f32], out: &mut [f32], eps: f32) {
    let mut mean = 0.0f32;
    for value in x {
        mean += value * value;
    }
    mean /= x.len() as f32;
    let inv = 1.0 / (mean + eps).sqrt();
    for i in 0..x.len() {
        out[i] = weight[i] * x[i] * inv;
    }
}

#[inline]
fn layer_norm_inplace(x: &mut [f32], weight: &[f32], bias: &[f32], eps: f32) {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + eps).sqrt();
    for i in 0..x.len() {
        x[i] = (x[i] - mean) * inv * weight[i] + bias[i];
    }
}

#[inline]
fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}

impl<'a> VsmModel<'a> {
    pub fn load(bytes: &'a [u8]) -> Result<Self, String> {
        let file = VsmFile::parse(bytes)?;
        let vocab_index = file
            .vocab
            .iter()
            .enumerate()
            .map(|(idx, token)| (token.clone(), idx))
            .collect();
        let blocks = (0..file.header.n_layers)
            .map(|idx| Block {
                norm1: file.f32s(&format!("blocks.{idx}.norm1.weight")),
                qkv: mat_from(&file, &format!("blocks.{idx}.attn.qkv.base.weight")),
                out: mat_from(&file, &format!("blocks.{idx}.attn.out.base.weight")),
                norm2: file.f32s(&format!("blocks.{idx}.norm2.weight")),
                w1: mat_from(&file, &format!("blocks.{idx}.w1.base.weight")),
                w2: mat_from(&file, &format!("blocks.{idx}.w2.base.weight")),
            })
            .collect();
        let head_dim = file.header.d_model / file.header.n_heads;
        let (rope_cos, rope_sin) = build_rope(file.header.max_seq_len, head_dim);
        let logit_scale = file.f32s("logit_scale")[0];
        Ok(Self {
            token: mat_from(&file, "embedding.token.weight"),
            onset: mat_from(&file, "embedding.onset.weight"),
            tone: mat_from(&file, "embedding.tone.weight"),
            rime_char: mat_from(&file, "embedding.rime_char.weight"),
            rime_proj: dense(&file, "embedding.rime_proj.weight"),
            shape_proj: dense(&file, "embedding.shape.weight"),
            emb_norm_w: file.f32s("embedding.norm.weight"),
            emb_norm_b: file.f32s("embedding.norm.bias"),
            proj: dense(&file, "proj.weight"),
            blocks,
            tagger: dense(&file, "tagger.weight"),
            cand_hidden_norm: file.f32s("cand_hidden_norm.weight"),
            cand_emb_norm: file.f32s("cand_emb_norm.weight"),
            logit_scale,
            rope_cos,
            rope_sin,
            vocab_index,
            file,
        })
    }

    pub fn header(&self) -> &crate::format::Header {
        &self.file.header
    }

    pub fn vocab(&self) -> &[String] {
        &self.file.vocab
    }

    fn embed_token(
        &self,
        feat: &TokenFeatures,
        out: &mut [f32],
        tmp_rime: &mut [f32],
        tmp_emb: &mut [f32],
    ) {
        out.fill(0.0);
        add_row(&self.token, feat.token_id, out);
        add_row(&self.onset, feat.onset_id, out);
        add_row(&self.tone, feat.tone as usize, out);

        tmp_rime.fill(0.0);
        let mut count = 0usize;
        for &id in feat.rime.iter().filter(|&&id| id != 0) {
            add_row(&self.rime_char, id as usize, tmp_rime);
            count += 1;
        }
        if count > 0 {
            for value in tmp_rime.iter_mut() {
                *value /= count as f32;
            }
        }
        linear(tmp_rime, &self.rime_proj, tmp_emb);
        for i in 0..out.len() {
            out[i] += tmp_emb[i];
        }
        linear(&feat.shape, &self.shape_proj, tmp_emb);
        for i in 0..out.len() {
            out[i] += tmp_emb[i];
        }
        layer_norm_inplace(out, self.emb_norm_w, self.emb_norm_b, 1e-5);
    }

    #[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
    fn attention_into(&self, t_len: usize, qkv: &mut [f32], attn: &mut [f32], context: &mut [f32]) {
        let d_model = self.file.header.d_model;
        let n_heads = self.file.header.n_heads;
        let head_dim = d_model / n_heads;
        let half = head_dim / 2;

        for t in 0..t_len {
            for head in 0..n_heads {
                let base = t * 3 * d_model + head * head_dim;
                for j in 0..half {
                    let cos = self.rope_cos[t * head_dim + j];
                    let sin = self.rope_sin[t * head_dim + j];
                    let q1 = qkv[base + j];
                    let q2 = qkv[base + half + j];
                    qkv[base + j] = q1 * cos - q2 * sin;
                    qkv[base + half + j] = q2 * cos + q1 * sin;
                    let k_base = base + d_model;
                    let k1 = qkv[k_base + j];
                    let k2 = qkv[k_base + half + j];
                    qkv[k_base + j] = k1 * cos - k2 * sin;
                    qkv[k_base + half + j] = k2 * cos + k1 * sin;
                }
            }
        }

        let scale = 1.0 / (head_dim as f32).sqrt();
        for head in 0..n_heads {
            for t in 0..t_len {
                let q_base = t * 3 * d_model + head * head_dim;
                let mut max_score = f32::NEG_INFINITY;
                for j in 0..t_len {
                    let k_base = j * 3 * d_model + d_model + head * head_dim;
                    let mut dot = 0.0f32;
                    for k in 0..head_dim {
                        dot += qkv[q_base + k] * qkv[k_base + k];
                    }
                    let score = dot * scale;
                    attn[j] = score;
                    if score > max_score {
                        max_score = score;
                    }
                }
                let mut sum = 0.0f32;
                for j in 0..t_len {
                    let value = (attn[j] - max_score).exp();
                    attn[j] = value;
                    sum += value;
                }
                let inv = 1.0 / sum;
                for j in 0..t_len {
                    attn[j] *= inv;
                }
                let c_base = t * d_model + head * head_dim;
                for k in 0..head_dim {
                    let mut acc = 0.0f32;
                    for j in 0..t_len {
                        acc += attn[j] * qkv[j * 3 * d_model + 2 * d_model + head * head_dim + k];
                    }
                    context[c_base + k] = acc;
                }
            }
        }
    }

    pub fn forward(&self, tokens: &[&str], scratch: &mut Scratch) -> Result<usize, String> {
        let t_len = tokens.len();
        let d_model = self.file.header.d_model;
        let d_emb = self.file.header.d_emb;
        let d_ff = self.file.header.d_ff;
        if t_len == 0 || t_len > self.file.header.max_seq_len {
            return Err(format!("số token {t_len} ngoài [1, max_seq_len]"));
        }

        let Scratch {
            features,
            feat,
            emb,
            x,
            norm,
            qkv,
            context,
            proj_out,
            ff,
            gated,
            attn,
            logits,
            tmp_rime,
            tmp_emb,
            xt4,
            ..
        } = scratch;

        for i in 0..t_len {
            features[i] = extract(
                tokens[i],
                &self.vocab_index,
                &self.file.onsets,
                &self.file.rimes,
                feat,
            );
        }

        for i in 0..t_len {
            let token = features[i];
            self.embed_token(
                &token,
                &mut emb[i * d_emb..(i + 1) * d_emb],
                tmp_rime,
                tmp_emb,
            );
        }
        let mut t0 = 0;
        while t0 + 4 <= t_len {
            linear4(
                &emb[t0 * d_emb..(t0 + 4) * d_emb],
                &self.proj,
                xt4,
                &mut x[t0 * d_model..(t0 + 4) * d_model],
            );
            t0 += 4;
        }
        while t0 < t_len {
            linear(
                &emb[t0 * d_emb..(t0 + 1) * d_emb],
                &self.proj,
                &mut x[t0 * d_model..(t0 + 1) * d_model],
            );
            t0 += 1;
        }

        for block in &self.blocks {
            for t in 0..t_len {
                rms_norm(
                    &x[t * d_model..(t + 1) * d_model],
                    block.norm1,
                    &mut norm[t * d_model..(t + 1) * d_model],
                    1e-6,
                );
            }
            let mut t0 = 0;
            while t0 + 4 <= t_len {
                linear4_no_bias(
                    &norm[t0 * d_model..(t0 + 4) * d_model],
                    &block.qkv,
                    xt4,
                    &mut qkv[t0 * 3 * d_model..(t0 + 4) * 3 * d_model],
                );
                t0 += 4;
            }
            while t0 < t_len {
                linear_no_bias(
                    &norm[t0 * d_model..(t0 + 1) * d_model],
                    &block.qkv,
                    &mut qkv[t0 * 3 * d_model..(t0 + 1) * 3 * d_model],
                );
                t0 += 1;
            }
            self.attention_into(t_len, qkv, attn, context);
            let mut t0 = 0;
            while t0 + 4 <= t_len {
                linear4_no_bias(
                    &context[t0 * d_model..(t0 + 4) * d_model],
                    &block.out,
                    xt4,
                    &mut proj_out[t0 * d_model..(t0 + 4) * d_model],
                );
                for t in t0..t0 + 4 {
                    for j in 0..d_model {
                        x[t * d_model + j] += proj_out[t * d_model + j];
                    }
                }
                t0 += 4;
            }
            while t0 < t_len {
                linear_no_bias(
                    &context[t0 * d_model..(t0 + 1) * d_model],
                    &block.out,
                    &mut proj_out[t0 * d_model..(t0 + 1) * d_model],
                );
                for j in 0..d_model {
                    x[t0 * d_model + j] += proj_out[t0 * d_model + j];
                }
                t0 += 1;
            }

            for t in 0..t_len {
                rms_norm(
                    &x[t * d_model..(t + 1) * d_model],
                    block.norm2,
                    &mut norm[t * d_model..(t + 1) * d_model],
                    1e-6,
                );
            }
            let mut t0 = 0;
            while t0 + 4 <= t_len {
                linear4_no_bias(
                    &norm[t0 * d_model..(t0 + 4) * d_model],
                    &block.w1,
                    xt4,
                    &mut ff[t0 * 2 * d_ff..(t0 + 4) * 2 * d_ff],
                );
                t0 += 4;
            }
            while t0 < t_len {
                linear_no_bias(
                    &norm[t0 * d_model..(t0 + 1) * d_model],
                    &block.w1,
                    &mut ff[t0 * 2 * d_ff..(t0 + 1) * 2 * d_ff],
                );
                t0 += 1;
            }
            for t in 0..t_len {
                for j in 0..d_ff {
                    gated[t * d_ff + j] = silu(ff[t * 2 * d_ff + j]) * ff[t * 2 * d_ff + d_ff + j];
                }
            }
            let mut t0 = 0;
            while t0 + 4 <= t_len {
                linear4_no_bias(
                    &gated[t0 * d_ff..(t0 + 4) * d_ff],
                    &block.w2,
                    xt4,
                    &mut proj_out[t0 * d_model..(t0 + 4) * d_model],
                );
                for t in t0..t0 + 4 {
                    for j in 0..d_model {
                        x[t * d_model + j] += proj_out[t * d_model + j];
                    }
                }
                t0 += 4;
            }
            while t0 < t_len {
                linear_no_bias(
                    &gated[t0 * d_ff..(t0 + 1) * d_ff],
                    &block.w2,
                    &mut proj_out[t0 * d_model..(t0 + 1) * d_model],
                );
                for j in 0..d_model {
                    x[t0 * d_model + j] += proj_out[t0 * d_model + j];
                }
                t0 += 1;
            }
        }

        for t in 0..t_len {
            linear(
                &x[t * d_model..(t + 1) * d_model],
                &self.tagger,
                &mut logits[t * 3..(t + 1) * 3],
            );
        }
        Ok(t_len)
    }

    pub fn hidden<'b>(&self, scratch: &'b Scratch, position: usize) -> &'b [f32] {
        let d_model = self.file.header.d_model;
        &scratch.x[position * d_model..(position + 1) * d_model]
    }

    pub fn score_candidates(
        &self,
        hidden: &[f32],
        candidates: &[&str],
        scratch: &mut Scratch,
        out: &mut [f32],
    ) {
        let d_model = self.file.header.d_model;
        let d_emb = self.file.header.d_emb;
        let Scratch {
            feat,
            emb,
            proj_out,
            tmp_hidden,
            tmp_cand,
            tmp_rime,
            tmp_emb,
            features,
            ..
        } = scratch;
        rms_norm(hidden, self.cand_hidden_norm, tmp_hidden, 1e-6);
        for (idx, candidate) in candidates.iter().enumerate() {
            features[0] = extract(
                candidate,
                &self.vocab_index,
                &self.file.onsets,
                &self.file.rimes,
                feat,
            );
            let token = features[0];
            self.embed_token(&token, &mut emb[..d_emb], tmp_rime, tmp_emb);
            linear(
                &emb[..self.file.header.d_emb],
                &self.proj,
                &mut proj_out[..d_model],
            );
            rms_norm(&proj_out[..d_model], self.cand_emb_norm, tmp_cand, 1e-6);
            let mut dot = 0.0f32;
            for i in 0..d_model {
                dot += tmp_hidden[i] * tmp_cand[i];
            }
            let scale = self.logit_scale.exp().clamp(0.1, 10.0);
            out[idx] = dot / (d_model as f32).sqrt() * scale;
        }
    }
}
