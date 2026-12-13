# A/B dài: 9.000 bước, `transformer` vs `loopattnres`

Ngày: 11–12/12/2026. Máy: GPU local RTX 3050 Laptop (torch 2.14.1+cu130),
nhánh `research/vsm-context-v2`, commit `556c324`.

## Thiết lập

- Dữ liệu: 100.000 cặp `coung21` (đã dedup với VSEC), nhãn chỉ nhận span diff
  1-1 (52,2% span giữ lại), trộn 35% câu sạch.
- Vocab trần 14.000; mỗi biến thể ~2,85–2,87M tham số.
- Loss: CE không trọng số (`typo_weight = 1.0`) + `0.25 × candidate_loss`.
- Cả hai mô hình dùng chung `CandidateScorerMixin` (weight-tied với embedding),
  cùng seed 0, cùng thứ tự batch, cùng lịch LR cosine + warmup 8%.
- 9.000 bước, batch 32; checkpoint tại 3.000 / 6.000 / 9.000.

> **Warm-start:** `loopattnres` 9k được chạy tiếp từ checkpoint 6k sau một
> bugcheck `0xD1` của Windows. Checkpoint 6k không chứa optimizer state, nên
> optimizer được khởi tạo lại và scheduler được fast-forward tới bước 6.000.
> Mốc 9k của `loopattnres` là warm-start, không bit-exact; các mốc 3k/6k thì
> đúng như lượt chạy gốc.

## Đường cong 3k / 6k / 9k

| Mô hình | Bước | PR-AUC | R@0.5% | R@0.2% | FPR clean | vsec_real R | vsec_real Top-1 | vsec_real fp/1k | synthetic R | synthetic Top-1 | hard_neg fp/1k |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| transformer | 3k | 0,9359 | 0,7027 | 0,5699 | — | 0,264 | 0,224 | 11,58 | 0,386 | 0,361 | 23,41 |
| transformer | 6k | 0,9619 | 0,8222 | 0,7152 | — | 0,204 | 0,181 | 6,73 | 0,376 | 0,354 | 10,47 |
| transformer | 9k | **0,9684** | **0,8532** | **0,7498** | 0,7592% | 0,198 | 0,181 | 4,96 | 0,417 | 0,398 | 6,33 |
| loopattnres | 3k | 0,9309 | 0,7152 | 0,5345 | — | 0,267 | 0,216 | 19,52 | 0,354 | 0,323 | 33,87 |
| loopattnres | 6k | 0,9608 | 0,8235 | 0,7173 | — | 0,218 | 0,193 | 7,72 | 0,439 | 0,420 | 14,32 |
| loopattnres | 9k* | 0,9674 | 0,8524 | 0,7433 | **0,5366%** | 0,210 | 0,190 | 5,18 | 0,398 | 0,386 | 3,58 |

`*` warm-start từ 6k. Các cột `R/Top-1/fp/1k` là argmax trên benchmark JSONL;
`PR-AUC/R@FPR` là trên hỗn hợp eval + câu sạch.

Từ 6k đến 9k hai đường gần như song song (transformer +0,0065 PR-AUC,
loopattnres +0,0066), nên khoảng cách ~0,001 ở 9k không phải nhiễu do điểm
6k của loop.

## Đối đầu trực tiếp tại 9k

| Chỉ số | transformer | loopattnres* | Nhận xét |
|---|---:|---:|---|
| PR-AUC tổng | 0,9684 | 0,9674 | hòa |
| R@0.5% | 0,8532 | 0,8524 | hòa |
| R@0.2% | **0,7498** | 0,7433 | transformer +0,0065 |
| vsec_real PR-AUC | **0,3210** | 0,3087 | transformer nhỉnh |
| vsec_real R@0.5 | 0,193 | **0,198** | hòa |
| synthetic_vi_hard PR-AUC | 0,6148 | **0,6228** | loop nhỉnh |
| synthetic_vi_hard R@0.5 | 0,304 | **0,317** | loop +0,013 |
| hard_neg fp/1k (tau0.5, margin 0) | 1,10 | **0,83** | loop sạch hơn |
| CPU proxy ms/câu | **7,9** | 11,9 | transformer nhanh 1,5× |

OOD tại `tau0.5%` (margin 0 / 0.5):

