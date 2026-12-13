"""D2 mix: D1 mix v2 + vsec_train (đã lọc biến thể quy ước).

Mặc định 80% D1 / 20% VSEC train, nằm trong khung 15–25% của kế hoạch D2.

Chạy::

    python research/vsm/build_d2_mix.py
"""

from __future__ import annotations

import argparse
import json
import random
from pathlib import Path
from typing import List, Tuple


def read_pairs(path: Path) -> List[Tuple[str, str]]:
    pairs: List[Tuple[str, str]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        wrong = row.get("wrong") or row.get("text")
        correct = row.get("correct")
        if wrong and correct:
            pairs.append((str(wrong), str(correct)))
    return pairs


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--d1-mix",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "d1_mix_v2.jsonl",
    )
    parser.add_argument(
        "--vsec-train",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec" / "train.jsonl",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "d2_mix.jsonl",
    )
    parser.add_argument("--count", type=int, default=100_000)
    parser.add_argument("--vsec-share", type=float, default=0.20)
    parser.add_argument("--seed", type=int, default=0)
    args = parser.parse_args()

    rng = random.Random(args.seed)
    d1 = read_pairs(args.d1_mix)
    vsec = read_pairs(args.vsec_train)
    if not d1 or not vsec:
        raise SystemExit("Thiếu dữ liệu D1 mix hoặc vsec_train.")
    rng.shuffle(d1)
    rng.shuffle(vsec)

    n_vsec = round(args.count * args.vsec_share)
    n_d1 = args.count - n_vsec
    plan = ["D1"] * n_d1 + ["VSEC"] * n_vsec
    rng.shuffle(plan)

    counts = {"D1": 0, "VSEC": 0}
    d1_idx = vsec_idx = 0
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("w", encoding="utf-8", newline="\n") as handle:
        for kind in plan:
            # Lặp có chủ đích để VSEC đạt đúng tỷ lệ; pool đã unique từ trước.
            if kind == "D1":
                pair = d1[d1_idx % len(d1)]
                d1_idx += 1
            else:
                pair = vsec[vsec_idx % len(vsec)]
                vsec_idx += 1
            handle.write(
                json.dumps(
                    {"wrong": pair[0], "correct": pair[1], "kind": kind},
                    ensure_ascii=False,
                )
                + "\n"
            )
            counts[kind] += 1

    total = sum(counts.values())
    print(f"[write] {args.out}: {total:,} cặp")
    for kind, count in counts.items():
        print(f"  {kind:<6}{count:>8,}  ({count / max(total, 1):.1%})")


if __name__ == "__main__":
    main()
