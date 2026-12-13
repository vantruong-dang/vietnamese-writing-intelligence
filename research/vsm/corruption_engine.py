"""Structured Corruption Engine: sinh benchmark JSONL 4 lát cắt cho VWI.

Mỗi mẫu giữ **cả văn bản lẫn tọa độ ký tự** (char_start/char_end, tính bằng
Unicode code point trên chuỗi NFC) để `vwi.exe` (Rust `char`) và mô hình
PyTorch chấm trên cùng một hệ tọa độ.

Lát cắt::

    vsec_real            lỗi thật từ VSEC (cần --vsec-jsonl)
    synthetic_vi_hard    lỗi tổng hợp có nhãn error_type
    hard_neg_tech        câu sạch từ repo VWI + code/path/version
    domain_nd30_qd1989   câu sạch NĐ 30 / QĐ 1989 (+ lỗi nhẹ ở phần nhiễu)

Sinh dữ liệu::

    python research/vsm/corruption_engine.py --out research/vsm/data/benchmark

Kiểm chứng bất biến::

    python research/vsm/corruption_engine.py --self-test
"""

from __future__ import annotations

import argparse
import difflib
import json
import random
import re
import unicodedata
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

from syllable_features import (
    decompose_syllable,
    split_onset,
    strip_tone,
    swap_tone,
    with_tone,
)

# ---------------------------------------------------------------------------
# 1. Schema
# ---------------------------------------------------------------------------


@dataclass
class ErrorLabel:
    char_start: int
    char_end: int
    wrong: str
    gold: str
    error_type: str


@dataclass
class Sample:
    id: str
    slice: str
    register: str
    text: str
    errors: List[ErrorLabel] = field(default_factory=list)
    scenario: str = "SINGLE"

    def to_json(self) -> Dict[str, object]:
        payload = asdict(self)
        payload["errors"] = [asdict(error) for error in self.errors]
        return payload


# ---------------------------------------------------------------------------
# 2. Ma trận lỗi tiếng Việt
# ---------------------------------------------------------------------------

ONSET_GROUPS: Tuple[Tuple[str, ...], ...] = (
    ("s", "x"),
    ("ch", "tr"),
    ("l", "n"),
    ("r", "d", "gi"),
    ("c", "k", "q"),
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
)

# Hàng phím QWERTY cho lỗi gõ thật.
QWERTY_NEIGHBORS: Dict[str, str] = {
    "q": "w", "w": "q", "a": "s", "s": "a", "z": "x", "x": "z",
    "e": "r", "r": "e", "d": "f", "f": "d", "c": "v", "v": "c",
    "t": "y", "y": "t", "g": "h", "h": "g", "b": "n", "n": "b",
    "u": "i", "i": "u", "j": "k", "k": "j", "m": "n",
    "o": "p", "p": "o", "l": "k",
}

ERROR_TYPES = (
    "ONSET_CONFUSION",
    "TONE_HOI_NGA",
    "RIME_CONFUSION",
    "TELEX_TYPO",
)

# Lỗi "real-word": mặt chữ kết quả vẫn là một âm tiết/từ tiếng Việt hợp lệ,
# nên mô hình không thể dựa vào tín hiệu "token lạ" để bắt lỗi.
REAL_WORD_ERROR_TYPES = (
    "REAL_TONE_DROP_SWAP",
    "REAL_VOWEL_CODA_DROP",
    "REAL_UO_SWAP",
)

ALL_ERROR_TYPES = ERROR_TYPES + REAL_WORD_ERROR_TYPES

_TOKEN_OR_SPACE = re.compile(r"\S+|\s+")

_LEXICON: set[str] = set()


def load_lexicon(path: Path) -> set[str]:
    """Từ vựng tiếng Việt (Viet74K): tách cả cụm nhiều từ thành từng âm tiết."""
    words: set[str] = set()
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        line = line.strip()
        if not line:
            continue
        for part in re.split(r"[\s\-]+", line):
            if part:
                words.add(part.lower())
    return words


def set_lexicon(words: Iterable[str]) -> None:
    global _LEXICON
    _LEXICON = {word.strip().lower() for word in words if word.strip()}


