"""VWI-LoopAttnRes: kiến trúc tham chiếu cho mô hình ngữ cảnh tiếng Việt siêu nhỏ.

Mục tiêu: ~3,0M tham số (~3,2 MB INT8), encoder song hướng chạy một lượt,
2 block Transformer chia sẻ trọng số lặp 3 vòng (6 lớp hiệu dụng), Attention
Residuals (AttnRes) thay residual cộng cứng, LoRA riêng theo vòng lặp, và hai
đầu ra: Span Tagger (CLEAN/TYPO/CODE) + Candidate Scorer dùng chung embedding.

Phụ thuộc môi trường: PyTorch 2.x (Colab). Không phụ thuộc vwi-core.

Cách dùng nhanh::

    python research/vsm/model_loopattnres.py
"""

from __future__ import annotations

import math
from dataclasses import dataclass
from typing import Dict, List, Optional, Sequence, Tuple

import torch
import torch.nn as nn
import torch.nn.functional as F

# ---------------------------------------------------------------------------
# 1. CẤU HÌNH
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class VsmConfig:
    """Cấu hình mục tiêu 3M tham số. Đổi ở đây, không hard-code trong module."""

    vocab_size: int = 14_000
    d_emb: int = 128
    d_model: int = 192
    n_heads: int = 6
    d_ff: int = 512
    n_blocks: int = 2
    n_loops: int = 3
    lora_rank: int = 8
    lora_alpha: float = 16.0
    max_len: int = 128
    dropout: float = 0.0
    # Chỉ dùng cho baseline BiGRU khi cân bằng iso-parameter.
    gru_hidden: Optional[int] = None
    gru_layers: int = 2

    @property
    def head_dim(self) -> int:
        if self.d_model % self.n_heads != 0:
            raise ValueError("d_model phải chia hết cho n_heads")
        return self.d_model // self.n_heads


# ---------------------------------------------------------------------------
# 2. PHÂN RÃ ÂM TIẾT TIẾNG VIỆT
# ---------------------------------------------------------------------------

from syllable_features import (  # noqa: E402  (module thuần Python, cùng thư mục)
    N_SHAPE_FLAGS,
    ONSETS,
    ONSET_TO_ID,
    RIME_CHAR_TO_ID,
    RIME_MAX,
    decompose_syllable,
    shape_flags,
)


@dataclass
class FeatureBatch:
    onset: torch.Tensor      # [B, T] long
    tone: torch.Tensor       # [B, T] long
    rime: torch.Tensor       # [B, T, RIME_MAX] long
    shape: torch.Tensor      # [B, T, N_SHAPE_FLAGS] float
    mask: torch.Tensor       # [B, T] bool, True = token thật

    def to(self, device: torch.device) -> "FeatureBatch":
        return FeatureBatch(
            onset=self.onset.to(device),
            tone=self.tone.to(device),
            rime=self.rime.to(device),
            shape=self.shape.to(device),
            mask=self.mask.to(device),
        )


def featurize_tokens(
    tokens: Sequence[Sequence[str]], device: Optional[torch.device] = None
) -> FeatureBatch:
    """Chuyển batch token (đã tách theo khoảng trắng) thành tensor đặc trưng."""
    if not tokens:
        raise ValueError("Batch rỗng")
    batch = len(tokens)
    width = max((len(row) for row in tokens), default=1) or 1

    onset = torch.zeros(batch, width, dtype=torch.long, device=device)
    tone = torch.zeros(batch, width, dtype=torch.long, device=device)
    rime = torch.zeros(batch, width, RIME_MAX, dtype=torch.long, device=device)
    shape = torch.zeros(batch, width, N_SHAPE_FLAGS, device=device)
    mask = torch.zeros(batch, width, dtype=torch.bool, device=device)

    for row_idx, row in enumerate(tokens):
        for col_idx, token in enumerate(row):
            onset_id, rime_word, tone_id = decompose_syllable(token)
            onset[row_idx, col_idx] = ONSET_TO_ID[onset_id]
            tone[row_idx, col_idx] = tone_id
            ids = [RIME_CHAR_TO_ID.get(ch, 1) for ch in rime_word[:RIME_MAX]]
            rime[row_idx, col_idx, : len(ids)] = torch.tensor(ids, device=device)
            shape[row_idx, col_idx] = torch.tensor(
                shape_flags(token), device=device
            )
            mask[row_idx, col_idx] = True

    return FeatureBatch(onset=onset, tone=tone, rime=rime, shape=shape, mask=mask)


