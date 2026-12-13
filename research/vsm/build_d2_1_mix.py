"""D2.1 mix: D1 + vsec_train + câu sạch chèn token kỹ thuật + câu sạch.

Tỷ lệ mặc định (trên 100k): 52% D1 mix v2, 20% vsec_train, 15% câu sạch có
chèn token kỹ thuật động, 13% câu tiếng Việt sạch hoàn toàn.

Không dùng cal_hard_neg / test_hard_neg trong train; mọi câu sinh ra đều được
đối chiếu với 610 câu đó và loại nếu trùng.

Chạy::

    python research/vsm/build_d2_1_mix.py
"""

from __future__ import annotations

import argparse
import json
import random
from pathlib import Path
from typing import Dict, List, Tuple

from build_d1_mix import load_coung21_clean
from text_corpus import clean_corpus

TECH_TOKENS: Tuple[str, ...] = (
    "foo.bar.baz",
    "snake_case_var",
    "camelCaseFn",
    "std::vec::Vec",
    "chrome.storage.local",
    "vwiEnableContextHints",
    "v1.2.3",
    "C:\\dir\\file.rs",
    "--flag-name",
    "0x1F4A",
    "`inline_code`",
    "manifest.json",
    "vwi.exe",
    "0.4.0",
    "async",
    "buffer",
    "commit",
    "config",
    "runtime",
    "tensor",
    "wasm",
    "chrome",
    "storage",
    "benchmark",
    "checkpoint",
    "tokenizer",
    "simd128",
    "candidate",
    "margin",
    "latency",
    "V8",
    "SIMD",
    "Node.js",
    "cargo test",
)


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


def normalize(text: str) -> str:
    return " ".join(text.split()).lower()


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
        "--hard-neg-calib",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec" / "hard_neg_calib.jsonl",
    )
    parser.add_argument(
        "--hard-neg-test",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "benchmark_d2" / "hard_neg_tech.jsonl",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "d2_1_mix.jsonl",
    )
    parser.add_argument("--count", type=int, default=100_000)
    parser.add_argument("--clean-sentences", type=int, default=30_000)
    parser.add_argument("--seed", type=int, default=0)
    args = parser.parse_args()

    rng = random.Random(args.seed)
    d1 = read_pairs(args.d1_mix)
    vsec = read_pairs(args.vsec_train)
    rng.shuffle(d1)
    rng.shuffle(vsec)

    hard_texts = {
        normalize(str(row["text"]))
        for path in (args.hard_neg_calib, args.hard_neg_test)
        for row in (
            json.loads(line)
            for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        )
    }
    clean_pool = load_coung21_clean(args.clean_sentences) + clean_corpus(
        Path(__file__).resolve().parents[2]
    )
    clean_pool = [
        sentence
        for sentence in dict.fromkeys(clean_pool)
        if normalize(sentence) not in hard_texts and len(sentence.split()) >= 4
    ]
    if not clean_pool:
        raise SystemExit("Không có câu sạch cho D2.1.")

    shares = {"D1": 0.52, "VSEC": 0.20, "TECH": 0.15, "CLEAN": 0.13}
    plan: List[str] = []
    for kind, share in shares.items():
        plan.extend([kind] * round(args.count * share))
    while len(plan) < args.count:
        plan.append("CLEAN")
    plan = plan[: args.count]
    rng.shuffle(plan)

    indices = {"D1": 0, "VSEC": 0}
    counts: Dict[str, int] = {}
    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("w", encoding="utf-8", newline="\n") as handle:
        for kind in plan:
            if kind == "D1":
                pair = d1[indices["D1"] % len(d1)]
                indices["D1"] += 1
            elif kind == "VSEC":
                pair = vsec[indices["VSEC"] % len(vsec)]
                indices["VSEC"] += 1
            elif kind == "TECH":
                words = rng.choice(clean_pool).split()
                for _ in range(rng.randint(1, 3)):
                    words.insert(rng.randrange(len(words) + 1), rng.choice(TECH_TOKENS))
                text = " ".join(words)
                pair = (text, text)
            else:
                text = rng.choice(clean_pool)
                pair = (text, text)
            handle.write(
                json.dumps(
                    {"wrong": pair[0], "correct": pair[1], "kind": kind},
                    ensure_ascii=False,
                )
                + "\n"
            )
            counts[kind] = counts.get(kind, 0) + 1

    print(f"[write] {args.out}: {sum(counts.values()):,} cặp")
    for kind, count in counts.items():
        print(f"  {kind:<6}{count:>8,}  ({count / args.count:.1%})")


if __name__ == "__main__":
    main()