def _is_valid_real_word(candidate: str, original: str) -> bool:
    if candidate == original or not candidate.isalpha():
        return False
    candidate = unicodedata.normalize("NFC", candidate)
    if not _LEXICON:
        return True
    return candidate.lower() in _LEXICON


def _preserve_case(original: str, replacement: str) -> str:
    if original[:1].isupper():
        return replacement[:1].upper() + replacement[1:]
    return replacement


def corrupt_onset(token: str, rng: random.Random) -> Optional[str]:
    onset, rime, tone = decompose_syllable(token)
    for group in ONSET_GROUPS:
        if onset in group:
            others = [other for other in group if other != onset]
            new_onset = rng.choice(others)
            return with_tone(new_onset + rime, tone)
    return None


def corrupt_tone(token: str, rng: random.Random) -> Optional[str]:
    _, tone = strip_tone(token)
    if tone not in (3, 4):
        return None
    return swap_tone(token, tone, 4 if tone == 3 else 3)


def corrupt_rime(token: str, rng: random.Random) -> Optional[str]:
    onset, rime, tone = decompose_syllable(token)
    for group in RIME_GROUPS:
        if rime in group:
            others = [other for other in group if other != rime]
            return with_tone(onset + rng.choice(others), tone)
    return None


def corrupt_telex(token: str, rng: random.Random) -> Optional[str]:
    base, tone = strip_tone(token)
    variants: List[str] = []
    if tone:
        variants.append(unicodedata.normalize("NFC", base))  # mất dấu
    if len(token) > 2:
        variants.append(token + token[-1])  # lặp phím
        variants.append(token[:-1])        # mất phím
    last = token[-1].lower()
    if last in QWERTY_NEIGHBORS:
        variants.append(token[:-1] + QWERTY_NEIGHBORS[last])  # phím kề
    variants = [v for v in variants if v and v != token]
    return rng.choice(variants) if variants else None


def corrupt_tone_realword(token: str, rng: random.Random) -> Optional[str]:
    """Mất dấu hoặc đổi sang thanh khác, miễn kết quả là từ tiếng Việt hợp lệ."""
    base, tone = strip_tone(token)
    candidates = []
    if tone:
        candidates.append(with_tone(base, 0))
    for other in range(6):
        if other != tone:
            candidates.append(with_tone(base, other))
    candidates = list(
        dict.fromkeys(c for c in candidates if _is_valid_real_word(c, token))
    )
    return rng.choice(candidates) if candidates else None


def corrupt_vowel_coda_drop(token: str, rng: random.Random) -> Optional[str]:
    """Rớt đúng 1 ký tự (nguyên âm/âm cuối), miễn kết quả là từ hợp lệ."""
    candidates = []
    for idx in range(len(token)):
        candidate = unicodedata.normalize("NFC", token[:idx] + token[idx + 1 :])
        if _is_valid_real_word(candidate, token):
            candidates.append(candidate)
    candidates = list(dict.fromkeys(candidates))
    return rng.choice(candidates) if candidates else None


def corrupt_uo_swap(token: str, rng: random.Random) -> Optional[str]:
    """Đổi ư ↔ ơ (uw/ow), miễn kết quả là từ hợp lệ."""
    candidates = []
    if "ư" in token:
        candidates.append(token.replace("ư", "ơ", 1))
    if "ơ" in token:
        candidates.append(token.replace("ơ", "ư", 1))
    candidates = list(
        dict.fromkeys(c for c in candidates if _is_valid_real_word(c, token))
    )
    return rng.choice(candidates) if candidates else None


CORRUPTORS = {
    "ONSET_CONFUSION": corrupt_onset,
    "TONE_HOI_NGA": corrupt_tone,
    "RIME_CONFUSION": corrupt_rime,
    "TELEX_TYPO": corrupt_telex,
}

REAL_WORD_CORRUPTORS = {
    "REAL_TONE_DROP_SWAP": corrupt_tone_realword,
    "REAL_VOWEL_CODA_DROP": corrupt_vowel_coda_drop,
    "REAL_UO_SWAP": corrupt_uo_swap,
}

ALL_CORRUPTORS = {**CORRUPTORS, **REAL_WORD_CORRUPTORS}


