# `.vsm` v1 — đặc tả nhị phân cho VWI context model

Trạng thái: **đóng băng format v1** (13/12/2026). `arch_id = 1` mô tả
`PlainTransformer` 3 lớp + `CandidateScorerMixin` của nhánh
`research/vsm-context-v2`.

File `.vsm` chỉ chứa tham số và metadata suy luận; mã Rust/WASM nằm ngoài file.
Mọi thay đổi phá vỡ layout phải tăng `format_version`; kiến trúc mới dùng
`arch_id` mới.

## 1. Quy ước

- Little-endian, không padding ẩn giữa các trường.
- Chuỗi UTF-8, chuẩn hóa **NFC**.
- Mọi khối dữ liệu tensor căn **16 byte** (WASM SIMD `v128`).
- Token = tách theo khoảng trắng (`\S+`), giống `benchmark_colab.tokenize`.
- Số nguyên có dấu là two's complement; `i8` cho trọng số lượng tử.
- CRC32 theo chuẩn IEEE 802.3 (cùng `zlib.crc32`), reflected, init
  `0xFFFFFFFF`, xorout `0xFFFFFFFF`.

## 2. Header cố định (64 byte)

| Offset | Size | Kiểu | Trường |
|---:|---:|---|---|
| 0 | 4 | `u8[4]` | magic `VSM1` |
| 4 | 2 | `u16` | `format_version = 1` |
| 6 | 2 | `u16` | `arch_id = 1` |
| 8 | 4 | `u32` | `vocab_size` |
| 12 | 4 | `u32` | `checksum_crc32` |
| 16 | 2 | `u16` | `d_emb` |
| 18 | 2 | `u16` | `d_model` |
| 20 | 2 | `u16` | `n_layers` |
| 22 | 2 | `u16` | `n_heads` |
| 24 | 2 | `u16` | `d_ff` |
| 26 | 2 | `u16` | `max_seq_len` |
| 28 | 2 | `u16` | `n_onsets` |
| 30 | 2 | `u16` | `n_rimes` |
| 32 | 2 | `u16` | `n_tones` |
| 34 | 2 | `u16` | `n_shape_flags` |
| 36 | 4 | `f32` | `default_tau` |
| 40 | 4 | `f32` | `default_margin` |
| 44 | 4 | `f32` | `logit_scale` thô (runtime dùng `exp().clamp(0.1, 10)`; tensor cùng tên là nguồn chuẩn) |
| 48 | 16 | `u8[16]` | reserved, phải bằng 0 |

`checksum_crc32` tính trên toàn bộ byte từ offset 64 đến hết file.

## 3. Bố cục file

```text
[header 64B]
[vocab section]
[feature section]
[tensor directory]
[padding -> 16B]
[tensor data: từng tensor align 16B]
```

## 4. Vocab section

```text
u32 count
repeat count:
  u16 byte_len
  u8  token[byte_len]   # UTF-8 NFC
```

ID của token là chỉ số 0-based trong bảng. Bảng phải có đúng `vocab_size` mục,
kể cả `<pad>` (id 0) và `<unk>` (id 1).

## 5. Feature section

Ba bảng theo đúng thứ tự ID của `syllable_features.py`:

```text
u16 n_onsets
repeat:
  u16 len; u8 text[len]          # "" là onset rỗng hợp lệ

u16 n_rimes
repeat:
  u16 len; u8 text[len]          # id 0 = <pad>, id 1 = <unk>, sau đó là ký tự vần

u16 n_tones
repeat:
  u32 combining_codepoint       # 0 cho thanh ngang (tone 0)
```

`n_shape_flags` nằm trong header; 8 cờ được tính theo thuật toán
`syllable_features.shape_flags` (số, dấu phân cách, viết hoa toàn bộ, viết hoa
đầu, mixed case, ký tự ngoài tiếng Việt, độ dài/15, không phải ASCII).

Tách âm tiết phải khớp `syllable_features.py`:

- `strip_tone`: NFD, bỏ các dấu thanh, NFC, lowercase.
- `split_onset`: duyệt `ONSETS` theo thứ tự dài → ngắn; quy tắc `gi` chỉ là
  onset khi ký tự sau là nguyên âm, ngược lại `g` + vần bắt đầu bằng `i`.
- `rime`: các ký tự vần ánh xạ qua bảng `n_rimes`; ký tự lạ → `<unk>`.

## 6. Tensor directory

```text
u32 count
repeat count:
  u16 name_len
  u8  name[name_len]     # ASCII, ví dụ "blocks.0.attn.qkv.base.weight"
  u8  dtype              # 0 = F32, 1 = I8
  u8  ndim
  u32 shape[ndim]
  f32 scale              # 0 nếu dùng tensor "<name>.scales"
  i32 zero_point         # luôn 0 ở v1
  u64 data_offset        # tuyệt đối từ đầu file, align 16
  u64 data_len           # byte
```

Tensor `I8` 2 chiều dùng scale theo hàng hoặc theo kênh đầu ra, lưu thành tensor
F32 tên `<name>.scales` shape `[shape[0]]`. `scale` trong descriptor khi đó
bằng `0.0`. Tensor F32 không có companion.

Thứ tự descriptor là thứ tự xuất; runtime tra cứu theo tên, không dựa vào thứ tự.

## 7. Danh sách tensor của `arch_id = 1`

Tên giữ nguyên như `state_dict` PyTorch.

### 7.1 Embedding

| Tensor | Shape | Storage |
|---|---|---|
| `embedding.token.weight` | `[vocab, d_emb]` | I8 per-row |
| `embedding.onset.weight` | `[n_onsets, d_emb]` | I8 per-row |
| `embedding.tone.weight` | `[n_tones, d_emb]` | I8 per-row |
| `embedding.rime_char.weight` | `[n_rimes, d_emb/4]` | I8 per-row |
| `embedding.rime_proj.weight` | `[d_emb, d_emb/4]` | F32 |
| `embedding.rime_proj.bias` | `[d_emb]` | F32 |
| `embedding.shape.weight` | `[d_emb, n_shape_flags]` | F32 |
| `embedding.shape.bias` | `[d_emb]` | F32 |
| `embedding.norm.weight` | `[d_emb]` | F32 |
| `embedding.norm.bias` | `[d_emb]` | F32 |
| `proj.weight` | `[d_model, d_emb]` | I8 per-channel |
| `proj.bias` | `[d_model]` | F32 |

### 7.2 Mỗi block `i = 0..n_layers-1`

| Tensor | Shape | Storage |
|---|---|---|
| `blocks.i.norm1.weight` | `[d_model]` | F32 |
| `blocks.i.attn.qkv.base.weight` | `[3*d_model, d_model]` | I8 per-channel |
| `blocks.i.attn.out.base.weight` | `[d_model, d_model]` | I8 per-channel |
| `blocks.i.norm2.weight` | `[d_model]` | F32 |
| `blocks.i.w1.base.weight` | `[2*d_ff, d_model]` | I8 per-channel |
| `blocks.i.w2.base.weight` | `[d_model, d_ff]` | I8 per-channel |

`arch_id = 1` không có LoRA, bias trong attention/FFN, hay prelude conv.

### 7.3 Head và candidate scorer

| Tensor | Shape | Storage |
|---|---|---|
| `tagger.weight` | `[3, d_model]` | F32 |
| `tagger.bias` | `[3]` | F32 |
| `cand_hidden_norm.weight` | `[d_model]` | F32 |
| `cand_emb_norm.weight` | `[d_model]` | F32 |
| `logit_scale` | `[]` (scalar) | F32 |

## 8. Forward reference

```text
e = token_emb[id] + onset_emb[onset] + tone_emb[tone]
    + rime_proj(mean(rime_char_emb[rime != pad]))
    + shape_proj(shape_flags)
e = LayerNorm(e)
x = proj(e)
for block in blocks:
    x = x + attn(norm1(x))
    gate, value = w1(norm2(x)).chunk(2, -1)
    x = x + w2(silu(gate) * value)
logits = tagger(x)                       # [T, 3] CLEAN/TYPO/CODE
p_typo = softmax(logits)[..., 1]
```

