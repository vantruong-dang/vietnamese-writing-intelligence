"""D1 mix v2: real-word corruption chiếm ưu thế, non-word giữ thiểu số.

Tỷ lệ được chuẩn hóa từ khung D1 (ba nhóm nêu ra cộng lại >100%):
- 32% câu clean
- 68% câu corrupted; trong phần corrupted: 70% real-word, 30% non-word
  => ~48% real-word và ~20% non-word trên toàn bộ mẫu.

Chạy::

    python research/vsm/build_d1_mix.py \
      --out research/vsm/data/d1_mix_v2.jsonl \
      --lexicon "D:/.../data_raw/Viet74K.txt" \
      --count 100000
"""

from __future__ import annotations

import argparse
import json
import random
from pathlib import Path
from typing import Dict, List

from corruption_engine import (
    ERROR_TYPES,
    REAL_WORD_ERROR_TYPES,
    corrupt_sentence,
    load_lexicon,
    set_lexicon,
)
from text_corpus import clean_corpus

COUNG21_DATASET = "coung21/vi-spelling-correction"


def load_coung21_clean(limit: int) -> List[str]:
    from datasets import load_dataset

    dataset = load_dataset(COUNG21_DATASET, split="train")
    sentences: List[str] = []
    for example in dataset:
        text = str(example.get("target") or example.get("correct") or "")
        if text.strip():
            sentences.append(text)
        if len(sentences) >= limit:
            break
    return sentences


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "d1_mix_v2.jsonl",
    )
    parser.add_argument("--count", type=int, default=100_000)
    parser.add_argument("--clean-sentences", type=int, default=30_000)
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--lexicon", type=Path, default=None)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument(
        "--clean-ratio", type=float, default=0.32, help="Tỷ lệ câu giữ nguyên sạch"
    )
    parser.add_argument(
        "--real-word-share",
        type=float,
        default=0.70,
        help="Tỷ lệ real-word trong phần câu bị làm lỗi",
    )
    args = parser.parse_args()

    if args.lexicon is None or not args.lexicon.exists():
        raise SystemExit(
            "D1 cần --lexicon (Viet74K.txt) để real-word corruption chỉ sinh từ hợp lệ."
        )
    set_lexicon(load_lexicon(args.lexicon))

    rng = random.Random(args.seed)
    clean = load_coung21_clean(args.clean_sentences) + clean_corpus(args.repo_root)
    clean = list(dict.fromkeys(s for s in clean if s.strip()))
    if not clean:
        raise SystemExit("Không có câu sạch để sinh dữ liệu.")

    n_clean = round(args.count * args.clean_ratio)
    n_corrupted = args.count - n_clean
    n_real = round(n_corrupted * args.real_word_share)
    plan = ["CLEAN"] * n_clean + ["REAL"] * n_real + ["NONWORD"] * (n_corrupted - n_real)
    rng.shuffle(plan)

    counts: Dict[str, int] = {}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    written = 0
    with args.out.open("w", encoding="utf-8", newline="\n") as handle:
        for bucket in plan:
            for _ in range(200):
                text = rng.choice(clean)
                if bucket == "CLEAN":
                    wrong, kind = text, "CLEAN"
                    break
                pool = REAL_WORD_ERROR_TYPES if bucket == "REAL" else ERROR_TYPES
                result = corrupt_sentence(text, [rng.choice(pool)], rng)
                if result is not None:
                    wrong, errors = result
                    kind = errors[0].error_type
                    break
            else:
                wrong, kind = text, "CLEAN"
            handle.write(
                json.dumps(
                    {"wrong": wrong, "correct": text, "kind": kind},
                    ensure_ascii=False,
                )
                + "\n"
            )
            counts[kind] = counts.get(kind, 0) + 1
            written += 1

    print(f"[write] {args.out}: {written:,} cặp")
    for kind, count in sorted(counts.items(), key=lambda item: -item[1]):
        print(f"  {kind:<24}{count:>8,}  ({count / max(written, 1):.1%})")


if __name__ == "__main__":
    main()
