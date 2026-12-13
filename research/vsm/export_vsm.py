"""Xuất checkpoint PlainTransformer + CandidateScorer ra `.vsm` v1.

Đặc tả: `VSM_V1_SPEC.md`. Kèm `parity_vectors.json` để test Python ↔ Rust.

Chạy::

    python research/vsm/export_vsm.py \
      --checkpoint research/vsm/data/ab_long/d2_transformer_w0.25_s0/step_9000.pt \
      --out research/vsm/data/vsm/d2.vsm \
      --default-tau 0.7342
"""

from __future__ import annotations

import argparse
import json
import struct
import zlib
from pathlib import Path
from typing import Dict, List, Sequence, Tuple

import torch

import benchmark_colab as bc
from model_loopattnres import VsmConfig, featurize_tokens
from syllable_features import ONSETS, RIME_CHAR_TO_ID, TONE_MARKS

MAGIC = b"VSM1"
FORMAT_VERSION = 1
ARCH_ID = 1
HEADER_SIZE = 64
ALIGN = 16

HEADER = struct.Struct("<4sHHIIHHHHHHHHHHfff16s")

EMBEDDING_INT8 = {
    "embedding.token.weight",
    "embedding.onset.weight",
    "embedding.tone.weight",
    "embedding.rime_char.weight",
}

PARITY_PAIRS: Tuple[Tuple[str, str], ...] = (
    ("Tôi rất vui được gặp bạn", "Tôi rất vui được gặp bạn"),
    ("Chúng tôi đang học tiếng việt", "Chúng tôi đang học tiếng Việt"),
    ("Anh ấy dã đi làm rồi", "Anh ấy đã đi làm rồi"),
    ("Đây là một ví dụ về lổi chính tả", "Đây là một ví dụ về lỗi chính tả"),
    (
        "Căn cứ Luật Tổ chức chính quyền địa phương; xét đề nghị của Ủy ban nhân dân tỉnh.",
        "Căn cứ Luật Tổ chức chính quyền địa phương; xét đề nghị của Ủy ban nhân dân tỉnh.",
    ),
    (
        "Dùng --register education cho Quyết định 1989.",
        "Dùng --register education cho Quyết định 1989.",
    ),
    (
        "Cấu hình chrome.storage.local với key vwiEnableContextHints.",
        "Cấu hình chrome.storage.local với key vwiEnableContextHints.",
    ),
    ("Tệp manifest.json khai báo version 0.3.2.", "Tệp manifest.json khai báo version 0.3.2."),
    ("dduowjc", "được"),
    ("Tôi thích ăn phở hà nội", "Tôi thích ăn phở Hà Nội"),
    ("Kết quả cuối cùng là như vậy", "Kết quả cuối cùng là như vậy"),
    ("Hôm nay trời đẹp", "Hôm nay trời đẹp"),
    ("sách Đỏ Việt Nam", "sách Đỏ Việt Nam"),
    ("người Do Thái", "người Do Thái"),
    ("hòa bình", "hòa bình"),
)


def align16(value: int) -> int:
    return (value + ALIGN - 1) // ALIGN * ALIGN


def encode_string(text: str) -> bytes:
    raw = text.encode("utf-8")
    return struct.pack("<H", len(raw)) + raw


def should_quantize(name: str, tensor: torch.Tensor) -> bool:
    if tensor.ndim != 2:
        return False
    if name in EMBEDDING_INT8 or name == "proj.weight":
        return True
    return name.startswith("blocks.") and name.endswith(".weight")


def quantize(weight: torch.Tensor) -> Tuple[torch.Tensor, torch.Tensor]:
    weight = weight.detach().float().cpu()
    scale = weight.abs().amax(dim=1, keepdim=True).clamp(min=1e-8) / 127.0
    quantized = torch.round(weight / scale).clamp(-127, 127).to(torch.int8)
    return quantized, scale.squeeze(1).to(torch.float32)


def build_tensor_entries(
    state: Dict[str, torch.Tensor],
) -> List[Dict[str, object]]:
    entries: List[Dict[str, object]] = []
    for name, tensor in sorted(state.items()):
        if should_quantize(name, tensor):
            quantized, scales = quantize(tensor)
            entries.append(
                {
                    "name": name,
                    "dtype": 1,
                    "shape": list(quantized.shape),
                    "scale": 0.0,
                    "data": quantized.contiguous().numpy().tobytes(),
                }
            )
            entries.append(
                {
                    "name": f"{name}.scales",
                    "dtype": 0,
                    "shape": list(scales.shape),
                    "scale": 0.0,
                    "data": scales.contiguous().numpy().tobytes(),
                }
            )
        else:
            array = tensor.detach().float().cpu().contiguous()
            entries.append(
                {
                    "name": name,
                    "dtype": 0,
                    "shape": list(array.shape),
                    "scale": 0.0,
                    "data": array.numpy().tobytes(),
                }
            )
    return entries


