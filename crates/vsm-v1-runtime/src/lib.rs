//! Runtime scalar cho `.vsm` v1 (`arch_id = 1`).
//!
//! Chưa nối vào workspace/main 0.4.0. Loader mượn trực tiếp `&[u8]` của file,
//! không copy trọng số; forward dùng scratch buffer cấp phát một lần.

pub mod crc32;
pub mod features;
pub mod format;
pub mod model;
pub mod owned;

#[cfg(all(target_arch = "wasm32", feature = "wasm-api"))]
pub mod wasm_api;

pub use format::{Header, TensorDesc, VsmFile};
pub use model::{Scratch, VsmModel};
pub use owned::VsmModelOwned;