def is_corruptible(token: str) -> bool:
    """Chỉ âm tiết chữ thuần, không phải token code/số/tên riêng viết hoa."""
    if len(token) < 2 or not token.isalpha():
        return False
    if token[:1].isupper():
        return False
    return all(ch.isalpha() for ch in token)


def _apply(token: str, error_type: str, rng: random.Random) -> Optional[Tuple[str, str]]:
    corrupted = ALL_CORRUPTORS[error_type](token, rng)
    if corrupted is None or corrupted == token:
        return None
    return _preserve_case(token, corrupted), error_type


# ---------------------------------------------------------------------------
# 3. Sinh mẫu
# ---------------------------------------------------------------------------


def corrupt_sentence(
    text: str,
    error_types: Sequence[str],
    rng: random.Random,
    scenario: str = "SINGLE",
) -> Optional[Tuple[str, List[ErrorLabel]]]:
    """Áp các lỗi lên các token khác nhau; trả (văn bản mới, nhãn lỗi)."""
    parts = _TOKEN_OR_SPACE.findall(text)
    token_indices = [
        idx for idx, part in enumerate(parts) if part.strip() and is_corruptible(part)
    ]
    if len(token_indices) < len(error_types):
        return None

    chosen: Dict[int, Tuple[str, str]] = {}
    if scenario == "ADJACENT_DOUBLE":
        # Chỉ nhận 2 token sát nhau (giữa chúng chỉ có khoảng trắng).
        adjacent = [
            (left, right)
            for left, right in zip(token_indices, token_indices[1:])
            if right == left + 2
        ]
        rng.shuffle(adjacent)
        for left, right in adjacent:
            first = _apply(parts[left], error_types[0], rng)
            second = _apply(parts[right], error_types[1], rng)
            if first is not None and second is not None:
                chosen = {left: first, right: second}
                break
        if not chosen:
            return None
    else:
        remaining = list(token_indices)
        rng.shuffle(remaining)
        for error_type in error_types:
            for pos in list(remaining):
                applied = _apply(parts[pos], error_type, rng)
                if applied is not None:
                    chosen[pos] = applied
                    remaining.remove(pos)
                    break

    output: List[str] = []
    errors: List[ErrorLabel] = []
    offset = 0
    for idx, part in enumerate(parts):
        if idx in chosen:
            new_token, error_type = chosen[idx]
            errors.append(
                ErrorLabel(offset, offset + len(new_token), new_token, part, error_type)
            )
            part = new_token
        output.append(part)
        offset += len(part)

    if not errors:
        return None
    errors.sort(key=lambda error: error.char_start)
    # Không cho phép 2 lỗi chồng lấn.
    for left, right in zip(errors, errors[1:]):
        if left.char_end > right.char_start:
            return None
    return "".join(output), errors


def clean_sentences(repo_root: Optional[Path]) -> List[str]:
    """Câu văn sạch từ repo để làm hard negatives và nguồn corruption."""
    from text_corpus import clean_corpus

    return clean_corpus(repo_root)


def build_hard_neg(sentences: Sequence[str], limit: int = 800) -> List[Sample]:
    samples = []
    for idx, text in enumerate(sentences[:limit]):
        samples.append(
            Sample(
                id=f"neg_{idx:04d}",
                slice="hard_neg_tech",
                register="general",
                text=text,
                errors=[],
            )
        )
    return samples