# ---------------------------------------------------------------------------
# 3. KHỐI CƠ BẢN
# ---------------------------------------------------------------------------


class RMSNorm(nn.Module):
    def __init__(self, dim: int, eps: float = 1e-6) -> None:
        super().__init__()
        self.weight = nn.Parameter(torch.ones(dim))
        self.eps = eps

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.weight * x * torch.rsqrt(x.pow(2).mean(-1, keepdim=True) + self.eps)


class LoopLinear(nn.Module):
    """Linear dùng chung + LoRA riêng cho từng vòng lặp (mỗi vòng vài chục KB)."""

    def __init__(
        self,
        in_features: int,
        out_features: int,
        n_loops: int,
        rank: int,
        alpha: float,
        bias: bool = False,
    ) -> None:
        super().__init__()
        self.base = nn.Linear(in_features, out_features, bias=bias)
        if rank > 0:
            self.lora_a = nn.ParameterList(
                nn.Parameter(torch.randn(rank, in_features) * 0.01)
                for _ in range(n_loops)
            )
            # B khởi tạo 0 => LoRA bắt đầu như identity, không phá pretrain.
            self.lora_b = nn.ParameterList(
                nn.Parameter(torch.zeros(out_features, rank)) for _ in range(n_loops)
            )
            self.scale = alpha / rank
        else:
            # rank=0: baseline dùng đúng cùng block nhưng không có tham số LoRA,
            # để so sánh công bằng dưới cùng trần tham số.
            self.lora_a = nn.ParameterList()
            self.lora_b = nn.ParameterList()
            self.scale = 0.0

    def forward(self, x: torch.Tensor, loop_idx: int) -> torch.Tensor:
        out = self.base(x)
        if 0 <= loop_idx < len(self.lora_a):
            a = self.lora_a[loop_idx]
            b = self.lora_b[loop_idx]
            out = out + (x @ a.t() @ b.t()) * self.scale
        return out


def build_rope(max_len: int, dim: int) -> Tuple[torch.Tensor, torch.Tensor]:
    inv_freq = 1.0 / (10_000 ** (torch.arange(0, dim, 2).float() / dim))
    freqs = torch.outer(torch.arange(max_len).float(), inv_freq)
    emb = torch.cat([freqs, freqs], dim=-1)
    return emb.cos(), emb.sin()


def apply_rope(x: torch.Tensor, cos: torch.Tensor, sin: torch.Tensor) -> torch.Tensor:
    cos = cos[None, None, :, :]
    sin = sin[None, None, :, :]
    half = x.shape[-1] // 2
    x1, x2 = x[..., :half], x[..., half:]
    rotated = torch.cat((-x2, x1), dim=-1)
    return x * cos + rotated * sin


class RoPEAttention(nn.Module):
    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        self.cfg = cfg
        self.qkv = LoopLinear(
            cfg.d_model, 3 * cfg.d_model, cfg.n_loops, cfg.lora_rank, cfg.lora_alpha
        )
        self.out = LoopLinear(
            cfg.d_model, cfg.d_model, cfg.n_loops, cfg.lora_rank, cfg.lora_alpha
        )

    def forward(
        self,
        x: torch.Tensor,
        loop_idx: int,
        cos: torch.Tensor,
        sin: torch.Tensor,
        mask: torch.Tensor,
    ) -> torch.Tensor:
        batch, width, dim = x.shape
        qkv = self.qkv(x, loop_idx)
        q, k, v = qkv.chunk(3, dim=-1)

        def split(t: torch.Tensor) -> torch.Tensor:
            return t.view(batch, width, self.cfg.n_heads, self.cfg.head_dim).transpose(1, 2)

        q, k, v = split(q), split(k), split(v)
        q = apply_rope(q, cos[:width], sin[:width])
        k = apply_rope(k, cos[:width], sin[:width])

        scores = (q @ k.transpose(-1, -2)) / math.sqrt(self.cfg.head_dim)
        scores = scores.masked_fill(
            ~mask[:, None, None, :], torch.finfo(scores.dtype).min
        )
        context = (scores.softmax(-1) @ v).transpose(1, 2).reshape(batch, width, dim)
        return self.out(context, loop_idx)


