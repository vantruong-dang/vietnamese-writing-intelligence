"""Dựng bảng Confusion-Pair Collocation từ corpus sạch + Viet74K.

Ý tưởng: cặp 2 âm tiết gần đồng âm nhưng tần suất chênh lệch áp đảo
("xử lý" hàng chục nghìn lần vs "sữ lý" = 0) là tín hiệu cực mạnh,
rẻ hơn nhiều so với để mạng neural đoán mò.

Chạy::

    python research/vsm/build_collocation_confusion.py \
      --data-raw "D:/.../data_raw" \
      --out research/vsm/data/collocation_confusion.bin
"""

from __future__ import annotations

import argparse
import json
import math
import pickle
import re
from collections import Counter, defaultdict
from pathlib import Path
from typing import Dict, Iterable, List, Sequence, Set, Tuple

from syllable_features import split_onset, strip_tone, with_tone

WORD_RE = re.compile(r"[^\W\d_]+", re.UNICODE)

ONSET_GROUPS: Tuple[Tuple[str, ...], ...] = (
    ("s", "x"),
    ("ch", "tr"),
    ("l", "n"),
    ("r", "d", "gi", "đ"),
    ("c", "k", "q"),
    ("v", "d"),
)

# Cặp kinh điển đã kiểm chứng tay; vẫn qua ngưỡng count tối thiểu nhưng được
# phép bỏ qua PMI vì là cụm ghép thường (PMI thấp) hoặc có vài lần xuất hiện.
CURATED_PAIRS: Tuple[Tuple[str, str, str, str], ...] = (
    ("sữa", "nhà", "sửa", "nhà"),
    ("bão", "đảm", "bảo", "đảm"),
    ("hữu", "ít", "hữu", "ích"),
    ("nghĩ", "mát", "nghỉ", "mát"),
    ("sữ", "lý", "xử", "lý"),
)

RIME_GROUPS: Tuple[Tuple[str, ...], ...] = (
    ("an", "ang"),
    ("ăt", "ăc"),
    ("ươn", "ương"),
    ("in", "inh"),
    ("ên", "ênh"),
    ("om", "ong"),
    ("ân", "âng"),
    ("ai", "ay"),
    ("uôn", "uông"),
    ("ít", "ích"),
    ("iêu", "ưu"),
)


def load_lexicon(path: Path) -> Set[str]:
    words: Set[str] = set()
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        for part in re.split(r"[\s\-]+", line.strip()):
            if part:
                words.add(part.lower())
    return words


def variants(token: str, lexicon: Set[str]) -> Set[str]:
    """Biến thể gần đồng âm, đã lọc qua Viet74K."""
    base, tone = strip_tone(token)
    bases = {base}
    onset, rime = split_onset(base)
    for group in ONSET_GROUPS:
        if onset in group:
            for other in group:
                if other != onset:
                    bases.add(other + rime)
    for group in RIME_GROUPS:
        if rime in group:
            for other in group:
                if other != rime:
                    bases.add(onset + other)
    if "ư" in rime:
        bases.add(onset + rime.replace("ư", "ơ"))
        bases.add(onset + rime.replace("ư", "u"))
    if "ơ" in rime:
        bases.add(onset + rime.replace("ơ", "ư"))
    if "u" in rime:
        bases.add(onset + rime.replace("u", "ư"))

    # Chỉ các cặp thanh thực sự hay nhầm, không sinh mọi tổ hợp 6 thanh.
    tone_pairs = {tone, 0}
    if tone == 1:
        tone_pairs.add(2)
    elif tone == 2:
        tone_pairs.add(1)
    elif tone == 3:
        tone_pairs.add(4)
    elif tone == 4:
        tone_pairs.add(3)
    elif tone == 5:
        tone_pairs.add(0)
    elif tone == 0:
        tone_pairs.add(5)
    out: Set[str] = set()
    for candidate_base in bases:
        for candidate_tone in tone_pairs:
            candidate = with_tone(candidate_base, candidate_tone)
            if candidate != token and candidate in lexicon:
                out.add(candidate)
    return out


def tokens_of(line: str) -> List[str]:
    return [token.lower() for token in WORD_RE.findall(line)]


def count_bigrams(files: Sequence[Path]) -> Counter:
    counts: Counter = Counter()
    for path in files:
        if not path.exists():
            print(f"[skip] {path}")
            continue
        with path.open(encoding="utf-8", errors="ignore") as handle:
            for line in handle:
                tokens = tokens_of(line)
                counts.update(zip(tokens, tokens[1:]))
        print(f"[count] {path.name}: {len(counts):,} bigram tích lũy")
    return counts


