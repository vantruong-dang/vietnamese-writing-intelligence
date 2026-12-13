# A/B dài: 4 biến thể, 3.000 bước

Ngày: 11/12/2026. Máy: GPU local (torch 2.14.1+cu130), nhánh `research/vsm-context-v2`.

## Thiết lập

- Dữ liệu: 100.000 cặp `coung21` (+1 cặp bị loại do trùng VSEC), nhãn chỉ nhận span
  diff 1-1 (52,2% span giữ lại).
- Trộn 35% câu sạch (repo hard-negative + câu `corrected` của coung21).
- Vocab trần 14.000; mỗi biến thể ~2,85–2,87M tham số (~2,86 MB INT8).
- Loss: CE không trọng số (`typo_weight = 1.0`), không focal.
- Optimizer: AdamW, cosine LR + warmup 8%, 3.000 bước, batch 32.
- Mỗi biến thể chạy đúng cùng dữ liệu và số bước.

## Kết quả

| Biến thể | Tham số | PR-AUC | R@FPR≤0,5% | R@FPR≤0,2% | F0.5 | FPR clean | CPU ms/câu* |
|---|---|---|---|---|---|---|---|
| `bigru` (3 lớp, H=144) | 2.871.171 | 0,8880 | 0,5970 | 0,4009 | 0,851 | 3,97% | 13,9 |
| `transformer` (3 lớp) | 2.853.027 | **0,9453** | **0,7623** | **0,6004** | **0,897** | **1,87%** | **7,9** |
| `loopattnres` (2×3) | 2.865.316 | 0,8957 | 0,5975 | 0,4358 | 0,850 | 2,58% | 11,9 |
| `loopattnres_wide` (1×5) | 2.859.428 | 0,8951 | 0,5769 | 0,4059 | 0,852 | 3,34% | 20,7 |

\* Proxy: forward FP32 trên trọng số đã lượng tử hóa, 1 luồng, 64 token. Không phải tốc độ WASM INT8 thật.

Benchmark JSONL (cùng bộ với `vwi.exe`):

| Biến thể | vsec_real R | synthetic R | domain R | hard_neg fp/1k |
|---|---|---|---|---|
| `bigru` | 0,213 | 0,379 | 0,692 | 39,1 |
| `transformer` | 0,236 | 0,389 | 0,846 | 19,3 |
| `loopattnres` | **0,276** | **0,404** | 0,692 | 25,6 |
| `loopattnres_wide` | 0,270 | 0,386 | 0,462 | 31,7 |
| `vwi.exe` 0.4.0 (symbolic) | 0,025 | 0,019 | 0,000 | 7,7 |

## Nhận xét

1. **Transformer 3 lớp thắng rõ ở mọi thước đo chất lượng** (PR-AUC +5,5 điểm so với
   Looped) và nhanh nhất trên CPU. Ở ngân sách 2,86M và 3.000 bước, giả thuyết
   "looping tốt hơn khi giới hạn tham số" **chưa được dữ liệu ủng hộ**.
2. Looped vẫn hơn BiGRU và nhỉnh hơn ở recall `vsec_real`/`synthetic` khi chấm trên
   benchmark JSONL, nhưng kém Transformer ở PR-AUC và FPR.
3. Mọi mô hình neural đều vượt `vwi.exe` rất xa trên lỗi thật (`vsec_real` 21–28%
   so với 2,5%).
4. **FPR vẫn là vấn đề lớn nhất**: tốt nhất là 1,87%, còn xa mục tiêu < 0,5%.
5. Mô phỏng INT8 gần như không đổi điểm (chênh ≤ 0,02 điểm PR-AUC).
6. Correction Top-1 chỉ có ở mô hình có candidate head (`loopattnres` ~0,23 trên
   `vsec_real`), vẫn cao hơn `vwi.exe` (0,007).

## Hạn chế

- Mới 1 epoch, chưa tune hyperparameter, chưa chọn checkpoint theo FPR thấp.
- Looped Transformer được cho là hội tụ chậm hơn ở các bước đầu; cần train dài hơn
  (ví dụ 9.000–15.000 bước) để kiểm chứng trước khi kết luận dứt điểm.
- `FPR clean` đo trên hỗn hợp câu sạch, chưa tách riêng code/tiếng Anh.
- CPU latency là proxy, chưa phải phép đo WASM SIMD.

## Bước tiếp theo

1. Train dài hơn cho `loopattnres`/`loopattnres_wide` để kiểm tra giả thuyết hội tụ chậm.
2. Giảm FPR: cân lại clean ratio, calib ngưỡng, hoặc thêm hard-negative từ chính VSEC.
3. Chỉ chốt `.vsm` v1 sau khi có đường cong theo số bước.
