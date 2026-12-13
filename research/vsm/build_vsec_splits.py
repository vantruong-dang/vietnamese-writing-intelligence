"""Chia VSEC theo khối liên tục 70/10/20 và tạo benchmark D2.

VSEC gốc không có `document_id`; các câu của cùng một tài liệu nằm liền nhau
theo thứ tự dòng, nên chia khối liên tục an toàn hơn hash câu ngẫu nhiên.

Chạy::

    python research/vsm/build_vsec_splits.py
"""

from __future__ import annotations

import argparse
import difflib
import json
import random
import re
from pathlib import Path
from typing import Dict, List

from syllable_features import strip_tone

TOKEN_RE = re.compile(r"\S+")


def is_style_variant(wrong: str, gold: str) -> bool:
    """hoà/hòa, Uỷ/Ủy, kĩ/kỹ: cùng mặt chữ gốc + thanh, khác vị trí dấu/i-y."""
    base_wrong, tone_wrong = strip_tone(wrong.lower())
    base_gold, tone_gold = strip_tone(gold.lower())
    if tone_wrong != tone_gold:
        return False
    return base_wrong.replace("y", "i") == base_gold.replace("y", "i")


def errors_for(wrong: str, correct: str) -> List[Dict[str, object]]:
    wrong_tokens = TOKEN_RE.findall(wrong)
    correct_tokens = TOKEN_RE.findall(correct)
    positions = {
        idx: match.start() for idx, match in enumerate(TOKEN_RE.finditer(wrong))
    }
    errors: List[Dict[str, object]] = []
    matcher = difflib.SequenceMatcher(
        a=wrong_tokens, b=correct_tokens, autojunk=False
    )
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag != "replace" or (i2 - i1) != 1 or (j2 - j1) != 1:
            continue
        start = positions[i1]
        end = start + len(wrong_tokens[i1])
        errors.append(
            {
                "char_start": start,
                "char_end": end,
                "wrong": wrong_tokens[i1],
                "gold": correct_tokens[j1],
                "error_type": "REAL_WRITER",
                "style": is_style_variant(wrong_tokens[i1], correct_tokens[j1]),
            }
        )
    return errors


def write_jsonl(path: Path, rows: List[Dict[str, object]]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        for row in rows:
            handle.write(json.dumps(row, ensure_ascii=False) + "\n")
    print(f"[write] {path}: {len(rows):,} dòng")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--vsec-jsonl",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "raw" / "vsec.jsonl",
    )
    parser.add_argument(
        "--benchmark-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "benchmark",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec",
    )
    parser.add_argument(
        "--d2-benchmark-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "benchmark_d2",
    )
    parser.add_argument("--seed", type=int, default=0)
    args = parser.parse_args()

    rows: List[Dict[str, object]] = []
    seen: set[tuple[str, str]] = set()
    for line in args.vsec_jsonl.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        raw = json.loads(line)
        wrong = str(raw.get("wrong") or raw.get("text") or "").strip()
        correct = str(raw.get("correct") or "").strip()
        if not wrong or not correct:
            continue
        key = (wrong, correct)
        if key in seen:
            continue
        seen.add(key)
        errors = errors_for(wrong, correct)
        if not errors:
            continue
        rows.append(
            {
                "id": f"vsec_{len(rows):05d}",
                "text": wrong,
                "correct": correct,
                "errors": errors,
                "scenario": "SINGLE",
            }
        )

    total = len(rows)
    train_end = int(total * 0.7)
    val_end = int(total * 0.8)
    train = rows[:train_end]
    val = rows[train_end:val_end]
    test = rows[val_end:]

    style_filtered = [
        row for row in train if not any(bool(e["style"]) for e in row["errors"])
    ]
    print(
        f"[vsec] {total:,} dòng có lỗi 1-1; train {len(train):,} "
        f"(bỏ {len(train) - len(style_filtered):,} câu có biến thể quy ước) / "
        f"val {len(val):,} / test {len(test):,}"
    )

    write_jsonl(args.out_dir / "train.jsonl", style_filtered)
    write_jsonl(args.out_dir / "val.jsonl", val)
    write_jsonl(args.out_dir / "test.jsonl", test)

    # Benchmark D2: test sạch + nửa test của hard_neg; nửa còn lại để calibrate.
    hard_rows = [
        json.loads(line)
        for line in (args.benchmark_dir / "hard_neg_tech.jsonl")
        .read_text(encoding="utf-8")
        .splitlines()
        if line.strip()
    ]
    rng = random.Random(args.seed)
    rng.shuffle(hard_rows)
    half = len(hard_rows) // 2
    write_jsonl(args.d2_benchmark_dir / "hard_neg_tech.jsonl", hard_rows[:half])
    write_jsonl(args.out_dir / "hard_neg_calib.jsonl", hard_rows[half:])
    write_jsonl(args.d2_benchmark_dir / "vsec_real.jsonl", test)
    for name in ("synthetic_vi_hard", "domain_nd30_qd1989"):
        source = args.benchmark_dir / f"{name}.jsonl"
        if source.exists():
            rows_copy = [
                json.loads(line)
                for line in source.read_text(encoding="utf-8").splitlines()
                if line.strip()
            ]
            write_jsonl(args.d2_benchmark_dir / f"{name}.jsonl", rows_copy)


if __name__ == "__main__":
    main()
