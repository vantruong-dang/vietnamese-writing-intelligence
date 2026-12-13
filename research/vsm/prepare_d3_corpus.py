"""Chuẩn bị D3: mix từ corpus sạch lớn + benchmark Viwiki-spelling.

Quy tắc chống rò rỉ: loại (exact + normalized) mọi câu trùng với VSEC
(train/val/test), Viwiki-spelling holdout, cal_hard_neg và test_hard_neg.

Mix mặc định 100k:
- 47% câu nhiễu sinh động (80% real-word / 20% non-word) từ corpus sạch
- 18% vsec_train (khối liên tục 70%)
- 20% văn xuôi kỹ thuật/CNTT sạch từ viwiki_clean
- 15% câu sạch đa miền (legal + human_gold + journalism + viwiki)
"""

from __future__ import annotations

import argparse
import json
import random
import re
import unicodedata
from pathlib import Path
from typing import Dict, Iterable, List, Sequence, Set, Tuple

from corruption_engine import (
    ERROR_TYPES,
    REAL_WORD_ERROR_TYPES,
    corrupt_sentence,
    load_lexicon,
    set_lexicon,
)

VI_CHARS = set(
    "àáảãạằắẳẵặầấẩẫậèéẻẽẹềếểễệìíỉĩịòóỏõọồốổỗộờớởỡợ"
    "ùúủũụừứửữựỳýỷỹỵăâđêôơư"
)

TECH_KEYWORDS: Tuple[str, ...] = (
    "hệ thống", "bộ nhớ", "thuật toán", "dấu thanh", "kiến trúc", "ghi đè",
    "máy tính", "phần mềm", "lập trình", "dữ liệu", "mô hình", "vi xử lý",
    "chip", "cpu", "gpu", "ram", "ổ cứng", "tập tin", "tệp", "mã nguồn",
    "biên dịch", "thư viện", "giao diện", "điện toán", "trí tuệ nhân tạo",
    "học máy", "cơ sở dữ liệu", "giao thức", "máy chủ", "đám mây", "bảo mật",
    "mã hóa", "tín hiệu", "số hóa", "linh kiện", "bán dẫn", "vi mạch",
    "xử lý", "tối ưu", "hiệu năng", "bộ xử lý", "hệ điều hành", "ứng dụng",
    "nền tảng", "công nghệ", "kỹ thuật", "toán học", "vật lý", "hóa học",
    "sinh học", "nghiên cứu", "cấu trúc dữ liệu", "trình biên dịch",
    "bộ nhớ đệm", "đường ống", "song song", "phân tán", "máy ảo", "ảo hóa",
    "internet", "trình duyệt", "âm tiết", "ngữ pháp", "chính tả", "từ điển",
    "ngôn ngữ học", "văn bản", "ký tự", "unicode", "mạng nơ-ron",
)

TOKEN_RE = re.compile(r"\S+")


def normalize(text: str) -> str:
    return " ".join(unicodedata.normalize("NFC", text).split()).lower()


def is_vietnamese_sentence(text: str) -> bool:
    letters = [ch for ch in text if ch.isalpha()]
    if len(letters) < 8 or len(text) < 20 or len(text) > 320:
        return False
    return any(ch.lower() in VI_CHARS for ch in text)


def load_exclusions(paths: Sequence[Path]) -> Set[str]:
    excluded: Set[str] = set()
    for path in paths:
        if not path.exists():
            continue
        for line in path.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            for key in ("text", "wrong", "correct", "corrected_text", "clean_text"):
                if row.get(key):
                    excluded.add(normalize(str(row[key])))
    return excluded


def read_clean_pool(
    path: Path,
    cap: int,
    excluded: Set[str],
    seen: Set[str],
    tech_only: bool = False,
) -> List[str]:
    out: List[str] = []
    if not path.exists():
        print(f"[skip] {path} không tồn tại")
        return out
    with path.open(encoding="utf-8", errors="ignore") as handle:
        for line in handle:
            text = unicodedata.normalize("NFC", line.strip())
            if not is_vietnamese_sentence(text):
                continue
            key = normalize(text)
            if key in excluded or key in seen:
                continue
            if tech_only and not any(word in key for word in TECH_KEYWORDS):
                continue
            seen.add(key)
            out.append(text)
            if len(out) >= cap:
                break
    print(f"[clean] {path.name}: {len(out):,} câu")
    return out


def errors_for_eval(wrong: str, correct: str) -> List[Dict[str, object]]:
    wrong_tokens = TOKEN_RE.findall(wrong)
    correct_tokens = TOKEN_RE.findall(correct)
    positions = {
        idx: match.start() for idx, match in enumerate(TOKEN_RE.finditer(wrong))
    }
    import difflib

    errors: List[Dict[str, object]] = []
    matcher = difflib.SequenceMatcher(
        a=wrong_tokens, b=correct_tokens, autojunk=False
    )
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag != "replace" or i1 >= i2:
            continue
        start = positions[i1]
        end = start + sum(len(tok) + 1 for tok in wrong_tokens[i1:i2]) - 1
        errors.append(
            {
                "char_start": start,
                "char_end": end,
                "wrong": " ".join(wrong_tokens[i1:i2]),
                "gold": " ".join(correct_tokens[j1:j2]),
                "error_type": "REAL_WRITER",
            }
        )
    return errors


