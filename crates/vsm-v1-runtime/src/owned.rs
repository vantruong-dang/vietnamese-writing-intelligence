//! Chủ sở hữu model bytes để API WASM có thể nạp/xả model theo toggle.
//!
//! `VsmModel` mượn byte của file; struct này giữ `Arc<[u8]>` sống cùng model.
//! Thứ tự field quan trọng: `model` phải drop trước `bytes`.

use std::sync::Arc;

use crate::features::TokenFeatures;
use crate::model::{Scratch, VsmModel};

pub struct VsmModelOwned {
    model: VsmModel<'static>,
    bytes: Arc<[u8]>,
    scratch: Scratch,
}

impl VsmModelOwned {
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        let bytes: Arc<[u8]> = bytes.into();
        // SAFETY: `model` chỉ sống trong struct này và drop trước `bytes`
        // (thứ tự khai báo field). Arc không di chuyển vùng heap khi struct move.
        let leaked: &'static [u8] = unsafe { std::mem::transmute(bytes.as_ref()) };
        let model = VsmModel::load(leaked)?;
        let header = model.header();
        let scratch = Scratch::new(
            header.max_seq_len,
            header.d_emb,
            header.d_model,
            header.d_ff,
        );
        Ok(Self {
            model,
            bytes,
            scratch,
        })
    }

    pub fn model_bytes(&self) -> usize {
        self.bytes.len()
    }

    pub fn forward(&mut self, tokens: &[&str]) -> Result<usize, String> {
        self.model.forward(tokens, &mut self.scratch)
    }

    pub fn logits(&self) -> &[f32] {
        &self.scratch.logits
    }

    pub fn features(&self) -> &[TokenFeatures] {
        &self.scratch.features
    }

    pub fn hidden(&self, position: usize) -> &[f32] {
        self.model.hidden(&self.scratch, position)
    }

    pub fn score_candidates(&mut self, hidden: &[f32], candidates: &[&str], out: &mut [f32]) {
        self.model
            .score_candidates(hidden, candidates, &mut self.scratch, out);
    }
}
