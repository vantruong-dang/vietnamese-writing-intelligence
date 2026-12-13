"""Oracle test cho syllable_features.py (không cần torch).

Chạy::

    python research/vsm/test_syllable_features.py

Nguyên tắc: kiểm chứng trên toàn miền bảng (mọi âm đầu × vần × thanh điệu),
không chỉ vài ví dụ chọn tay. Bất biến khứ hồi: với mọi token,
`onset + rime` phải bằng đúng mặt chữ đã bỏ dấu thanh, và thanh điệu phải
được bảo toàn qua vòng tách - ghép.
"""

from __future__ import annotations

from syllable_features import (
    ONSETS,
    VOWELS,
    decompose_syllable,
    shape_flags,
    split_onset,
    strip_tone,
    with_tone,
)

# Tập vần bao phủ đủ các dạng hợp lệ phổ biến (mở, nửa mở, đóng, có âm đệm).
RIMES = (
    "", "a", "ac", "ach", "am", "an", "ang", "anh", "ao", "ap", "at", "au", "ay",
    "ăc", "ăm", "ăn", "ăng", "ăp", "ăt", "ây",
    "âc", "âm", "ân", "âng", "âp", "ât", "âu", "ây",
    "e", "ec", "em", "en", "eng", "eo", "ep", "et",
    "ê", "êch", "êm", "ên", "ênh", "êp", "êt", "êu",
    "i", "ia", "ich", "im", "in", "inh", "ip", "it", "iu",
    "o", "oa", "oac", "oach", "oai", "oam", "oan", "oang", "oanh", "oap",
    "oat", "oay", "oc", "oe", "oeng", "oet", "oi", "om", "on", "ong", "op",
    "ot", "ô", "ôc", "ôi", "ôm", "ôn", "ông", "ôp", "ôt",
    "ơ", "ơi", "ơm", "ơn", "ơp", "ơt", "ơu",
    "u", "ua", "uân", "uât", "uc", "ui", "um", "un", "ung", "up", "ut",
    "uy", "uya", "uych", "uynh", "uyt",
    "ư", "ưa", "ưc", "ưi", "ưm", "ưn", "ưng", "ưp", "ưt", "ưu",
    "ươc", "ươi", "ươm", "ươn", "ương", "ươp", "ươt", "ươu",
    "y", "yên", "yênh", "yêt",
)

def test_roundtrip_over_full_domain() -> None:
    checked = 0
    for onset in ONSETS:
        for rime in RIMES:
            for tone in range(6):
                token = with_tone(onset + rime, tone)
                out_onset, out_rime, out_tone = decompose_syllable(token)
                base, expected_tone = strip_tone(token)
                assert out_onset + out_rime == base, (
                    f"Mất mặt chữ: {token!r} -> {out_onset!r}+{out_rime!r} != {base!r}"
                )
                assert out_tone == expected_tone == tone, (
                    f"Sai thanh: {token!r} -> {out_tone} (mong {tone})"
                )
                checked += 1
    print(f"  roundtrip toàn miền: {checked:,} tổ hợp OK")


def test_gi_class() -> None:
    """i thuộc âm đầu khi phía sau là nguyên âm; ngược lại i là âm chính."""
    for rime in RIMES:
        onset, out_rime = split_onset("gi" + rime)
        if rime and rime[0] in VOWELS:
            assert (onset, out_rime) == ("gi", rime), f"già-class sai: gi{rime}"
        else:
            assert (onset, out_rime) == ("g", "i" + rime), f"gì-class sai: gi{rime}"

    expected = {
        "gì": ("g", "i"),
        "gìn": ("g", "in"),
        "giếng": ("gi", "êng"),
        "giữ": ("gi", "ư"),
        "già": ("gi", "a"),
    }
    for token, want in expected.items():
        got = decompose_syllable(token)[:2]
        assert got == want, f"{token}: {got} != {want}"
    print(f"  lớp 'gi': {len(RIMES)} vần + {len(expected)} ca cụ thể OK")


def test_qu_and_special_cases() -> None:
    expected = {
        "quý": ("qu", "y"),
        "quá": ("qu", "a"),
        "quyền": ("qu", "yên"),
        "của": ("c", "ua"),
        "nghĩa": ("ngh", "ia"),
        "thuỷ": ("th", "uy"),
        "đường": ("đ", "ương"),
    }
    for token, want in expected.items():
        got = decompose_syllable(token)[:2]
        assert got == want, f"{token}: {got} != {want}"
    print(f"  qu/đặc thù: {len(expected)} ca OK")


def test_oov_telex_tokens_are_distinguishable() -> None:
    tokens = ["dduowjc", "khôg", "thõa", "chuyệ", "nguoiwf"]
    signatures = {
        token: (decompose_syllable(token), tuple(shape_flags(token)))
        for token in tokens
    }
    assert len(set(signatures.values())) == len(tokens), (
        f"OOV bị gộp làm một: {signatures}"
    )
    # Không token nào rơi về vector rỗng hoàn toàn.
    for token, ((onset, rime, tone), flags) in signatures.items():
        assert onset or rime, token
        assert any(flags), token
    print(f"  OOV Telex: {len(tokens)} token phân biệt OK")


def test_shape_flags_preserve_code_signals() -> None:
    code = shape_flags("chrome.storage.local")
    version = shape_flags("v0.4.0")
    plain = shape_flags("học")
    assert code[1] == 1.0, "phải nhận dấu phân cách của code"
    assert version[0] == 1.0, "phải nhận chữ số của version"
    assert plain[0] == 0.0 and plain[1] == 0.0
    assert plain[7] == 1.0, "tiếng Việt có dấu phải nhận cờ non-ASCII"
    print("  shape flags: code/version/tiếng Việt OK")


def main() -> None:
    tests = (
        test_roundtrip_over_full_domain,
        test_gi_class,
        test_qu_and_special_cases,
        test_oov_telex_tokens_are_distinguishable,
        test_shape_flags_preserve_code_signals,
    )
    for test in tests:
        print(f"[test] {test.__name__}")
        test()
    print("TẤT CẢ PASS")


if __name__ == "__main__":
    main()
