# vsm-v1-runtime

Runtime Rust **scalar, zero-copy** cho `.vsm` v1 (`arch_id = 1`,
`PlainTransformer` 3 lớp + `CandidateScorerMixin`). Crate độc lập, có
`[workspace]` riêng, chưa nối vào workspace/main 0.4.0.

## Chạy

```powershell
cargo test
cargo check --target wasm32-unknown-unknown
cargo run --release --example bench
```

`cargo test` cần `../data/vsm/d2.vsm` và `../parity_vectors.json` (sinh bằng
`python research/vsm/export_vsm.py ...`). Nếu thiếu file, test parity tự skip.

## Parity

`tests/parity.rs` kiểm 2 tầng trên 15 câu:

- **Tầng 0 (bit-exact):** `token_id`, `onset`, `tone`, `rime[11]`, `shape[8]`.
- **Tầng 1 (`max |Δ| < 1e-3`):** logits, `p_typo`, candidate scores.

Kết quả local:

```text
parity 15/15 câu | max logit Δ=0.000006 | max p Δ=0.000001 | max candidate Δ=0.000009
```

## Benchmark scalar (trước tối ưu)

`d2.vsm` (3,06 MB), 64 token, 1 luồng CPU:

| Build | ms/câu | token/s |
|---|---:|---:|
| `cargo run --release` | 88,2 | 725 |
| `RUSTFLAGS="-C target-cpu=native"` | 72,5 | 883 |

## Pha 2: 4-token tiling + wasm SIMD `v128`

- Mỗi nhóm 4 token được transpose sang layout `[feature][4]`; mỗi hàng trọng số
  chỉ đọc một lần cho cả 4 token, với 4 accumulator độc lập.
- Trên wasm32, vòng trong dùng `v128_load` + `f32x4_mul/add` (activation FP32,
  giữ nguyên hợp đồng parity; không lượng tử hóa activation).
- Không đổi file `.vsm` v1.

Native (64 token, 1 luồng):

| Build | ms/câu | token/s |
|---|---:|---:|
| `cargo run --release` | **24,5** | 2.615 |
| `RUSTFLAGS="-C target-cpu=native"` | **23,4** | 2.735 |

V8 WASM SIMD (`wasm-pack build --target nodejs`, `RUSTFLAGS="-C target-feature=+simd128"`):

| Seq len | ms/câu | token/s |
|---:|---:|---:|
| 16 | **5,47** | 2.926 |
| 64 | **23,59** | 2.714 |

- Kích thước `.wasm`: **216 KB** (gồm wasm-bindgen glue + unicode-normalization).
- Parity trên đúng đường WASM SIMD: **15/15 câu**, `max logit Δ = 5,2e-6`,
  `max p Δ = 7,0e-7` (ngưỡng 1e-3).
- Tiling 4 token một mình đã nhanh hơn bản scalar ~3,6×; wasm SIMD giữ nguyên
  parity và đưa 64 token xuống ~23,6 ms, đạt ngưỡng nghiệm thu 20–25 ms.