class SharedBlock(nn.Module):
    """Một block Transformer dùng chung cho mọi vòng lặp."""

    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        self.cfg = cfg
        self.norm1 = RMSNorm(cfg.d_model)
        self.attn = RoPEAttention(cfg)
        self.norm2 = RMSNorm(cfg.d_model)
        self.w1 = LoopLinear(
            cfg.d_model, 2 * cfg.d_ff, cfg.n_loops, cfg.lora_rank, cfg.lora_alpha
        )
        self.w2 = LoopLinear(
            cfg.d_ff, cfg.d_model, cfg.n_loops, cfg.lora_rank, cfg.lora_alpha
        )

    def forward(
        self,
        x: torch.Tensor,
        loop_idx: int,
        cos: torch.Tensor,
        sin: torch.Tensor,
        mask: torch.Tensor,
    ) -> torch.Tensor:
        x = x + self.attn(self.norm1(x), loop_idx, cos, sin, mask)
        gate, value = self.w1(self.norm2(x), loop_idx).chunk(2, dim=-1)
        return x + self.w2(F.silu(gate) * value, loop_idx)


class DepthAttnRes(nn.Module):
    """Attention Residuals: trộn đầu ra các lớp trước bằng softmax theo chiều sâu.

    h_l = sum_{i<l} alpha_{l,i} * v_i,  alpha = softmax(q_l . v_i / sqrt(d))
    """

    def __init__(self, dim: int) -> None:
        super().__init__()
        self.query = nn.Parameter(torch.zeros(dim))
        # Chuẩn hóa riêng v0 (mặt chữ gốc) và các hidden state vòng trước.
        # Không tách norm, biên độ lệch giữa v0 và v_t làm softmax theo chiều sâu
        # sụp về một tầng duy nhất -> mất dấu hiệu code/tên riêng.
        self.base_norm = RMSNorm(dim)
        self.state_norm = RMSNorm(dim)

    def forward(self, states: Sequence[torch.Tensor]) -> torch.Tensor:
        normalized = [self.base_norm(states[0])] + [
            self.state_norm(state) for state in states[1:]
        ]
        values = torch.stack(normalized, dim=0)             # [L, B, T, D]
        scores = (values * self.query).sum(-1) / math.sqrt(values.shape[-1])
        alpha = scores.softmax(dim=0).unsqueeze(-1)          # [L, B, T, 1]
        return (alpha * values).sum(dim=0)


# ---------------------------------------------------------------------------
# 4. EMBEDDING
# ---------------------------------------------------------------------------