Attention:

- `qkv = qkv_proj(x).chunk(3, -1)`, reshape `[T, n_heads, head_dim]`,
  transpose sang `[n_heads, T, head_dim]`.
- RoPE áp lên `q`, `k`:
  `inv_freq[j] = 10000^(-2j/head_dim)`, `angle[t,j] = t * inv_freq[j]`,
  `cos = cat([cos(angle), cos(angle)], -1)`, tương tự `sin`;
  `x1, x2 = x[..., :half], x[..., half:]`,
  `rope(x) = x*cos + cat([-x2, x1], -1)*sin`.
- `scores = q @ k.T / sqrt(head_dim)`, mask key padding bằng `-inf`,
  softmax, `@ v`, reshape `[T, d_model]`, `out_proj`.
- RMSNorm: `weight * x * rsqrt(mean(x^2) + 1e-6)` (eps của block norm là
  `1e-6`; LayerNorm của embedding dùng eps mặc định PyTorch `1e-5`).

Candidate scorer (weight-tied, không thêm head lớn):

```text
cand = mean(embedding(token_ids_candidate, feats_candidate), dim=0)
cand = proj(cand)
score = RMSNorm(hidden) @ RMSNorm(cand).T / sqrt(d_model) * exp(logit_scale)
```

## 9. Lượng tử hóa

Đối xứng, zero-point 0, làm tròn gần nhất:

```text
scale = max(|w|, axis) / 127
q = clamp(round(w / scale), -127, 127)
w_hat = q * scale
```

- Embedding: `axis = 1` (per-row, mỗi token một scale).
- Linear lớn: `axis = 1` (per-output-channel).
- Các tensor F32 giữ nguyên.

`arch_id = 1` giữ F32 cho tagger, norm, bias và các bảng nhỏ
(`rime_proj`, `shape`, `cand_*_norm`, `logit_scale`), để tránh sai số tích lũy
trong lúc đơn giản hóa runtime. Không có `prelude_conv` trong `arch_id = 1`
(đó là thành phần của kiến trúc Looped, `arch_id` khác).

Sai số logit FP32 → INT8 export trên 15 câu parity đo được
`max |Δlogit| = 0,124`; các quyết định tau/margin tại operating point không đổi
(xem `results/d2_mix_9000.md`). Vì vậy parity vector được sinh từ **mô hình INT8
đã dequantize từ chính file `.vsm`**, không phải từ FP32.

## 10. Parity vectors

`export_vsm.py` sinh `parity_vectors.json` gồm 10–20 câu phủ: văn thường, lỗi
đồng âm, câu hành chính NĐ 30, `chrome.storage.local`, OOV Telex (`dduowjc`).

Mỗi mục:

```json
{
  "text": "...",
  "correct": "...",
  "tokens": ["..."],
  "token_ids": [0],
  "onset": [0],
  "tone": [0],
  "rime": [[0]],
  "shape": [[0.0]],
  "logits": [[0.0, 0.0, 0.0]],
  "p_typo": [0.0],
  "candidates": [
    {"position": 0, "wrong": "...", "gold": "...",
     "tokens": ["..."], "scores": [0.0]}
  ]
}
```

Test Rust `cargo test` phải nạp đúng file `.vsm` và khớp `logits`, `p_typo`,
`scores` với `max_abs_diff < 1e-3` trên toàn bộ vectors.

## 11. Versioning

| `format_version` | `arch_id` | Ý nghĩa |
|---:|---:|---|
| 1 | 1 | PlainTransformer 3 lớp + CandidateScorerMixin |
| 1 | 2+ | Dành cho kiến trúc mới, cùng layout |

Thêm trường vào header reserved hoặc section mới ⇒ tăng `format_version`.