def descriptor_size(name: str, ndim: int) -> int:
    return 2 + len(name) + 1 + 1 + 4 * ndim + 4 + 4 + 8 + 8


def build_vocab_section(vocab: Dict[str, int]) -> bytes:
    ordered = sorted(vocab.items(), key=lambda item: item[1])
    out = [struct.pack("<I", len(ordered))]
    for token, _ in ordered:
        out.append(encode_string(token))
    return b"".join(out)


def build_feature_section() -> bytes:
    out: List[bytes] = []
    out.append(struct.pack("<H", len(ONSETS)))
    for onset in ONSETS:
        out.append(encode_string(onset))
    rime_items = sorted(RIME_CHAR_TO_ID.items(), key=lambda item: item[1])
    out.append(struct.pack("<H", len(rime_items)))
    for text, _ in rime_items:
        out.append(encode_string(text))
    tone_by_id = {tone: 0 for tone in range(6)}
    for mark, tone in TONE_MARKS.items():
        tone_by_id[tone] = ord(mark)
    out.append(struct.pack("<H", len(tone_by_id)))
    for tone in range(6):
        out.append(struct.pack("<I", tone_by_id[tone]))
    return b"".join(out)


def build_directory(entries: Sequence[Dict[str, object]], offsets: Dict[str, int]) -> bytes:
    out = [struct.pack("<I", len(entries))]
    for entry in entries:
        name = str(entry["name"])
        shape = list(entry["shape"])  # type: ignore[arg-type]
        out.append(struct.pack("<H", len(name)))
        out.append(name.encode("ascii"))
        out.append(struct.pack("<B", int(entry["dtype"])))
        out.append(struct.pack("<B", len(shape)))
        out.append(struct.pack(f"<{len(shape)}I", *shape))
        out.append(struct.pack("<f", float(entry["scale"])))
        out.append(struct.pack("<i", 0))
        out.append(struct.pack("<Q", offsets[name]))
        out.append(struct.pack("<Q", len(entry["data"])))  # type: ignore[arg-type]
    return b"".join(out)


def write_vsm(
    path: Path,
    vocab: Dict[str, int],
    entries: Sequence[Dict[str, object]],
    meta: Dict[str, float],
    cfg: VsmConfig,
    n_layers: int,
) -> Dict[str, object]:
    vocab_section = build_vocab_section(vocab)
    feature_section = build_feature_section()

    directory_placeholder_size = 4 + sum(
        descriptor_size(str(entry["name"]), len(entry["shape"]))  # type: ignore[arg-type]
        for entry in entries
    )
    data_start = align16(
        HEADER_SIZE + len(vocab_section) + len(feature_section) + directory_placeholder_size
    )

    offsets: Dict[str, int] = {}
    cursor = data_start
    for entry in entries:
        cursor = align16(cursor)
        offsets[str(entry["name"])] = cursor
        cursor += len(entry["data"])  # type: ignore[arg-type]

    directory = build_directory(entries, offsets)
    payload = bytearray(vocab_section + feature_section + directory)
    payload.extend(b"\x00" * (data_start - HEADER_SIZE - len(payload)))
    for entry in entries:
        name = str(entry["name"])
        payload.extend(b"\x00" * (offsets[name] - HEADER_SIZE - len(payload)))
        payload.extend(entry["data"])  # type: ignore[arg-type]

    checksum = zlib.crc32(bytes(payload)) & 0xFFFFFFFF
    header = HEADER.pack(
        MAGIC,
        FORMAT_VERSION,
        ARCH_ID,
        len(vocab),
        checksum,
        cfg.d_emb,
        cfg.d_model,
        n_layers,
        cfg.n_heads,
        cfg.d_ff,
        cfg.max_len,
        len(ONSETS),
        len(RIME_CHAR_TO_ID),
        6,
        8,
        meta["default_tau"],
        meta["default_margin"],
        meta["logit_scale"],
        b"\x00" * 16,
    )
    assert len(header) == HEADER_SIZE
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(header + bytes(payload))
    return {
        "path": str(path),
        "size_bytes": path.stat().st_size,
        "tensor_count": len(entries),
        "crc32": checksum,
        "data_start": data_start,
    }