def build_viwiki_bench(source: Path, out: Path) -> int:
    count = 0
    out.parent.mkdir(parents=True, exist_ok=True)
    with out.open("w", encoding="utf-8", newline="\n") as handle:
        for line in source.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            wrong = str(row.get("text") or "")
            correct = str(row.get("clean_text") or "")
            if not wrong or not correct or wrong == correct:
                continue
            errors = errors_for_eval(wrong, correct)
            if not errors:
                continue
            handle.write(
                json.dumps(
                    {
                        "id": f"viwiki_{count:05d}",
                        "text": wrong,
                        "correct": correct,
                        "errors": errors,
                        "scenario": "SINGLE",
                    },
                    ensure_ascii=False,
                )
                + "\n"
            )
            count += 1
    print(f"[write] {out}: {count:,} câu Viwiki-spelling")
    return count


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--data-raw",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "data_raw",
    )
    parser.add_argument(
        "--vsec-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec",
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
        "--viwiki-bench",
        type=Path,
        default=Path(__file__).resolve().parents[2]
        / "data_processed"
        / "viwiki_spelling_bench.jsonl",
    )
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "d3",
    )
    parser.add_argument("--count", type=int, default=100_000)
    parser.add_argument("--seed", type=int, default=0)
    args = parser.parse_args()

    rng = random.Random(args.seed)
    lexicon_path = args.data_raw / "Viet74K.txt"
    set_lexicon(load_lexicon(lexicon_path))

    args.out_dir.mkdir(parents=True, exist_ok=True)
    viwiki_bench_out = args.out_dir / "viwiki_spelling.jsonl"
    build_viwiki_bench(args.viwiki_bench, viwiki_bench_out)

    excluded = load_exclusions(
        [
            args.vsec_dir / "train.jsonl",
            args.vsec_dir / "val.jsonl",
            args.vsec_dir / "test.jsonl",
            args.hard_neg_calib,
            args.hard_neg_test,
            viwiki_bench_out,
        ]
    )
    print(f"[exclude] {len(excluded):,} câu khóa chống rò rỉ")

    seen: Set[str] = set()
    general = (
        read_clean_pool(args.data_raw / "viwiki_clean.txt", 80_000, excluded, seen)
        + read_clean_pool(args.data_raw / "leipzig_news.txt", 40_000, excluded, seen)
        + read_clean_pool(args.data_raw / "legal_sample.txt", 15_000, excluded, seen)
        + read_clean_pool(args.data_raw / "human_gold.txt", 8_000, excluded, seen)
        + read_clean_pool(
            args.data_raw / "journalism_corpus.txt", 4_000, excluded, seen
        )
    )
    tech = read_clean_pool(
        args.data_raw / "viwiki_clean.txt",
        35_000,
        excluded,
        seen,
        tech_only=True,
    )
    if not general or not tech:
        raise SystemExit("Không đủ câu sạch cho D3.")

    vsec_train: List[Tuple[str, str]] = []
    for line in (args.vsec_dir / "train.jsonl").read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        if row.get("text") and row.get("correct"):
            vsec_train.append((str(row["text"]), str(row["correct"])))
    if not vsec_train:
        raise SystemExit("Thiếu vsec_train.")

    shares = {"CORRUPTED": 0.47, "VSEC": 0.18, "TECH": 0.20, "CLEAN": 0.15}
    plan: List[str] = []
    for kind, share in shares.items():
        plan.extend([kind] * round(args.count * share))
    while len(plan) < args.count:
        plan.append("CLEAN")
    plan = plan[: args.count]
    rng.shuffle(plan)

    counters = {kind: 0 for kind in shares}
    counts: Dict[str, int] = {}
    out_path = args.out_dir / "d3_mix.jsonl"
    with out_path.open("w", encoding="utf-8", newline="\n") as handle:
        for kind in plan:
            if kind == "VSEC":
                pair = vsec_train[counters["VSEC"] % len(vsec_train)]
                counters["VSEC"] += 1
                tag = "VSEC"
            elif kind == "TECH":
                text = tech[counters["TECH"] % len(tech)]
                counters["TECH"] += 1
                pair = (text, text)
                tag = "CLEAN_TECH"
            elif kind == "CLEAN":
                text = general[counters["CLEAN"] % len(general)]
                counters["CLEAN"] += 1
                pair = (text, text)
                tag = "CLEAN"
            else:
                for _ in range(50):
                    text = general[rng.randrange(len(general))]
                    pool = (
                        REAL_WORD_ERROR_TYPES
                        if rng.random() < 0.80
                        else ERROR_TYPES
                    )
                    result = corrupt_sentence(text, [rng.choice(pool)], rng)
                    if result is not None:
                        pair = (result[0], text)
                        tag = "CORRUPTED"
                        break
                else:
                    pair = (text, text)
                    tag = "CLEAN"
                counters["CORRUPTED"] += 1
            handle.write(
                json.dumps(
                    {"wrong": pair[0], "correct": pair[1], "kind": tag},
                    ensure_ascii=False,
                )
                + "\n"
            )
            counts[tag] = counts.get(tag, 0) + 1

    print(f"[write] {out_path}: {sum(counts.values()):,} cặp")
    for kind, count in sorted(counts.items(), key=lambda item: -item[1]):
        print(f"  {kind:<12}{count:>8,}  ({count / args.count:.1%})")


if __name__ == "__main__":
    main()