def collect_guards(
    files: Sequence[Path],
    counts: Counter,
    wrong_pairs: Set[Tuple[str, str]],
    min_guard: int,
) -> Dict[Tuple[str, str], Tuple[Set[Tuple[str, str]], Set[Tuple[str, str]]]]:
    guards: Dict[
        Tuple[str, str], Tuple[Set[Tuple[str, str]], Set[Tuple[str, str]]]
    ] = {pair: (set(), set()) for pair in wrong_pairs}
    curated_tokens = {token for pair in CURATED_PAIRS for token in pair[:2]}
    left_neighbors: Dict[str, Counter] = defaultdict(Counter)
    right_neighbors: Dict[str, Counter] = defaultdict(Counter)

    for path in files:
        if not path.exists():
            continue
        with path.open(encoding="utf-8", errors="ignore") as handle:
            for line in handle:
                tokens = tokens_of(line)
                for idx in range(len(tokens) - 1):
                    pair = (tokens[idx], tokens[idx + 1])
                    if tokens[idx] in curated_tokens:
                        right_neighbors[tokens[idx]][pair] += 1
                    if tokens[idx + 1] in curated_tokens:
                        left_neighbors[tokens[idx + 1]][pair] += 1
                    if pair not in guards:
                        continue
                    left, right = guards[pair]
                    if idx > 0:
                        left_pair = (tokens[idx - 1], tokens[idx])
                        if counts.get(left_pair, 0) >= min_guard:
                            left.add(left_pair)
                    if idx + 2 < len(tokens):
                        right_pair = (tokens[idx + 1], tokens[idx + 2])
                        if counts.get(right_pair, 0) >= min_guard:
                            right.add(right_pair)

    # Curated pairs: guard cả ngữ cảnh hợp lệ của từng token, kể cả khi bigram
    # sai chưa từng xuất hiện (uống sữa nhà làm, cơn bão đảm bảo...).
    for wrong_left, wrong_right, _, _ in CURATED_PAIRS:
        left, right = guards.setdefault((wrong_left, wrong_right), (set(), set()))
        for pair, _ in left_neighbors.get(wrong_left, Counter()).most_common(5):
            left.add(pair)
        for pair, _ in right_neighbors.get(wrong_right, Counter()).most_common(5):
            right.add(pair)
    return guards


