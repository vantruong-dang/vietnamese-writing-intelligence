"""Nguồn văn bản sạch dùng chung cho benchmark và corruption engine.

Thuần Python (không torch): đọc repo VWI để lấy câu văn sạch làm
hard-negative và làm nguyên liệu sinh lỗi.
"""

from __future__ import annotations

import re
from pathlib import Path
from typing import List, Optional, Tuple

# 10 câu viết tay; phần lớn hard-negative đến từ chính repo.
TECHNICAL_NEGATIVES: Tuple[str, ...] = (
    "Đặt vwi-cli.exe tại D:\\Tools\\VWI\\vwi-cli.exe và chạy lệnh.",
    "Cấu hình chrome.storage.local với key vwiEnableContextHints.",
    "Bản v0.4.0 so với v0.3.2 khác nhau ở context hints.",
    "Gọi tools.opencode.session.move({ sessionID, directory }).",
    "Trong Rust, use crate::unicode_utils::{normalize_nfc, CharOffsetMap};",
    "Công thức $f(x) = \\frac{1}{1 + e^{-x}}$ được dùng trong bigram.",
    "Hàm `split_text_chunks(text, MAX_CHUNK_BYTES)` cắt theo ranh giới câu.",
    "Tệp manifest.json khai báo version 0.3.2 và permissions storage.",
    "Đường dẫn C:\\Users\\Admin\\.local\\share\\opencode chứa worktree.",
    "Dùng --register education cho Quyết định 1989, và --register administrative cho Nghị định 30.",
)

# Câu sạch lấy tinh thần NĐ 30 / QĐ 1989: dùng làm hard-negative hành chính.
STANDARDS_CLEAN: Tuple[str, ...] = (
    "Căn cứ Luật Tổ chức chính quyền địa phương; xét đề nghị của Ủy ban nhân dân tỉnh, Thủ tướng Chính phủ ban hành Nghị định này.",
    "Điều 1. Phạm vi điều chỉnh: Nghị định này quy định về công tác văn thư, thể thức và kỹ thuật trình bày văn bản hành chính.",
    "Hà Nội, ngày 05 tháng 3 năm 2020.",
    "Chương trình sách giáo khoa sử dụng cách đặt dấu thanh trên âm chính của âm tiết.",
    "Thành phố Hồ Chí Minh và Thủ đô Hà Nội là hai đô thị đặc biệt của cả nước.",
    "Quận 1 và Phường Điện Biên Phủ là địa danh được viết hoa đúng quy định.",
    "Bộ Giáo dục và Đào tạo hướng dẫn các cơ sở giáo dục triển khai thực hiện.",
    "Ủy ban nhân dân tỉnh Sơn La đã ban hành kế hoạch phát triển kinh tế - xã hội.",
)

_ERROR_MARKERS = (
    "Sai:", "SAI:", "✗", "❌", "→", "không đúng", "Wrong:", "Bad:",
    "assert!", "vec![", "unwrap(", "expect(",
)
_QUOTE_MARKERS = ("`", '"', "“", "”", "«", "»")


def repo_hard_negatives(repo_root: Optional[Path], limit: int = 800) -> List[str]:
    """Lấy câu văn sạch từ chính repo (README, tài liệu pháp lý, docstring Rust).

    Mục đích: FPR phải đo trên phân bố token kỹ thuật mà extension thực sự gặp,
    không phải vài câu viết tay.
    """
    if repo_root is None or not repo_root.exists():
        return []

    sources = [repo_root / name for name in ("README.md", "PRIVACY.md", "CONTRIBUTING.md")]
    sources += sorted((repo_root / "crates").rglob("*.rs"))

    sentences: List[str] = []
    seen: set[str] = set()
    for path in sources:
        if not path.exists():
            continue
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        for line in text.splitlines():
            line = line.strip()
            if path.suffix == ".rs":
                if not (line.startswith("///") or line.startswith("//!")):
                    continue
                line = line.lstrip("/! ").strip()
            if len(line) < 30 or len(line) > 220:
                continue
            if any(marker in line for marker in _ERROR_MARKERS + _QUOTE_MARKERS):
                continue
            for sentence in re.split(r"(?<=[.!?])\s+", line):
                sentence = sentence.strip()
                if len(sentence) < 30 or sentence in seen:
                    continue
                seen.add(sentence)
                sentences.append(sentence)
                if len(sentences) >= limit:
                    return sentences
    return sentences


def clean_corpus(repo_root: Optional[Path]) -> List[str]:
    """Toàn bộ câu sạch dùng chung (repo + chuẩn hành chính + câu kỹ thuật)."""
    sentences: List[str] = []
    if repo_root is not None:
        sentences.extend(repo_hard_negatives(repo_root))
    sentences.extend(STANDARDS_CLEAN)
    sentences.extend(TECHNICAL_NEGATIVES)
    return list(dict.fromkeys(sentences))
