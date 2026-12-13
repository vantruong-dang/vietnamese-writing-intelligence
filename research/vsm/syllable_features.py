"""Đặc trưng âm tiết tiếng Việt thuần Python (không phụ thuộc torch).

Tách khỏi model để có thể chạy oracle test trên toàn miền bảng
âm đầu × vần × thanh điệu thay vì chỉ vài ví dụ chọn tay.

Quy ước:
- `âm đầu` (onset) là phụ âm đầu, có thể là cụm 2–3 chữ.
- `vần` (rime) là phần còn lại sau âm đầu, gồm âm đệm, âm chính và âm cuối.
- `thanh điệu` (tone): 0 ngang, 1 huyền, 2 sắc, 3 ngã, 4 hỏi, 5 nặng.
"""

from __future__ import annotations

import unicodedata
from typing import Dict, List, Optional, Tuple

# Sắp xếp dài -> ngắn để "ngh" thắng "ng", "gi" thắng "g".
ONSETS: Tuple[str, ...] = (
    "ngh", "ng", "nh", "ch", "tr", "th", "ph", "kh", "gi", "qu", "gh",
    "b", "c", "d", "đ", "g", "h", "k", "l", "m", "n", "p", "q", "r", "s",
    "t", "v", "x", "",
)
ONSET_TO_ID: Dict[str, int] = {onset: idx for idx, onset in enumerate(ONSETS)}

# Nguyên âm cơ bản (đã bỏ dấu thanh). Dùng để quyết định "gi" là âm đầu hay
# "i" là âm chính: "già" -> gi + à, nhưng "gìn" -> g + ìn.
VOWELS = frozenset("aăâeêioôơuưy")

TONE_MARKS: Dict[str, int] = {
    "\u0300": 1,  # huyền
    "\u0301": 2,  # sắc
    "\u0303": 3,  # ngã
    "\u0309": 4,  # hỏi
    "\u0323": 5,  # nặng
}

RIME_MAX = 11
_RIME_ALPHABET = "abcdefghijklmnopqrstuvwxyz0123456789ăâđêôơư"
RIME_CHAR_TO_ID: Dict[str, int] = {"<pad>": 0, "<unk>": 1}
for _idx, _ch in enumerate(_RIME_ALPHABET):
    RIME_CHAR_TO_ID[_ch] = _idx + 2

_VIETNAMESE_LETTERS = set(
    "aăâbcdđeêghiklmnoôơpqrstuưvxy"
    "àáảãạằắẳẵặầấẩẫậèéẻẽẹềếểễệìíỉĩịòóỏõọồốổỗộờớởỡợùúủũụừứửữựỳýỷỹỵ"
)

N_SHAPE_FLAGS = 8
_SEPARATOR_CHARS = set("._-/:\\@#$%`")


def strip_tone(token: str) -> Tuple[str, int]:
    """Trả (chuỗi đã bỏ dấu thanh, mã thanh điệu). Không đổi mặt chữ gốc."""
    nfd = unicodedata.normalize("NFD", token)
    base_chars: List[str] = []
    tone = 0
    for ch in nfd:
        mark = TONE_MARKS.get(ch)
        if mark is not None:
            tone = tone or mark
        else:
            base_chars.append(ch)
    return unicodedata.normalize("NFC", "".join(base_chars)).lower(), tone


def split_onset(base: str) -> Tuple[str, str]:
    """Tách âm đầu khỏi vần trên chuỗi đã bỏ dấu thanh.

    Quy tắc "gi": `i` thuộc âm đầu chỉ khi phía sau nó là một nguyên âm
    (`già`, `giữ`, `giếng`). Khi `i` đứng cuối hoặc trước phụ âm (`gì`, `gìn`)
    thì `i` là âm chính: âm đầu là `g`.
    """
    onset = ""
    for candidate in ONSETS:
        if base.startswith(candidate):
            onset = candidate
            break
    rest = base[len(onset):]
    if onset == "gi" and (not rest or rest[0] not in VOWELS):
        return "g", "i" + rest
    return onset, rest


def decompose_syllable(token: str) -> Tuple[str, str, int]:
    """Tách token thành (âm đầu, vần, thanh điệu), bảo toàn mặt chữ OOV."""
    base, tone = strip_tone(token)
    onset, rime = split_onset(base)
    if not rime:
        # Token chỉ gồm âm đầu (ký tự lạ, chữ đơn): dồn hết vào vần.
        return "", base, tone
    return onset, rime, tone


_TONE_MARK_BY_ID = {tone: mark for mark, tone in TONE_MARKS.items()}


_QUALITY_VOWELS = set("ăâêôơư")


def with_tone(base: str, tone: int) -> str:
    """Gắn thanh điệu theo đúng quy tắc đặt dấu tiếng Việt.

    - Ưu tiên nguyên âm có dấu chất lượng (ă â ê ô ơ ư): ``sửa``, ``đường``.
    - Có âm cuối: đặt ở nguyên âm chính cuối: ``toán``, ``hoàn``.
    - Không âm cuối, >=3 nguyên âm: đặt ở giữa: ``ngoài``, ``người``.
    - Không âm cuối, 2 nguyên âm: đặt ở nguyên âm đầu: ``hòa``, ``sửa``.
    """
    if tone == 0:
        return unicodedata.normalize("NFC", base)
    chars = list(unicodedata.normalize("NFC", base))
    if not chars:
        return _TONE_MARK_BY_ID[tone]
    vowels = [idx for idx, ch in enumerate(chars) if ch in VOWELS]
    if vowels:
        marked = [idx for idx in vowels if chars[idx] in _QUALITY_VOWELS]
        has_coda = any(ch not in VOWELS for ch in chars[vowels[-1] + 1 :])
        if marked:
            index = marked[-1]
        elif has_coda:
            index = vowels[-1]
        elif len(vowels) >= 3:
            index = vowels[len(vowels) // 2]
        else:
            index = vowels[0]
    else:
        index = len(chars) - 1
    decomposed = list(unicodedata.normalize("NFD", chars[index]))
    decomposed.append(_TONE_MARK_BY_ID[tone])
    chars[index] = unicodedata.normalize("NFC", "".join(decomposed))
    return unicodedata.normalize("NFC", "".join(chars))


def swap_tone(token: str, from_tone: int, to_tone: int) -> Optional[str]:
    """Đổi thanh điệu tại đúng vị trí dấu cũ (giữ nguyên chỗ đặt dấu)."""
    chars = list(unicodedata.normalize("NFD", token))
    index = next(
        (i for i, ch in enumerate(chars) if TONE_MARKS.get(ch) == from_tone), None
    )
    if index is None:
        return None
    chars[index] = _TONE_MARK_BY_ID[to_tone]
    return unicodedata.normalize("NFC", "".join(chars))


def shape_flags(token: str) -> List[float]:
    """Cờ hình dạng bảo toàn dấu hiệu code/tên riêng/số mà không cần char-CNN."""
    letters = [ch for ch in token if ch.isalpha()]
    has_upper = any(ch.isupper() for ch in token)
    has_lower = any(ch.islower() for ch in token)
    non_vietnamese = any(
        ch.isalpha() and ch.lower() not in _VIETNAMESE_LETTERS for ch in token
    )
    return [
        float(any(ch.isdigit() for ch in token)),
        float(any(ch in _SEPARATOR_CHARS for ch in token)),
        float(len(letters) > 1 and all(ch.isupper() for ch in letters)),
        float(bool(token) and token[0].isupper()),
        float(has_upper and has_lower and len(letters) > 1),
        float(non_vietnamese),
        min(len(token), 15) / 15.0,
        float(not token.isascii()),
    ]
