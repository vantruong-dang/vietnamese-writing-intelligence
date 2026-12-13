"""Đo riêng lớp Confusion-Pair Collocation trên các holdout.

Chạy::

    python research/vsm/eval_collocation.py
"""

from __future__ import annotations

import argparse
import json
import re
from pathlib import Path
from typing import Dict, List, Tuple

TOKEN_RE = re.compile(r"\S+")


def read_table(path: Path) -> Dict[Tuple[str, str], Tuple[Tuple[str, str], set, set]]:
    raw = path.read_bytes()
    assert raw[:4] == b"CPC1"
    count = int.from_bytes(raw[4:8], "little")
    cursor = 8

    def read_str() -> str:
        nonlocal cursor
        length = int.from_bytes(raw[cursor:cursor + 2], "little")
        cursor += 2
        value = raw[cursor:cursor + length].decode("utf-8")
        cursor += length
        return value

    table = {}
    for _ in range(count):
        wrong = (read_str(), read_str())
        right = (read_str(), read_str())
        n_left = int.from_bytes(raw[cursor:cursor + 4], "little")
        cursor += 4
        left = {(read_str(), read_str()) for _ in range(n_left)}
        n_right = int.from_bytes(raw[cursor:cursor + 4], "little")
        cursor += 4
        right_guards = {(read_str(), read_str()) for _ in range(n_right)}
        table[wrong] = (right, left, right_guards)
    return table


def findings_for(text: str, table) -> List[Tuple[int, int, Tuple[str, str]]]:
    tokens = [(m.group(0), m.start(), m.end()) for m in TOKEN_RE.finditer(text)]
    lowered = [token.lower() for token, _, _ in tokens]
    out = []
    for idx in range(len(tokens) - 1):
        left = tokens[idx]
        right = tokens[idx + 1]
        if not left[0].isalpha() or not right[0].isalpha():
            continue
        gap = text[left[2]:right[1]]
        if "\n" in gap or "\r" in gap:
            continue
        entry = table.get((lowered[idx], lowered[idx + 1]))
        if entry is None:
            continue
        _, left_guards, right_guards = entry
        if idx > 0 and (lowered[idx - 1], lowered[idx]) in left_guards:
            continue
        if idx + 2 < len(lowered) and (lowered[idx + 1], lowered[idx + 2]) in right_guards:
            continue
        out.append((left[1], right[2], (lowered[idx], lowered[idx + 1])))
    return out


def overlaps(start: int, end: int, span_start: int, span_end: int) -> bool:
    return end > span_start and start < span_end


def evaluate(name: str, rows: List[dict], table) -> None:
    n_err = detected = found = correct = tokens = 0
    for row in rows:
        text = str(row["text"])
        tokens += len(TOKEN_RE.findall(text))
        hits = findings_for(text, table)
        found += len(hits)
        errors = row.get("errors") or []
        n_err += len(errors)
        for error in errors:
            start, end = int(error["char_start"]), int(error["char_end"])
            if any(overlaps(h_start, h_end, start, end) for h_start, h_end, _ in hits):
                detected += 1
        for h_start, h_end, _ in hits:
            if any(
                overlaps(h_start, h_end, int(error["char_start"]), int(error["char_end"]))
                for error in errors
            ):
                correct += 1
    print(
        f"{name:<20} n={len(rows):>5,} err={n_err:>5,} "
        f"recall={detected / max(n_err, 1):.3f} "
        f"hit={found:>4,} correct={correct:>4,} "
        f"fp/1k={1000 * (found - correct) / max(tokens, 1):.2f}"
    )


def load(path: Path) -> List[dict]:
    return [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]


def main() -> None:
    parser = argparse.ArgumentParser()
    root = Path(__file__).resolve().parent
    parser.add_argument(
        "--table", type=Path, default=root / "data" / "collocation_confusion.bin"
    )
    parser.add_argument("--vsec-test", type=Path, default=root / "data" / "vsec" / "test.jsonl")
    parser.add_argument(
        "--viwiki", type=Path, default=root / "data" / "d3" / "viwiki_spelling.jsonl"
    )
    parser.add_argument(
        "--hard-neg-calib",
        type=Path,
        default=root / "data" / "vsec" / "hard_neg_calib.jsonl",
    )
    parser.add_argument(
        "--hard-neg-test",
        type=Path,
        default=root / "data" / "benchmark_d2" / "hard_neg_tech.jsonl",
    )
    args = parser.parse_args()

    table = read_table(args.table)
    print(f"table entries: {len(table):,}")
    evaluate("vsec_test", load(args.vsec_test), table)
    evaluate("viwiki_spelling", load(args.viwiki), table)
    evaluate("hard_neg_calib", load(args.hard_neg_calib), table)
    evaluate("hard_neg_test", load(args.hard_neg_test), table)


if __name__ == "__main__":
    main()