def read_vsm(path: Path) -> Dict[str, object]:
    """Đọc lại file vừa ghi để kiểm tra header, CRC và offset tensor."""
    raw = path.read_bytes()
    fields = HEADER.unpack_from(raw, 0)
    magic, version, arch = fields[0], fields[1], fields[2]
    assert magic == MAGIC and version == FORMAT_VERSION and arch == ARCH_ID
    checksum = fields[4]
    payload = raw[HEADER_SIZE:]
    assert (zlib.crc32(payload) & 0xFFFFFFFF) == checksum, "CRC mismatch"

    cursor = HEADER_SIZE
    vocab_count = struct.unpack_from("<I", raw, cursor)[0]
    cursor += 4
    for _ in range(vocab_count):
        length = struct.unpack_from("<H", raw, cursor)[0]
        cursor += 2 + length

    n_onsets = struct.unpack_from("<H", raw, cursor)[0]
    cursor += 2
    for _ in range(n_onsets):
        length = struct.unpack_from("<H", raw, cursor)[0]
        cursor += 2 + length
    n_rimes = struct.unpack_from("<H", raw, cursor)[0]
    cursor += 2
    for _ in range(n_rimes):
        length = struct.unpack_from("<H", raw, cursor)[0]
        cursor += 2 + length
    n_tones = struct.unpack_from("<H", raw, cursor)[0]
    cursor += 2 + 4 * n_tones

    tensor_count = struct.unpack_from("<I", raw, cursor)[0]
    cursor += 4
    tensors: Dict[str, Tuple[int, List[int], int, int]] = {}
    for _ in range(tensor_count):
        name_len = struct.unpack_from("<H", raw, cursor)[0]
        cursor += 2
        name = raw[cursor:cursor + name_len].decode("ascii")
        cursor += name_len
        dtype = raw[cursor]
        ndim = raw[cursor + 1]
        cursor += 2
        shape = list(struct.unpack_from(f"<{ndim}I", raw, cursor))
        cursor += 4 * ndim
        cursor += 4  # scale
        cursor += 4  # zero point
        offset, length = struct.unpack_from("<QQ", raw, cursor)
        cursor += 16
        assert offset % ALIGN == 0
        assert offset + length <= len(raw)
        tensors[name] = (dtype, shape, offset, length)
    return {"header": fields, "tensors": tensors, "vocab_count": vocab_count}


def load_vsm_state(path: Path) -> Dict[str, torch.Tensor]:
    """Dựng lại state_dict (đã dequantize) từ file `.vsm` để kiểm chứng."""
    raw = path.read_bytes()
    parsed = read_vsm(path)
    raw_tensors: Dict[str, torch.Tensor] = {}
    for name, (dtype, shape, offset, length) in parsed["tensors"].items():  # type: ignore[union-attr]
        buffer = bytearray(raw[offset: offset + length])
        if dtype == 1:
            raw_tensors[name] = torch.frombuffer(
                buffer, dtype=torch.int8
            ).reshape(shape)
        else:
            raw_tensors[name] = torch.frombuffer(
                buffer, dtype=torch.float32
            ).reshape(shape)

    state: Dict[str, torch.Tensor] = {}
    for name, tensor in raw_tensors.items():
        if name.endswith(".scales"):
            continue
        if tensor.dtype == torch.int8:
            scales = raw_tensors[f"{name}.scales"].float()
            state[name] = tensor.float() * scales[:, None]
        else:
            state[name] = tensor.clone()
    return state


def max_logit_diff(
    reference: torch.nn.Module,
    candidate: torch.nn.Module,
    vocab: Dict[str, int],
) -> float:
    worst = 0.0
    for wrong, _ in PARITY_PAIRS:
        tokens = bc.tokenize(wrong)
        if not tokens:
            continue
        feats = featurize_tokens([tokens])
        token_ids = torch.tensor(
            [[vocab.get(token, 1) for token in tokens]], dtype=torch.long
        )
        with torch.no_grad():
            ref_logits, _ = reference(token_ids, feats)
            cand_logits, _ = candidate(token_ids, feats)
        worst = max(
            worst,
            float((ref_logits[-1] - cand_logits[-1]).abs().max()),
        )
    return worst


