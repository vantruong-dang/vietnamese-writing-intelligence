# research/vsm-context-v2

Nhánh nghiên cứu cho thế hệ mô hình ngữ cảnh 2 chiều (`.vsm`) của VWI.

**Quy ước nhánh:** không merge vào nhánh phát hành `0.4.0`. Mọi thay đổi ở đây
độc lập với `extensions/chrome`, `crates/vwi-*` và gói `dist/`.

## Thứ tự đã chốt

1. **Benchmark 4 lát cắt + Structured Corruption Engine** (dữ liệu trước).
2. **Baseline v0.4.0** chạy trên chính benchmark đó (FPR / F0.5 / latency).
3. **Ablation feature schema** (cửa sổ ±8 vs ±12, mã hóa OOV, bảng embedding).
4. **Chốt kiến trúc Tensor** và chỉ khi đó mới **đóng băng `.vsm` v1**.

Lý do: layout nhị phân `.vsm` phụ thuộc trực tiếp vào feature schema. Đóng băng
format trước ablation sẽ buộc phải viết lại parser Rust mỗi lần schema đổi.

## Nội dung hiện có

| Tệp | Vai trò |
|---|---|
| `syllable_features.py` | Thuần Python: tách âm đầu/vần/thanh điệu, shape flags, gắn/đổi thanh điệu. Không phụ thuộc torch |
| `test_syllable_features.py` | Oracle test trên toàn miền âm đầu × vần × thanh (22.272 tổ hợp), lớp `gi`/`qu`, OOV Telex |
| `text_corpus.py` | Nguồn câu sạch dùng chung: README/docstring repo, câu chuẩn NĐ 30/QĐ 1989, câu kỹ thuật |
| `fetch_datasets.py` | Tải VSEC + coung21 từ Hugging Face, xuất JSONL cặp câu |
| `corruption_engine.py` | Sinh benchmark JSONL: lỗi âm đầu/thanh/vần/Telex, 2 lỗi liền kề, nhãn char offset; self-test khứ hồi |
| `eval_vwi_baseline.py` | Harness đo `vwi.exe` trên benchmark: detection P/R/F0.5, correction Top-1/3, FPR, latency |
| `model_loopattnres.py` | Kiến trúc tham chiếu VWI-LoopAttnRes-3M: AttnRes (RMSNorm riêng cho v0), Looped Core + Loop-LoRA, dual heads, deep supervision, early-exit |
| `benchmark_colab.py` | Harness huấn luyện: coung21 + VSEC, 4 biến thể iso-parameter, F1/FPR, candidate loss theo ma trận nhầm lẫn, INT8 |

## Quyết định kỹ thuật đã chốt

- **Lặp toàn bộ khối** (không chỉ khối giữa): khi bị giới hạn ngân sách tham số,
  full-transformer looping mạnh hơn middle looping. Biến thể `loopattnres_wide`
  (1 block rộng × 5 vòng) để A/B với 2 block × 3 vòng trên cùng ngân sách.
- **AttnRes chuẩn hóa riêng** `v0` (mặt chữ gốc) và các hidden state trước khi
  trộn theo chiều sâu; nếu không, softmax sụp về một tầng và mất dấu hiệu code.
- **Giữ Loop-LoRA tách rời** khi xuất `.vsm`: `W` INT8 dùng chung + nhánh
  `B_t A_t` rank 8 cho từng vòng. Không merge thành 3 ma trận đầy đủ (phình gấp 3).
- **Nhãn TYPO chỉ nhận diff 1-1 âm tiết**; span dính/tách chữ bị loại.
- **Candidate Scorer** train với negative cứng từ ma trận nhầm lẫn tiếng Việt
  (s/x, ch/tr, l/n, r/d/gi, c/k/q, hỏi/ngã, Telex 1 phím), không phải negative ngẫu nhiên.

## Baseline v0.4.0 trên benchmark nội bộ

Dựng dữ liệu và đo (chạy trong worktree, dùng `vwi.exe` của bản phát hành):

```powershell
$env:PYTHONIOENCODING = "utf-8"
python research\vsm\corruption_engine.py --out research\vsm\data\benchmark
python research\vsm\eval_vwi_baseline.py `
  --vwi "D:\04. Software\opensource_contrib\vietnamese-writing-intelligence\target\release\vwi.exe" `
  --mode both --jobs 10
```

Kết quả đo ngày 11/12/2026 (`symbolic` = mặc định, `cascade` = `--context-hints`):

| Lát cắt | Chế độ | Detection R | Detection P | F0.5 | FPR% |
|---|---|---|---|---|---|
| vsec_real (1.714 lỗi) | symbolic | 0,025 | 0,323 | 0,094 | 0,199 |
| vsec_real | cascade | 0,020 | 0,321 | 0,081 | 0,168 |
| synthetic_vi_hard (1.078 lỗi) | symbolic | 0,019 | 0,192 | 0,067 | 0,600 |
| synthetic_vi_hard | cascade | 0,019 | 0,274 | 0,073 | 0,379 |
| hard_neg_tech (610 câu sạch) | symbolic | — | — | — | **0,772** |
| hard_neg_tech | cascade | — | — | — | **0,524** |
| domain_nd30_qd1989 (13 lỗi) | symbolic | 0,000 | 0,000 | 0,000 | 0,490 |