def build_domain(
    sentences: Sequence[str], rng: random.Random, limit: int = 40
) -> List[Sample]:
    from text_corpus import STANDARDS_CLEAN

    # Ưu tiên câu thật sự là tiếng Việt (có dấu) thay vì dòng README tiếng Anh.
    vietnamese = [
        s
        for s in sentences
        if len(s) > 40 and sum(1 for ch in s if ord(ch) > 127) >= 3
    ]
    domain_sentences = list(dict.fromkeys(list(STANDARDS_CLEAN) + vietnamese))[:limit]

    samples = []
    for idx, text in enumerate(domain_sentences):
        register = "administrative" if idx % 2 == 0 else "education"
        samples.append(
            Sample(
                id=f"dom_{idx:04d}",
                slice="domain_nd30_qd1989",
                register=register,
                text=text,
                errors=[],
            )
        )
        # Thêm bản nhiễu nhẹ để đo cả recall lẫn FPR trong ngữ cảnh chuyên ngành.
        if idx % 2 == 0:
            for error_type in (
                "TONE_HOI_NGA",
                "ONSET_CONFUSION",
                "RIME_CONFUSION",
                "TELEX_TYPO",
            ):
                corrupted = corrupt_sentence(text, [error_type], rng)
                if corrupted:
                    new_text, errors = corrupted
                    samples.append(
                        Sample(
                            id=f"dom_{idx:04d}_err",
                            slice="domain_nd30_qd1989",
                            register=register,
                            text=new_text,
                            errors=errors,
                        )
                    )
                    break
    return samples


def build_synthetic(
    sentences: Sequence[str], count: int, rng: random.Random
) -> List[Sample]:
    pool = [s for s in sentences if len(s) > 30]
    if not pool:
        return []

    samples: List[Sample] = []
    error_types = list(ERROR_TYPES)
    attempts = 0
    while len(samples) < count and attempts < count * 40:
        attempts += 1
        text = rng.choice(pool)
        roll = rng.random()

        if roll < 0.15:
            # 2 lỗi liền kề: bài test "đo ni đóng giày" cho tinh chỉnh lặp.
            error_types_pair = [rng.choice(error_types), rng.choice(error_types)]
            result = corrupt_sentence(text, error_types_pair, rng, "ADJACENT_DOUBLE")
            scenario = "ADJACENT_DOUBLE"
        else:
            result = corrupt_sentence(text, [rng.choice(error_types)], rng)
            scenario = "SINGLE"

        if result is None:
            continue
        new_text, errors = result
        samples.append(
            Sample(
                id=f"syn_{len(samples):04d}",
                slice="synthetic_vi_hard",
                register="general",
                text=new_text,
                errors=errors,
                scenario=scenario,
            )
        )
    return samples


_PAIR_KEYS = (("wrong", "correct"), ("input", "output"), ("src", "tgt"))


def build_vsec(
    pairs_path: Path, rng: random.Random, limit: int = 1500
) -> List[Sample]:
    """VSEC (hoặc bất kỳ JSONL cặp sai/đúng): chỉ nhận span 1-1 âm tiết."""
    samples: List[Sample] = []
    for line_no, line in enumerate(pairs_path.read_text(encoding="utf-8").splitlines()):
        line = line.strip()
        if not line:
            continue
        row = json.loads(line)
        pair = next(
            ((row[w], row[c]) for w, c in _PAIR_KEYS if w in row and c in row), None
        )
        if pair is None:
            continue
        wrong, correct = pair
        wrong_tokens = re.findall(r"\S+", wrong)
        correct_tokens = re.findall(r"\S+", correct)
        matcher = difflib.SequenceMatcher(
            a=wrong_tokens, b=correct_tokens, autojunk=False
        )
        errors: List[ErrorLabel] = []
        offset = 0
        positions: Dict[int, int] = {}
        for idx, match in enumerate(re.finditer(r"\S+", wrong)):
            positions[idx] = match.start()
        for tag, i1, i2, j1, j2 in matcher.get_opcodes():
            if tag != "replace" or (i2 - i1) != 1 or (j2 - j1) != 1:
                continue
            start = positions[i1]
            end = start + len(wrong_tokens[i1])
            errors.append(
                ErrorLabel(
                    start, end, wrong_tokens[i1], correct_tokens[j1], "REAL_WRITER"
                )
            )
        if errors:
            samples.append(
                Sample(
                    id=f"vsec_{line_no:05d}",
                    slice="vsec_real",
                    register="general",
                    text=wrong,
                    errors=errors,
                )
            )
    rng.shuffle(samples)
    return samples[:limit]


# ---------------------------------------------------------------------------
# 4. Xuất file
# ---------------------------------------------------------------------------