def build_parity_vectors(
    model: torch.nn.Module, vocab: Dict[str, int], path: Path
) -> None:
    model.eval()
    vectors: List[Dict[str, object]] = []
    for wrong, correct in PARITY_PAIRS:
        tokens = bc.tokenize(wrong)
        if not tokens:
            continue
        feats = featurize_tokens([tokens])
        token_ids = torch.tensor(
            [[vocab.get(token, 1) for token in tokens]], dtype=torch.long
        )
        with torch.no_grad():
            logits_list, states = model(token_ids, feats)
        logits = logits_list[-1][0].float().cpu()
        hidden = states[-1]

        sample = bc.label_tokens(wrong, correct)
        candidates: List[Dict[str, object]] = []
        for position, gold in sample.targets.items():
            wrong_token = sample.tokens[position]
            if " " in gold or " " in wrong_token:
                continue
            cand_tokens = [gold] + bc.confusion_variants(wrong_token)
            cand_tokens = list(dict.fromkeys(c for c in cand_tokens if c))
            if len(cand_tokens) < 2:
                continue
            cand_feats = featurize_tokens([[c] for c in cand_tokens])
            cand_ids = torch.tensor(
                [[vocab.get(c, 1)] for c in cand_tokens], dtype=torch.long
            )
            with torch.no_grad():
                scores = model.score_candidates(
                    hidden[:, position: position + 1], cand_ids, cand_feats
                ).reshape(-1)
            candidates.append(
                {
                    "position": int(position),
                    "wrong": wrong_token,
                    "gold": gold,
                    "tokens": cand_tokens,
                    "scores": [float(value) for value in scores.cpu()],
                }
            )

        vectors.append(
            {
                "text": wrong,
                "correct": correct,
                "tokens": tokens,
                "token_ids": token_ids[0].tolist(),
                "onset": feats.onset[0].tolist(),
                "tone": feats.tone[0].tolist(),
                "rime": feats.rime[0].tolist(),
                "shape": feats.shape[0].tolist(),
                "logits": logits.tolist(),
                "p_typo": logits.softmax(-1)[:, 1].tolist(),
                "candidates": candidates,
            }
        )

    path.write_text(
        json.dumps({"sentences": vectors}, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"[parity] {path}: {len(vectors)} câu")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--checkpoint", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument(
        "--parity-out",
        type=Path,
        default=Path(__file__).resolve().parent / "parity_vectors.json",
    )
    parser.add_argument("--default-tau", type=float, default=0.5)
    parser.add_argument("--default-margin", type=float, default=0.0)
    args = parser.parse_args()

    checkpoint = torch.load(args.checkpoint, map_location="cpu", weights_only=False)
    meta = checkpoint.get("meta") or {}
    vocab: Dict[str, int] = meta["vocab"]
    variant = meta.get("variant", "transformer")
    if variant != "transformer":
        raise SystemExit(f"arch_id=1 chỉ hỗ trợ transformer, nhận {variant}")

    cfg = VsmConfig(vocab_size=max(len(vocab), 16))
    model = bc.build_model(variant, cfg)
    model.load_state_dict(checkpoint["model"])
    model.eval()

    entries = build_tensor_entries(model.state_dict())
    model_cfg = model.blocks[0].cfg
    info = write_vsm(
        args.out,
        vocab,
        entries,
        {
            "default_tau": args.default_tau,
            "default_margin": args.default_margin,
            "logit_scale": float(model.logit_scale.detach()),
        },
        model_cfg,
        len(model.blocks),
    )
    print(
        f"[write] {info['path']}: {info['size_bytes'] / 1e6:.2f} MB, "
        f"{info['tensor_count']} tensor, CRC32=0x{info['crc32']:08x}"
    )

    parsed = read_vsm(args.out)
    print(f"[read] OK: {len(parsed['tensors'])} tensor, CRC khớp")

    quant_state = load_vsm_state(args.out)
    assert set(quant_state) == set(model.state_dict()), "Thiếu/thừa tensor"
    quant_model = bc.build_model(variant, cfg)
    quant_model.load_state_dict(quant_state)
    quant_model.eval()
    print(
        f"[parity] max |logit FP32 - INT8 export| = "
        f"{max_logit_diff(model, quant_model, vocab):.6f}"
    )

    build_parity_vectors(quant_model, vocab, args.parity_out)


if __name__ == "__main__":
    main()