def encode_string(value: str) -> bytes:
    raw = value.encode("utf-8")
    return len(raw).to_bytes(2, "little") + raw


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--data-raw",
        type=Path,
        default=Path(__file__).resolve().parents[2] / "data_raw",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "collocation_confusion.bin",
    )
    parser.add_argument(
        "--summary",
        type=Path,
        default=Path(__file__).resolve().parent
        / "data"
        / "collocation_confusion_summary.json",
    )
    parser.add_argument("--min-right", type=int, default=100)
    parser.add_argument("--max-wrong", type=int, default=2)
    parser.add_argument("--min-ratio", type=float, default=150.0)
    parser.add_argument("--min-guard", type=int, default=50)
    parser.add_argument(
        "--min-pmi", type=float, default=6.5,
        help="PMI tối thiểu của bigram đúng để loại cặp ghép tình cờ",
    )
    parser.add_argument(
        "--counts-cache",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "collocation_counts.pkl",
    )
    args = parser.parse_args()

    lexicon = load_lexicon(args.data_raw / "Viet74K.txt")
    files = [
        args.data_raw / "viwiki_clean.txt",
        args.data_raw / "leipzig_news.txt",
        args.data_raw / "legal_sample.txt",
        args.data_raw / "human_gold.txt",
        args.data_raw / "journalism_corpus.txt",
    ]
    if args.counts_cache.exists():
        counts = pickle.loads(args.counts_cache.read_bytes())
        print(f"[count] nạp cache {args.counts_cache}: {len(counts):,} bigram")
    else:
        counts = count_bigrams(files)
        args.counts_cache.parent.mkdir(parents=True, exist_ok=True)
        args.counts_cache.write_bytes(pickle.dumps(counts))
        print(f"[count] {len(counts):,} bigram unique (đã cache)")

    for pair in [
        ("sửa", "nhà"),
        ("sữa", "nhà"),
        ("bảo", "đảm"),
        ("bão", "đảm"),
        ("hữu", "ích"),
        ("hữu", "ít"),
        ("nghỉ", "mát"),
        ("nghĩ", "mát"),
        ("xử", "lý"),
        ("sữ", "lý"),
        ("uống", "sữa"),
        ("cơn", "bão"),
    ]:
        print(f"[freq] {pair[0]} {pair[1]}: {counts.get(pair, 0):,}")

    unigram: Counter = Counter()
    for (left, right), count in counts.items():
        unigram[left] += count
        unigram[right] += count
    total_bigrams = sum(counts.values())

    cache: Dict[str, Set[str]] = {}
    pairs: Dict[Tuple[str, str], Tuple[Tuple[str, str], float]] = {}
    for (left, right), count in counts.items():
        if count < args.min_right:
            continue
        for token, other, token_is_left in ((left, right, True), (right, left, False)):
            if token not in cache:
                cache[token] = variants(token, lexicon)
            if not cache[token]:
                continue
            for variant in cache[token]:
                wrong = (variant, other) if token_is_left else (other, variant)
                wrong_count = counts.get(wrong, 0)
                if wrong_count > args.max_wrong:
                    continue
                ratio = count / (wrong_count + 1)
                if ratio < args.min_ratio:
                    continue
                pmi_value = math.log2(
                    count * total_bigrams / (unigram[left] * unigram[right])
                )
                if pmi_value < args.min_pmi:
                    continue
                key = wrong
                if key not in pairs or ratio > pairs[key][1]:
                    pairs[key] = ((left, right), ratio)

    for wrong_left, wrong_right, right_left, right_right in CURATED_PAIRS:
        wrong = (wrong_left, wrong_right)
        right = (right_left, right_right)
        right_count = counts.get(right, 0)
        wrong_count = counts.get(wrong, 0)
        if right_count >= 30 and wrong_count <= 50:
            ratio = right_count / (wrong_count + 1)
            if wrong not in pairs or ratio > pairs[wrong][1]:
                pairs[wrong] = (right, ratio)
                print(
                    f"[curated] {wrong[0]} {wrong[1]} -> {right[0]} {right[1]} "
                    f"(right={right_count:,}, wrong={wrong_count:,})"
                )

    print(f"[pair] {len(pairs):,} cặp nhầm lẫn áp đảo")
    guards = collect_guards(files, counts, set(pairs), args.min_guard)

    # Gộp theo wrong pair, ưu tiên right pair có tỷ lệ cao nhất.
    merged: Dict[Tuple[str, str], Tuple[Tuple[str, str], float]] = {}
    for wrong, (right, ratio) in pairs.items():
        if wrong not in merged or ratio > merged[wrong][1]:
            merged[wrong] = (right, ratio)

    entries = []
    for wrong, (right, ratio) in sorted(merged.items()):
        left_guards, right_guards = guards.get(wrong, (set(), set()))
        entries.append((wrong, right, sorted(left_guards), sorted(right_guards), ratio))

    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("wb") as handle:
        handle.write(b"CPC1")
        handle.write(len(entries).to_bytes(4, "little"))
        for (wrong, right, left_guards, right_guards, _) in entries:
            handle.write(encode_string(wrong[0]))
            handle.write(encode_string(wrong[1]))
            handle.write(encode_string(right[0]))
            handle.write(encode_string(right[1]))
            handle.write(len(left_guards).to_bytes(4, "little"))
            for guard in left_guards:
                handle.write(encode_string(guard[0]))
                handle.write(encode_string(guard[1]))
            handle.write(len(right_guards).to_bytes(4, "little"))
            for guard in right_guards:
                handle.write(encode_string(guard[0]))
                handle.write(encode_string(guard[1]))

    summary = {
        "entries": len(entries),
        "size_bytes": args.out.stat().st_size,
        "classic_cases": {
            wrong[0] + " " + wrong[1]: right[0] + " " + right[1]
            for wrong, right, *_ in entries
            if (wrong, right)
            in {
                (("sữa", "nhà"), ("sửa", "nhà")),
                (("bão", "đảm"), ("bảo", "đảm")),
                (("hữu", "ít"), ("hữu", "ích")),
                (("nghĩ", "mát"), ("nghỉ", "mát")),
                (("sữ", "lý"), ("xử", "lý")),
            }
        },
    }
    args.summary.write_text(
        json.dumps(summary, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"[write] {args.out}: {len(entries):,} entry / {summary['size_bytes'] / 1024:.0f} KB")
    print(json.dumps(summary["classic_cases"], ensure_ascii=False))


if __name__ == "__main__":
    main()