def write_jsonl(path: Path, samples: Iterable[Sample]) -> int:
    path.parent.mkdir(parents=True, exist_ok=True)
    count = 0
    with path.open("w", encoding="utf-8", newline="\n") as handle:
        for sample in samples:
            handle.write(json.dumps(sample.to_json(), ensure_ascii=False) + "\n")
            count += 1
    return count


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--out", type=Path, default=Path(__file__).resolve().parent / "data" / "benchmark"
    )
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--synthetic", type=int, default=1000)
    parser.add_argument("--seed", type=int, default=7)
    parser.add_argument("--vsec-jsonl", type=Path, default=None)
    parser.add_argument("--vsec-limit", type=int, default=1500)
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()

    if args.self_test:
        self_test()
        return

    rng = random.Random(args.seed)
    sentences = clean_sentences(args.repo_root)

    slices: Dict[str, List[Sample]] = {
        "hard_neg_tech": build_hard_neg(sentences),
        "domain_nd30_qd1989": build_domain(sentences, rng),
        "synthetic_vi_hard": build_synthetic(sentences, args.synthetic, rng),
    }
    if args.vsec_jsonl is not None:
        slices["vsec_real"] = build_vsec(args.vsec_jsonl, rng, args.vsec_limit)
    else:
        print("[skip] vsec_real: chưa có --vsec-jsonl")

    manifest = {}
    for name, samples in slices.items():
        path = args.out / f"{name}.jsonl"
        count = write_jsonl(path, samples)
        n_errors = sum(len(sample.errors) for sample in samples)
        manifest[name] = {"samples": count, "errors": n_errors}
        print(f"[write] {path}: {count:,} mẫu / {n_errors:,} lỗi")

    (args.out / "manifest.json").write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )


# ---------------------------------------------------------------------------
# 5. Self-test bất biến
# ---------------------------------------------------------------------------


def self_test() -> None:
    rng = random.Random(0)
    text = "Hôm nay chúng tôi kiểm tra lại hồ sơ gửi về văn phòng tỉnh."

    for error_type in ERROR_TYPES:
        for _ in range(200):
            result = corrupt_sentence(text, [error_type], rng)
            if result is None:
                continue
            corrupted, errors = result
            for error in errors:
                # Bất biến 1: span trên văn bản mới khớp đúng chuỗi 'wrong'.
                assert corrupted[error.char_start:error.char_end] == error.wrong, (
                    error_type, corrupted, error
                )
                # Bất biến 2: gold khác wrong và vẫn là token gốc.
                assert error.gold != error.wrong
                # Bất biến 3: offset nằm trong biên.
                assert 0 <= error.char_start < error.char_end <= len(corrupted)

    # Khứ hồi: bỏ các lỗi (thay 'wrong' bằng 'gold' từ cuối lên) phải ra văn bản gốc.
    for _ in range(300):
        ops = [rng.choice(ERROR_TYPES) for _ in range(rng.randint(1, 2))]
        result = corrupt_sentence(text, ops, rng)
        if result is None:
            continue
        corrupted, errors = result
        restored = corrupted
        for error in sorted(errors, key=lambda e: -e.char_start):
            restored = (
                restored[: error.char_start]
                + error.gold
                + restored[error.char_end:]
            )
        assert restored == text, (corrupted, errors, restored, text)

    # Real-word corruptors cần lexicon; dùng bộ nhỏ để kiểm tra bất biến.
    set_lexicon(
        {
            "dùng", "dung", "máy", "mày", "hãng", "hang", "kỷ", "kỹ",
            "giữa", "giữ", "chức", "chứ", "sử", "sở", "từ", "tự",
        }
    )
    real_text = "dùng máy hãng kỷ giữa chức sử từ"
    for error_type in REAL_WORD_ERROR_TYPES:
        for _ in range(200):
            result = corrupt_sentence(real_text, [error_type], rng)
            if result is None:
                continue
            corrupted, errors = result
            for error in errors:
                assert corrupted[error.char_start:error.char_end] == error.wrong, (
                    error_type, corrupted, error
                )
                assert error.gold != error.wrong
                assert _is_valid_real_word(error.wrong, error.gold), (
                    error_type, error
                )
    set_lexicon(())

    print("SELF-TEST PASS: span khớp, offset hợp lệ, khứ hồi về văn bản gốc")


if __name__ == "__main__":
    main()