Đọc kết quả:
- FPR kỹ thuật **chưa đạt mục tiêu < 0,5%** ở cả hai chế độ.
- Recall rất thấp (2–2,5%): phần lớn lỗi thật là *real-word* (`sanh → xanh`,
  `trùng → chùng`) hoặc trùng hợp thành từ hợp lệ khác, đúng lớp mà tầng ngữ cảnh phải gánh.
- Correction Top-1 gần như bằng 0.

### Kết quả A/B dài: 3.000 bước, 4 biến thể

Chi tiết và hạn chế: `results/ab_long_3000.md`.

| Biến thể | PR-AUC | R@FPR≤0,5% | F0.5 | FPR clean | CPU ms/câu |
|---|---|---|---|---|---|
| `bigru` | 0,8880 | 0,5970 | 0,851 | 3,97% | 13,9 |
| `transformer` | **0,9453** | **0,7623** | **0,897** | **1,87%** | **7,9** |
| `loopattnres` (2×3) | 0,8957 | 0,5975 | 0,850 | 2,58% | 11,9 |
| `loopattnres_wide` (1×5) | 0,8951 | 0,5769 | 0,852 | 3,34% | 20,7 |

Transformer 3 lớp đang thắng ở mọi thước đo chất lượng và cả tốc độ CPU. Looped
Transformer có thể hội tụ chậm hơn ở giai đoạn đầu nên cần train dài hơn trước khi
kết luận dứt điểm. FPR vẫn cao hơn mục tiêu 0,5% ở mọi mô hình.

### Recipe A/B dài (đã sửa thước đo)

- `--typo-weight 1.0` (CE không trọng số, xác suất calibrated để quét ngưỡng),
  tùy chọn `--focal-gamma 1.5`.
- Trộn `--clean-ratio 0.35` câu sạch (repo + câu đã sửa coung21).
- Cosine LR + warmup `--warmup-ratio 0.08`.
- Dedup coung21 với VSEC trước khi train (chống rò rỉ).
- Báo cáo thêm `PR-AUC`, `Recall @ FPR <= 0,5% / 0,2%`, và `[cpu] ms/câu`
  (64 token, 1 luồng, proxy FP32 — không phải tốc độ WASM INT8 thật).

```powershell
python research\vsm\benchmark_colab.py --variant loopattnres `
  --max-pairs 100000 --eval-size 2000 --max-steps 3000 --steps 3000 `
  --batch-size 32 --typo-weight 1.0 --clean-ratio 0.35 --warmup-ratio 0.08
```

## Chưa có (có chủ đích)

- Đặc tả `.vsm` v1 (chờ schema chốt sau ablation).
- Bộ Benchmark chính thức 4 lát cắt và Structured Corruption Engine bản đầy đủ.
- Pipeline export `.vsm` và runtime Rust.

## Giới hạn kiểm chứng hiện tại

- `test_syllable_features.py`, `corruption_engine.py --self-test` chạy được mọi nơi (thuần Python).
- `model_loopattnres.py` và `benchmark_colab.py` đã chạy thật trên GPU cục bộ
  (torch 2.14.1+cu130, `cuda`) với coung21 + VSEC, nhưng mới ở mức smoke/A-B sơ bộ;
  chưa có kết luận khoa học nào từ các con số đó.
- `datasets` được cài thêm vào `.venv` của repo chính để tải VSEC/coung21.

## Ghi chú cấu hình

- Cấu hình mục tiêu: `d_emb=128`, `d_model=192`, 6 heads, `d_ff=512`,
  2 block lặp 3 vòng (6 lớp hiệu dụng), Full AttnRes, Loop-LoRA rank 8.
- Ngân sách: ~3,0M tham số → ~3,2 MB INT8, tổng extension vẫn dưới 10 MB.
- Early-exit sau vòng đầu cho đoạn sạch; chỉ chạy đủ vòng khi có token nghi ngờ.

### Iso-parameter cho A/B (vocab 14k)

| Biến thể | Cấu hình | Core | Tổng |
|---|---|---|---|
| `loopattnres` | 2 block × 3 vòng, d=192, ff=512 | 1.061.764 | 2.865.316 |
| `loopattnres_wide` | 1 block × 5 vòng, d=224, ff=944 | 1.055.876 | 2.859.428 |
| `transformer` | 3 block, d=192, ff=336 | 1.049.475 | 2.853.027 |
| `bigru` | 3 lớp, hidden=144 | 1.067.619 | 2.871.171 |

Chênh lệch tổng giữa 4 biến thể < 0,7% → A/B không bị nhiễu bởi ngân sách tham số.

### Chạy local bằng GPU

Máy đã có torch CUDA trong `.venv` của repo chính (không cần Colab):

```powershell
$env:PYTHONIOENCODING = "utf-8"
& "D:\04. Software\opensource_contrib\vietnamese-writing-intelligence\.venv\Scripts\python.exe" `
  research\vsm\benchmark_colab.py --variant loopattnres --steps 1500
```

Benchmark tự chọn `cuda` nếu có và dùng `torch.autocast(..., bfloat16)` khi train.
