//! Đo tốc độ forward scalar trên CPU 1 luồng với `d2.vsm`.
//!
//!     cargo run --release --example bench

use std::path::PathBuf;
use std::time::Instant;

use vsm_v1_runtime::{Scratch, VsmModel};

fn main() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("data")
        .join("vsm")
        .join("d2.vsm");
    let bytes = std::fs::read(&path).expect("đọc d2.vsm");
    let model = VsmModel::load(&bytes).expect("parse .vsm");
    let header = model.header();
    let mut scratch = Scratch::new(
        header.max_seq_len,
        header.d_emb,
        header.d_model,
        header.d_ff,
    );

    let words = [
        "kiểm", "tra", "chính", "tả", "tiếng", "Việt", "và", "mã", "nguồn", "dduowjc",
    ];
    let tokens: Vec<&str> = (0..64).map(|idx| words[idx % words.len()]).collect();

    for _ in 0..5 {
        model.forward(&tokens, &mut scratch).expect("warmup");
    }

    let runs = 100;
    let started = Instant::now();
    for _ in 0..runs {
        model.forward(&tokens, &mut scratch).expect("forward");
    }
    let elapsed = started.elapsed();
    let per_sentence = elapsed.as_secs_f64() * 1000.0 / runs as f64;
    println!(
        "{} token: {:.3} ms/câu | {:.1} token/s (scalar Rust, 1 luồng)",
        tokens.len(),
        per_sentence,
        tokens.len() as f64 / (per_sentence / 1000.0)
    );
}