| Mô hình | tau0.5% | vsec_real (R, Top-1, fp/1k) | hard_neg fp/1k | margin 0.5: vsec_real (R, Top-1) | hard_neg |
|---|---:|---|---:|---|---:|
| transformer | 0,7940 | 0,052 / 0,046 / 1,65 | 1,10 | 0,037 / 0,032 | 0,28 |
| loopattnres* | 0,8086 | 0,052 / 0,040 / 1,43 | 0,83 | 0,040 / 0,029 | 0,28 |

## 20 ca FN trên `vsec_real` (`loopattnres`, `tau0.5% = 0,809`)

```text
sở→sử 0.000 | dất→đất 0.011 | hang→hàng 0.619 | trin,→tin, 0.045 | hoà→hòa 0.000
dung→dùng 0.019 | kỹ→kỷ 0.018 | chon→chọn 0.446 | đặc→đắc 0.001 | chứ→chức 0.000
Uỷ→Ủy 0.016 | mày→máy 0.671 | thi→thì 0.007 | giữ→giữa 0.000 | thuất→thuật 0.122
tự→từ 0.000 | hang→hãng 0.001 | hang→hãng 0.001 | ợi→lợi 0.061 | lên→liên 0.009
```

- **15/20 ca có p < 0,05**, 3 ca trong 0,05–0,5, chỉ 2 ca > 0,5.
- `transformer` có 11/20 ca p < 0,05; xu hướng tương tự.
- Phần lớn là **real-word hợp lệ**: lệch thanh điệu (`dùng→dung`,
  `hàng/hãng→hang`, `từ→tự`, `máy→mày`, `kỷ→kỹ`), rớt/đổi nguyên âm hoặc âm cuối
  (`giữa→giữ`, `chức→chứ`, `sử→sở`, `thuật→thuất`, `liên→lên`).
- Một số ca là **quy ước dấu/i-y** (`hoà→hòa`, `Uỷ→Ủy`) thuộc Tầng 1 symbolic,
  không nên tính vào năng lực ngữ cảnh của neural.

## Chẩn đoán cú tụt OOD

`vsec_real PR-AUC` chỉ ~0,31 so với ~0,97 in-domain và ~0,62 trên
`synthetic_vi_hard`. Đây **không chỉ là lỗi calibration**: ngưỡng tau cao
(0,79–0,81) làm trầm trọng thêm, nhưng hạ tau không thể lấp khoảng cách ranking
0,31 → 0,97. Dữ liệu `coung21` thiên về lỗi non-word, phù hợp với giả thuyết
mô hình học shortcut "mặt chữ lạ → TYPO" thay vì đọc ngữ cảnh.

## Quyết định

**Chốt `transformer` 3 lớp (d=192, ff=336, ~2,85M tham số) cho `.vsm` v1.**

Lý do: không có bứt phá rõ rệt nào từ `loopattnres` ở 9k; các chênh lệch chất
lượng nằm trong nhiễu, trong khi transformer nhanh hơn ~1,5× trên proxy CPU
1 luồng và đơn giản hơn nhiều khi triển khai Rust/WASM (không có LoRA theo vòng
hay đệm lịch sử vòng lặp). Ưu điểm duy nhất còn lại của loop là
`hard_neg fp/1k` 0,83 vs 1,10; có thể thử một skip `base_norm(v0)` vào lớp cuối
của transformer ở vòng sau mà không cần lặp khối.

Hạn chế: 1 seed; loop 9k là warm-start; INT8 mới là mô phỏng.

## Bước tiếp theo (Data Mix v2)

1. Bổ sung vào `corruption_engine.py`: tone drop/swap, 1-char vowel/coda drop,
   `ư/ơ` swap, chỉ sinh khi âm tiết kết quả là từ tiếng Việt hợp lệ.
2. Chia VSEC theo **document_id** (70/10/20), không chia ngẫu nhiên theo câu.
3. D1 zero-shot: giảm `coung21` xuống 20–30%, tăng nhiễu real-word động lên
   60–70%, giữ 30–35% câu sạch; D2 thêm `vsec_train`.
4. Mục tiêu: `vsec_real_test PR-AUC > 0,65–0,75`, `synthetic R@0.5 > 0,70`,
   `hard_neg fp/1k < 1,0`.
