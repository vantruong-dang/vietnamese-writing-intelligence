"""Tải dữ liệu công khai từ Hugging Face và xuất cặp câu sang JSONL.

Yêu cầu: `datasets` (đã cài trong .venv của repo chính).

Chạy::

    python research/vsm/fetch_datasets.py

Kết quả:
- `data/raw/vsec.jsonl`: VSEC (9.341 câu, nhãn người viết) -> dùng làm test chuẩn.
- `data/raw/coung21_test.jsonl`: 97.842 câu test của coung21.
- Tập train coung21 (880.575 câu) được `benchmark_colab.py` đọc trực tiếp từ
  cache Hugging Face, không cần xuất lại.
"""

from __future__ import annotations

import json
from pathlib import Path

OUT_DIR = Path(__file__).resolve().parent / "data" / "raw"


def export(name: str, split: str, wrong_key: str, correct_key: str, out_name: str) -> int:
    from datasets import load_dataset

    dataset = load_dataset(name, split=split)
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    path = OUT_DIR / out_name
    count = 0
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        for example in dataset:
            handle.write(
                json.dumps(
                    {"wrong": example[wrong_key], "correct": example[correct_key]},
                    ensure_ascii=False,
                )
                + "\n"
            )
            count += 1
    print(f"[write] {path}: {count:,} cặp câu")
    return count


def main() -> None:
    export(
        "nguyenthanhasia/vsec-vietnamese-spell-correction",
        "train",
        "text",
        "corrected_text",
        "vsec.jsonl",
    )
    export(
        "coung21/vi-spelling-correction",
        "test",
        "source",
        "target",
        "coung21_test.jsonl",
    )


if __name__ == "__main__":
    main()