class SyllableEmbedding(nn.Module):
    """Tổng của embedding âm tiết + đặc trưng cấu trúc, không có <UNK> chết."""

    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        rime_dim = max(cfg.d_emb // 4, 8)
        self.token = nn.Embedding(cfg.vocab_size, cfg.d_emb, padding_idx=0)
        self.onset = nn.Embedding(len(ONSETS), cfg.d_emb)
        self.tone = nn.Embedding(6, cfg.d_emb)
        self.rime_char = nn.Embedding(len(RIME_CHAR_TO_ID), rime_dim, padding_idx=0)
        self.rime_proj = nn.Linear(rime_dim, cfg.d_emb)
        self.shape = nn.Linear(N_SHAPE_FLAGS, cfg.d_emb)
        self.norm = nn.LayerNorm(cfg.d_emb)

    def forward(self, token_ids: torch.Tensor, feats: FeatureBatch) -> torch.Tensor:
        rime_vec = self.rime_char(feats.rime)
        rime_mask = (feats.rime != 0).unsqueeze(-1)
        rime_vec = (rime_vec * rime_mask).sum(2) / rime_mask.sum(2).clamp(min=1)

        return self.norm(
            self.token(token_ids)
            + self.onset(feats.onset)
            + self.tone(feats.tone)
            + self.rime_proj(rime_vec)
            + self.shape(feats.shape)
        )


# ---------------------------------------------------------------------------
# 5. MÔ HÌNH CHÍNH
# ---------------------------------------------------------------------------


class CandidateScorerMixin:
    """Candidate scorer dùng chung không gian embedding (weight-tied).

    Tách khỏi encoder để mọi kiến trúc A/B (Looped, Transformer phẳng, ...) có
    cùng một hàm mục tiêu candidate và cùng cách chuẩn hóa logit trước INT8.
    """

    def _init_candidate_scorer(self, d_model: int) -> None:
        # Chuẩn hóa hai phía trước dot-product để logit gọn, bền khi lượng tử INT8.
        self.cand_hidden_norm = RMSNorm(d_model)
        self.cand_emb_norm = RMSNorm(d_model)
        self.logit_scale = nn.Parameter(torch.zeros(()))

    def embed_candidate(
        self, candidate_ids: torch.Tensor, candidate_feats: FeatureBatch
    ) -> torch.Tensor:
        embedded = self.embedding(candidate_ids, candidate_feats)
        mask = candidate_feats.mask.unsqueeze(-1)
        pooled = (embedded * mask).sum(1) / mask.sum(1).clamp(min=1)
        return self.proj(pooled)

    def score_candidates(
        self,
        hidden: torch.Tensor,
        candidate_ids: torch.Tensor,
        candidate_feats: FeatureBatch,
    ) -> torch.Tensor:
        """hidden [B,T,D] · candidate [K,D] -> [B,T,K]. Không thêm tham số.

        Chuẩn hóa cả vector ngữ cảnh lẫn embedding ứng viên bằng RMSNorm, chia
        sqrt(d) và nhân nhiệt độ học được (`logit_scale`, khởi tạo 1.0). Nhờ vậy
        logit không nổ lúc khởi tạo và dải giá trị gọn khi lượng tử INT8.
        """
        hidden_norm = self.cand_hidden_norm(hidden)
        candidate_norm = self.cand_emb_norm(
            self.embed_candidate(candidate_ids, candidate_feats)
        )
        scores = hidden_norm @ candidate_norm.t() / math.sqrt(hidden.shape[-1])
        # logit_scale lưu dạng log; exp luôn dương, clamp chặn bùng nổ khi train dài.
        return scores * self.logit_scale.exp().clamp(0.1, 10.0)


class VsmLoopAttnRes(CandidateScorerMixin, nn.Module):
    """Encoder song hướng: Prelude -> Shared Core x K vòng -> AttnRes -> dual heads."""

    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        self.cfg = cfg
        self.embedding = SyllableEmbedding(cfg)
        self.proj = nn.Linear(cfg.d_emb, cfg.d_model)
        self.prelude_conv = nn.Conv1d(
            cfg.d_model, cfg.d_model, kernel_size=3, padding=1, groups=cfg.d_model, bias=False
        )
        self.prelude_norm = RMSNorm(cfg.d_model)
        self.blocks = nn.ModuleList(SharedBlock(cfg) for _ in range(cfg.n_blocks))
        self.loop_norm = nn.ModuleList(RMSNorm(cfg.d_model) for _ in range(cfg.n_loops))
        self.attnres = nn.ModuleList(DepthAttnRes(cfg.d_model) for _ in range(cfg.n_loops))
        self.tagger = nn.Linear(cfg.d_model, 3)
        self._init_candidate_scorer(cfg.d_model)

        cos, sin = build_rope(cfg.max_len, cfg.head_dim)
        self.register_buffer("rope_cos", cos, persistent=False)
        self.register_buffer("rope_sin", sin, persistent=False)

    def forward(
        self,
        token_ids: torch.Tensor,
        feats: FeatureBatch,
        early_exit: bool = False,
        exit_threshold: float = 0.5,
    ) -> Tuple[List[torch.Tensor], List[torch.Tensor]]:
        """Trả (logits từng vòng, hidden states từng vòng)."""
        x = self.proj(self.embedding(token_ids, feats))
        conv = self.prelude_conv(x.transpose(1, 2)).transpose(1, 2)
        x = self.prelude_norm(x + conv)

        states: List[torch.Tensor] = [x]
        loop_logits: List[torch.Tensor] = []

        for loop_idx in range(self.cfg.n_loops):
            h = self.attnres[loop_idx](states)
            h = self.loop_norm[loop_idx](h)
            for block in self.blocks:
                h = block(h, loop_idx, self.rope_cos, self.rope_sin, feats.mask)
            states.append(h)
            logits = self.tagger(h)
            loop_logits.append(logits)

            if early_exit and loop_idx == 0:
                typo_prob = logits.softmax(-1)[..., 1]
                # Bỏ qua vị trí padding: chỉ xét token thật.
                typo_prob = typo_prob.masked_fill(~feats.mask, 0.0)
                if bool((typo_prob < exit_threshold).all()):
                    break

        return loop_logits, states


# ---------------------------------------------------------------------------
# 6. LOSS & TIỆN ÍCH
# ---------------------------------------------------------------------------


def deep_supervision_loss(
    loop_logits: Sequence[torch.Tensor],
    labels: torch.Tensor,
    mask: torch.Tensor,
    weights: Optional[Sequence[float]] = None,
) -> torch.Tensor:
    """CEL theo từng vòng, trọng số tăng dần về vòng cuối."""
    if weights is None:
        raw = [0.2, 0.3, 0.5]
        weights = raw[: len(loop_logits)] if len(loop_logits) <= 3 else [
            1.0 / len(loop_logits)
        ] * len(loop_logits)
    total = loop_logits[0].new_zeros(())
    for weight, logits in zip(weights, loop_logits):
        flat_logits = logits.reshape(-1, logits.shape[-1])
        flat_labels = labels.reshape(-1)
        flat_mask = mask.reshape(-1)
        if flat_mask.any():
            total = total + weight * F.cross_entropy(
                flat_logits[flat_mask], flat_labels[flat_mask]
            )
    return total


def parameter_breakdown(model: nn.Module) -> Dict[str, int]:
    groups: Dict[str, int] = {}
    for name, param in model.named_parameters():
        key = name.split(".")[0]
        groups[key] = groups.get(key, 0) + param.numel()
    return dict(sorted(groups.items(), key=lambda item: -item[1]))


def int8_size_mb(n_params: int, metadata_mb: float = 0.2) -> float:
    """Ước lượng file .vsm: 1 byte/tham số + scale FP16 + vocab/metadata."""
    return n_params / 1e6 + metadata_mb


if __name__ == "__main__":
    torch.manual_seed(0)
    cfg = VsmConfig()
    model = VsmLoopAttnRes(cfg)

    tokens = [
        ["Bộ", "Giáo", "Dục", "Và", "Đào", "Tạo", "ban", "hành"],
        ["chrome.storage.local", "v0.4.0", "vs", "config"],
    ]
    vocab = {"<pad>": 0, "<unk>": 1}
    token_ids = torch.zeros(len(tokens), max(len(row) for row in tokens), dtype=torch.long)
    for row_idx, row in enumerate(tokens):
        for col_idx, token in enumerate(row):
            token_ids[row_idx, col_idx] = vocab.get(token, 1)

    feats = featurize_tokens(tokens)
    logits, states = model(token_ids, feats)
    print("Số vòng thực chạy:", len(logits), "| hidden cuối:", tuple(states[-1].shape))

    breakdown = parameter_breakdown(model)
    total = sum(breakdown.values())
    for group, count in breakdown.items():
        print(f"  {group:<14} {count:>10,}")
    print(f"  {'TỔNG':<14} {total:>10,} tham số")
    print(f"Ước lượng .vsm INT8: {int8_size_mb(total):.2f} MB")
