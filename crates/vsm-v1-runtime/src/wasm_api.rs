//! Lớp wasm-bindgen mỏng để đo latency thật trên V8.

use wasm_bindgen::prelude::*;

use crate::{Scratch, VsmModel};

#[wasm_bindgen]
pub struct WasmRuntime {
    model: VsmModel<'static>,
    scratch: Scratch,
}

#[wasm_bindgen]
impl WasmRuntime {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: &[u8]) -> Result<WasmRuntime, JsValue> {
        let leaked: &'static [u8] = Box::leak(bytes.to_vec().into_boxed_slice());
        let model = VsmModel::load(leaked).map_err(|err| JsValue::from_str(&err))?;
        let header = model.header();
        let scratch = Scratch::new(
            header.max_seq_len,
            header.d_emb,
            header.d_model,
            header.d_ff,
        );
        Ok(Self { model, scratch })
    }

    /// Forward và trả số token; dùng cho vòng đo (không copy logits ra JS).
    pub fn forward_only(&mut self, text: &str) -> usize {
        let tokens: Vec<&str> = text.split_whitespace().collect();
        self.model.forward(&tokens, &mut self.scratch).unwrap_or(0)
    }

    /// Logits [T, 3] của lần forward gần nhất.
    pub fn logits(&self) -> Vec<f32> {
        self.scratch.logits.clone()
    }
}
