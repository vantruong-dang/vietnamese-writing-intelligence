"""Benchmark nhanh các biến thể kiến trúc trên coung21 + VSEC (Colab).

Chuẩn bị::

    pip install torch datasets

Chạy::

    python research/vsm/benchmark_colab.py --variant loopattnres --steps 1500
    python research/vsm/benchmark_colab.py --variant loopattnres_wide --steps 1500
    python research/vsm/benchmark_colab.py --variant transformer --steps 1500
    python research/vsm/benchmark_colab.py --variant bigru --steps 1500

Nguyên tắc đo:
- Bài toán là PHÁT HIỆN lỗi ở cấp token (CLEAN/TYPO/CODE), không sinh câu sửa.
- FPR đo trên tập hard-negative sạch lấy từ repo VWI + văn bản NĐ 30/QĐ 1989
  + code/path/version, tối thiểu vài trăm câu để đủ độ phân giải.
- Nhãn TYPO chỉ nhận các span diff 1-1 âm tiết; span dính/tách chữ bị loại và
  in rõ tỷ lệ giữ lại.
- Đầu Candidate Scorer được train với negative cứng từ ma trận nhầm lẫn tiếng
  Việt, không phải negative ngẫu nhiên trong vocab.
"""

from __future__ import annotations

import argparse
import copy
import dataclasses
import difflib
import json
import math
import random
import re
import statistics
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

import torch
import torch.nn as nn
import torch.nn.functional as F

from model_loopattnres import (
    CandidateScorerMixin,
    SharedBlock,
    SyllableEmbedding,
    VsmConfig,
    VsmLoopAttnRes,
    build_rope,
    featurize_tokens,
    parameter_breakdown,
)
from syllable_features import split_onset, strip_tone, swap_tone, with_tone
from text_corpus import STANDARDS_CLEAN, TECHNICAL_NEGATIVES, repo_hard_negatives

# ---------------------------------------------------------------------------
# 1. Dữ liệu
# ---------------------------------------------------------------------------

CLEAN, TYPO, CODE = 0, 1, 2
LABEL_NAMES = ("CLEAN", "TYPO", "CODE")

_TOKEN_RE = re.compile(r"\S+")
_CODE_RE = re.compile(
    r"[._/\\:<>(){}\[\]@#$%`]|\d|^[A-Za-z_][A-Za-z0-9_]*$", re.ASCII
)

_PAIR_KEYS = (
    ("wrong", "correct"),
    ("input", "output"),
    ("src", "tgt"),
    ("source", "target"),
    ("misspelled", "corrected"),
)

VSEC_DATASET = "nguyenthanhasia/vsec-vietnamese-spell-correction"

DEMO_PAIRS: Tuple[Tuple[str, str], ...] = (
    ("Tôi rất vui được gặp bạn", "Tôi rất vui được gặp bạn"),
    ("Chúng tôi đang học tiếng việt", "Chúng tôi đang học tiếng Việt"),
    ("Anh ấy dã đi làm rồi", "Anh ấy đã đi làm rồi"),
    ("Đây là một ví dụ về lổi chính tả", "Đây là một ví dụ về lỗi chính tả"),
    ("Tôi thích ăn phở hà nội", "Tôi thích ăn phở Hà Nội"),
    ("Kết quả cuối cùng là như vậy", "Kết quả cuối cùng là như vậy"),
)


def _load_hf_pairs(dataset_name: str, max_pairs: int, splits: Sequence[str]) -> List[Tuple[str, str]]:
    try:
        from datasets import load_dataset
    except Exception as exc:  # pragma: no cover - Colab có datasets
        print(f"[data] không import được datasets ({exc})")
        return []

    for split in splits:
        try:
            dataset = load_dataset(dataset_name, split=split)
        except Exception:
            continue
        pairs: List[Tuple[str, str]] = []
        for example in dataset:
            for wrong_key, correct_key in _PAIR_KEYS:
                if wrong_key in example and correct_key in example:
                    pairs.append((str(example[wrong_key]), str(example[correct_key])))
                    break
            if len(pairs) >= max_pairs:
                break
        if pairs:
            print(f"[data] {dataset_name} ({split}): {len(pairs):,} cặp câu")
            return pairs
    return []


def load_pairs(max_pairs: int) -> List[Tuple[str, str]]:
    pairs = _load_hf_pairs("coung21/vi-spelling-correction", max_pairs, ("train",))
    if pairs:
        return pairs
    print("[data] dùng corpus demo nhỏ để smoke-test pipeline")
    return list(DEMO_PAIRS)


def load_vsec(max_pairs: int) -> List[Tuple[str, str]]:
    return _load_hf_pairs(VSEC_DATASET, max_pairs, ("test", "train"))


def load_pairs_jsonl(path: Path, max_pairs: int) -> List[Tuple[str, str]]:
    pairs: List[Tuple[str, str]] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        row = json.loads(line)
        pair = next(
            ((row[w], row[c]) for w, c in _PAIR_KEYS if w in row and c in row), None
        )
        if pair is not None:
            pairs.append((str(pair[0]), str(pair[1])))
        if len(pairs) >= max_pairs:
            break
    print(f"[data] {path}: {len(pairs):,} cặp câu (mix ngoài)")
    return pairs


def tokenize(text: str) -> List[str]:
    return _TOKEN_RE.findall(text)


def is_code_like(token: str) -> bool:
    return bool(_CODE_RE.search(token)) and not token.isalpha()


@dataclass
class Sample:
    tokens: List[str]
    labels: List[int]
    targets: Dict[int, str] = field(default_factory=dict)


def label_tokens(wrong: str, correct: str, stats: Optional[Dict[str, int]] = None) -> Sample:
    """Gán nhãn cấp token; chỉ nhận span diff 1-1 âm tiết.

    Span dính chữ ("khôngcó" <-> "không có"), tách chữ ("vi ệc" <-> "việc")
    hoặc lệch dấu câu bị loại vì làm nhiễu nhãn của tagger/candidate scorer.
    """
    if stats is None:
        stats = {}

    wrong_tokens = tokenize(wrong)
    correct_tokens = tokenize(correct)
    labels = [CODE if is_code_like(tok) else CLEAN for tok in wrong_tokens]
    targets: Dict[int, str] = {}

    matcher = difflib.SequenceMatcher(a=wrong_tokens, b=correct_tokens, autojunk=False)
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag not in ("replace", "delete") or i1 >= i2:
            continue
        if (i2 - i1) != 1 or (j2 - j1) != 1:
            # Không phải diff 1-1: ignore khỏi loss thay vì ép nhãn CLEAN.
            for idx in range(i1, i2):
                labels[idx] = -100
            stats["dropped_span"] = stats.get("dropped_span", 0) + (i2 - i1)
            stats["ignored"] = stats.get("ignored", 0) + (i2 - i1)
            continue
        if labels[i1] == CODE:
            stats["dropped_code"] = stats.get("dropped_code", 0) + 1
            continue
        labels[i1] = TYPO
        targets[i1] = " ".join(correct_tokens[j1:j2])
        stats["kept"] = stats.get("kept", 0) + 1

    return Sample(wrong_tokens, labels, targets)


@dataclass
class EncodedBatch:
    token_ids: torch.Tensor
    feats: object
    labels: torch.Tensor
    mask: torch.Tensor

    def to(self, device: torch.device) -> "EncodedBatch":
        return EncodedBatch(
            self.token_ids.to(device),
            self.feats.to(device),
            self.labels.to(device),
            self.mask.to(device),
        )


def build_vocab(
    rows: Iterable[Sequence[str]], min_count: int = 1, max_size: int = 14_000
) -> Dict[str, int]:
    """Giới hạn kích thước vocab để giữ ngân sách ~3M tham số / ~3MB INT8.

    Token hiếm không mất thông tin: chúng rơi về `<unk>` nhưng vẫn có
    đặc trưng âm đầu/vần/thanh/shape nên mô hình vẫn phân biệt được.
    """
    counts: Dict[str, int] = {}
    for row in rows:
        for token in row:
            counts[token] = counts.get(token, 0) + 1
    vocab = {"<pad>": 0, "<unk>": 1}
    for token, count in sorted(counts.items(), key=lambda item: -item[1]):
        if len(vocab) >= max_size:
            break
        if count >= min_count and token not in vocab:
            vocab[token] = len(vocab)
    return vocab


def collate(samples: Sequence[Sample], vocab: Dict[str, int]) -> EncodedBatch:
    tokens = [sample.tokens for sample in samples]
    width = max(len(row) for row in tokens)

    token_ids = torch.zeros(len(tokens), width, dtype=torch.long)
    labels = torch.full((len(tokens), width), -100, dtype=torch.long)
    mask = torch.zeros(len(tokens), width, dtype=torch.bool)

    for row_idx, sample in enumerate(samples):
        for col_idx, (token, label) in enumerate(zip(sample.tokens, sample.labels)):
            token_ids[row_idx, col_idx] = vocab.get(token, 1)
            labels[row_idx, col_idx] = label
            mask[row_idx, col_idx] = True

    return EncodedBatch(token_ids, featurize_tokens(tokens), labels, mask)


# ---------------------------------------------------------------------------
# 2. Hard negatives cho Candidate Scorer
# ---------------------------------------------------------------------------

CONFUSION_ONSET_GROUPS: Tuple[Tuple[str, ...], ...] = (
    ("s", "x"),
    ("ch", "tr"),
    ("l", "n"),
    ("r", "d", "gi"),
    ("c", "k", "q"),
)

def confusion_variants(token: str) -> List[str]:
    """Biến thể gần đúng theo ma trận nhầm lẫn tiếng Việt + lỗi Telex 1 phím."""
    base, tone = strip_tone(token)
    onset, rime = split_onset(base)
    variants: set[str] = set()

    for group in CONFUSION_ONSET_GROUPS:
        if onset in group:
            for other in group:
                if other != onset:
                    variants.add(with_tone(other + rime, tone))

    if tone in (3, 4):
        other_tone = 4 if tone == 3 else 3
        swapped = swap_tone(token, tone, other_tone)
        if swapped:
            variants.add(swapped)

    if len(token) > 2:
        variants.add(token[:-1])          # mất ký tự cuối
        variants.add(token + token[-1])    # lặp phím cuối

    variants.discard(token)
    return sorted(variants)


def candidate_loss(
    model: nn.Module,
    hidden: torch.Tensor,
    samples: Sequence[Sample],
    vocab: Dict[str, int],
    n_random: int = 3,
) -> torch.Tensor:
    """CE trên [gold] + negative cứng từ ma trận nhầm lẫn + vài negative ngẫu nhiên."""
    vocab_tokens = list(vocab)
    losses: List[torch.Tensor] = []
    for row, sample in enumerate(samples):
        for pos, gold in sample.targets.items():
            wrong = sample.tokens[pos]
            if " " in gold or " " in wrong:
                continue
            candidates = [gold] + confusion_variants(wrong)
            candidates += random.sample(vocab_tokens, min(n_random, len(vocab_tokens)))
            candidates = list(dict.fromkeys(c for c in candidates if c))
            if len(candidates) < 2:
                continue

            cand_feats = featurize_tokens([[c] for c in candidates]).to(hidden.device)
            cand_ids = torch.tensor(
                [[vocab.get(c, 1)] for c in candidates],
                dtype=torch.long,
                device=hidden.device,
            )
            scores = model.score_candidates(
                hidden[row: row + 1, pos: pos + 1], cand_ids, cand_feats
            ).reshape(-1)
            target = torch.zeros(1, dtype=torch.long, device=scores.device)
            losses.append(F.cross_entropy(scores.unsqueeze(0), target))

    if not losses:
        return hidden.new_zeros(())
    return torch.stack(losses).mean()


# ---------------------------------------------------------------------------
# 3. Biến thể mô hình
# ---------------------------------------------------------------------------


class BiGRU(nn.Module):
    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        hidden = cfg.gru_hidden or cfg.d_model // 2
        self.embedding = SyllableEmbedding(cfg)
        self.proj = nn.Linear(cfg.d_emb, cfg.d_model)
        self.gru = nn.GRU(
            cfg.d_model, hidden, num_layers=cfg.gru_layers,
            bidirectional=True, batch_first=True,
        )
        self.tagger = nn.Linear(2 * hidden, 3)

    def forward(self, token_ids, feats, **_: object):
        x = self.proj(self.embedding(token_ids, feats))
        out, _ = self.gru(x)
        return [self.tagger(out)], [out]


class PlainTransformer(CandidateScorerMixin, nn.Module):
    """Cùng embedding/prelude với bản loop, nhưng 3 block độc lập không lặp."""

    def __init__(self, cfg: VsmConfig) -> None:
        super().__init__()
        self.embedding = SyllableEmbedding(cfg)
        self.proj = nn.Linear(cfg.d_emb, cfg.d_model)
        self.blocks = nn.ModuleList(SharedBlock(cfg) for _ in range(3))
        self.tagger = nn.Linear(cfg.d_model, 3)
        self._init_candidate_scorer(cfg.d_model)
        cos, sin = build_rope(cfg.max_len, cfg.head_dim)
        self.register_buffer("rope_cos", cos, persistent=False)
        self.register_buffer("rope_sin", sin, persistent=False)

    def forward(self, token_ids, feats, **_: object):
        h = self.proj(self.embedding(token_ids, feats))
        for block in self.blocks:
            h = block(h, -1, self.rope_cos, self.rope_sin, feats.mask)
        return [self.tagger(h)], [h]


def build_model(name: str, cfg: VsmConfig) -> nn.Module:
    # Các con số dưới đây được chọn để 4 biến thể cùng rơi vào dải core
    # ~1,05–1,07M tham số (chênh < 2%) trên cùng embedding 14k, nhờ đó A/B
    # không bị nhiễu bởi chênh lệch ngân sách tham số.
    if name == "bigru":
        return BiGRU(dataclasses.replace(cfg, gru_hidden=144, gru_layers=3))
    if name == "transformer":
        # Cùng block nhưng không có LoRA: so sánh công bằng dưới cùng trần tham số.
        return PlainTransformer(dataclasses.replace(cfg, lora_rank=0, d_ff=336))
    if name == "loopattnres":
        return VsmLoopAttnRes(cfg)
    if name == "loopattnres_wide":
        # Theo bài báo: khi bị giới hạn tham số, lặp cả khối mạnh hơn lặp khối giữa.
        # Biến thể này so 1 block rộng × 5 vòng với 2 block × 3 vòng cùng ngân sách.
        wide = dataclasses.replace(
            cfg, n_blocks=1, d_model=224, n_heads=7, d_ff=944, n_loops=5
        )
        return VsmLoopAttnRes(wide)
    raise ValueError(f"Biến thể không hợp lệ: {name}")


# ---------------------------------------------------------------------------
# 4. Train / Eval
# ---------------------------------------------------------------------------


def token_loss(
    logits: torch.Tensor,
    labels: torch.Tensor,
    weight: Optional[torch.Tensor] = None,
    gamma: float = 0.0,
) -> torch.Tensor:
    """CE có trọng số lớp, tùy chọn Focal Loss (gamma > 0)."""
    flat_logits = logits.reshape(-1, logits.shape[-1])
    flat_labels = labels.reshape(-1)
    valid = flat_labels != -100
    if not bool(valid.any()):
        return flat_logits.sum() * 0.0

    log_probs = F.log_softmax(flat_logits[valid], dim=-1)
    targets = flat_labels[valid]
    losses = F.nll_loss(log_probs, targets, weight=weight, reduction="none")
    if gamma > 0:
        pt = log_probs.gather(1, targets.unsqueeze(1)).squeeze(1).exp()
        losses = (1.0 - pt) ** gamma * losses
    return losses.mean()


def build_scheduler(
    optimizer: torch.optim.Optimizer, total_steps: int, warmup_ratio: float
) -> Optional[torch.optim.lr_scheduler._LRScheduler]:
    """Cosine decay + warmup tuyến tính."""
    if total_steps <= 0:
        return None
    warmup = max(int(total_steps * warmup_ratio), 1)

    def lr_lambda(step: int) -> float:
        if step < warmup:
            return (step + 1) / warmup
        progress = (step - warmup) / max(total_steps - warmup, 1)
        return 0.5 * (1.0 + math.cos(math.pi * min(progress, 1.0)))

    return torch.optim.lr_scheduler.LambdaLR(optimizer, lr_lambda)


def _grad_norm(grads: Sequence[Optional[torch.Tensor]]) -> float:
    total = 0.0
    for grad in grads:
        if grad is not None:
            total += float(grad.detach().float().pow(2).sum())
    return math.sqrt(total)


def last_trunk_parameters(model: nn.Module) -> List[nn.Parameter]:
    """Tham số của lớp trunk cuối cùng, dùng để đo tỷ lệ gradient task/candidate."""
    blocks = getattr(model, "blocks", None)
    if blocks is not None and len(blocks) > 0:
        return [p for p in blocks[-1].parameters() if p.requires_grad]
    gru = getattr(model, "gru", None)
    if gru is not None:
        return [p for p in gru.parameters() if p.requires_grad]
    return [p for p in model.parameters() if p.requires_grad]


def train_one_epoch(
    model: nn.Module,
    samples: Sequence[Sample],
    vocab: Dict[str, int],
    optimizer: torch.optim.Optimizer,
    batch_size: int,
    class_weights: torch.Tensor,
    candidate_weight: float,
    max_steps: int = 0,
    start_step: int = 0,
    focal_gamma: float = 0.0,
    scheduler: Optional[torch.optim.lr_scheduler._LRScheduler] = None,
    grad_log_steps: Sequence[int] = (),
    log_every: int = 0,
    checkpoint_steps: Sequence[int] = (),
    checkpoint_dir: Optional[Path] = None,
    checkpoint_meta: Optional[Dict[str, object]] = None,
) -> Tuple[float, float, int]:
    model.train()
    device = next(model.parameters()).device
    order = list(range(len(samples)))
    random.shuffle(order)
    task_losses: List[float] = []
    cand_losses: List[float] = []
    step = start_step

    for start in range(0, len(order), batch_size):
        if max_steps and step >= max_steps:
            break
        chunk = [samples[idx] for idx in order[start:start + batch_size]]
        batch = collate(chunk, vocab).to(device)

        with torch.autocast(
            device_type=device.type, dtype=torch.bfloat16, enabled=device.type == "cuda"
        ):
            logits_list, states = model(batch.token_ids, batch.feats)

            task_loss = token_loss(
                logits_list[-1],
                batch.labels,
                weight=class_weights,
                gamma=focal_gamma,
            )
            loss = task_loss
            task_value = float(task_loss.detach())

            cand: Optional[torch.Tensor] = None
            cand_value = 0.0
            if candidate_weight > 0:
                if not hasattr(model, "score_candidates"):
                    raise AssertionError(
                        f"{type(model).__name__} thiếu score_candidates nhưng "
                        f"candidate_weight={candidate_weight}. Không được bỏ qua "
                        "im lặng vì hai mô hình sẽ học hai hàm mục tiêu khác nhau."
                    )
                cand = candidate_loss(model, states[-1], chunk, vocab)
                loss = loss + candidate_weight * cand
                cand_value = float(cand.detach())

            if grad_log_steps and (step + 1) in grad_log_steps and cand is not None:
                params = last_trunk_parameters(model)
                if params:
                    g_task = torch.autograd.grad(
                        task_loss, params, retain_graph=True, allow_unused=True
                    )
                    g_cand = torch.autograd.grad(
                        candidate_weight * cand, params, retain_graph=True,
                        allow_unused=True,
                    )
                    task_gn = _grad_norm(g_task)
                    cand_gn = _grad_norm(g_cand)
                    print(
                        f"[grad] step={step + 1} task_gn={task_gn:.4f} "
                        f"cand_gn={cand_gn:.4f} "
                        f"ratio={cand_gn / max(task_gn, 1e-12):.2f}"
                    )

        optimizer.zero_grad()
        loss.backward()
        nn.utils.clip_grad_norm_(model.parameters(), 1.0)
        optimizer.step()
        if scheduler is not None:
            scheduler.step()
        task_losses.append(task_value)
        cand_losses.append(cand_value)
        step += 1
        if log_every and step % log_every == 0:
            print(f"[step {step}] task={task_value:.4f} cand={cand_value:.4f}")
        if checkpoint_steps and checkpoint_dir is not None and step in checkpoint_steps:
            checkpoint_dir.mkdir(parents=True, exist_ok=True)
            path = checkpoint_dir / f"step_{step}.pt"
            torch.save(
                {
                    "model": model.state_dict(),
                    "optimizer": optimizer.state_dict(),
                    "scheduler": (
                        scheduler.state_dict() if scheduler is not None else None
                    ),
                    "step": step,
                    "meta": checkpoint_meta or {},
                },
                path,
            )
            print(f"[checkpoint] {path}")

    return (
        statistics.fmean(task_losses) if task_losses else 0.0,
        statistics.fmean(cand_losses) if cand_losses else 0.0,
        step,
    )


@torch.no_grad()
def evaluate_detection(
    model: nn.Module, samples: Sequence[Sample], vocab: Dict[str, int], batch_size: int
) -> Dict[str, float]:
    model.eval()
    device = next(model.parameters()).device
    tp = fp = fn = 0
    for start in range(0, len(samples), batch_size):
        batch = collate(samples[start:start + batch_size], vocab).to(device)
        logits_list, _ = model(batch.token_ids, batch.feats)
        pred = logits_list[-1].argmax(-1)
        valid = batch.mask & (batch.labels != -100)
        pred_typo = (pred == TYPO) & valid
        gold_typo = (batch.labels == TYPO) & valid
        tp += int((pred_typo & gold_typo).sum())
        fp += int((pred_typo & ~gold_typo).sum())
        fn += int((~pred_typo & gold_typo).sum())

    precision = tp / max(tp + fp, 1)
    recall = tp / max(tp + fn, 1)
    beta2 = 0.25  # F0.5: ưu tiên precision
    f_score = (1 + beta2) * precision * recall / max(beta2 * precision + recall, 1e-9)
    return {"precision": precision, "recall": recall, "f0.5": f_score}


@torch.no_grad()
def false_positive_rate(
    model: nn.Module, vocab: Dict[str, int], negatives: Sequence[str], batch_size: int = 8
) -> float:
    """Tỷ lệ token bị gán TYPO trên văn bản sạch (càng thấp càng tốt)."""
    model.eval()
    device = next(model.parameters()).device
    samples = [
        Sample(tokenize(text), [CLEAN] * len(tokenize(text))) for text in negatives
    ]
    samples = [sample for sample in samples if sample.tokens]

    false_positives = 0
    total = 0
    for start in range(0, len(samples), batch_size):
        batch = collate(samples[start:start + batch_size], vocab).to(device)
        logits_list, _ = model(batch.token_ids, batch.feats)
        pred = logits_list[-1].argmax(-1)
        false_positives += int(((pred == TYPO) & batch.mask).sum())
        total += int(batch.mask.sum())
    return false_positives / max(total, 1)


@torch.no_grad()
def collect_token_scores(
    model: nn.Module,
    samples: Sequence[Sample],
    vocab: Dict[str, int],
    batch_size: int,
) -> Tuple[List[float], List[int]]:
    """Xác suất TYPO và nhãn nhị phân cho từng token (để quét ngưỡng)."""
    model.eval()
    device = next(model.parameters()).device
    scores: List[float] = []
    labels: List[int] = []

    for start in range(0, len(samples), batch_size):
        chunk = samples[start:start + batch_size]
        batch = collate(chunk, vocab).to(device)
        logits_list, _ = model(batch.token_ids, batch.feats)
        probs = logits_list[-1].softmax(-1)[..., TYPO].cpu()
        for row, sample in enumerate(chunk):
            for col in range(len(sample.tokens)):
                if sample.labels[col] == -100:
                    continue
                scores.append(float(probs[row, col]))
                labels.append(1 if sample.labels[col] == TYPO else 0)
    return scores, labels


def average_precision(scores: Sequence[float], labels: Sequence[int]) -> float:
    positives = sum(labels)
    if positives == 0:
        return 0.0
    order = sorted(range(len(scores)), key=lambda idx: -scores[idx])
    tp = fp = 0
    ap = 0.0
    previous_recall = 0.0
    for idx in order:
        if labels[idx]:
            tp += 1
        else:
            fp += 1
        recall = tp / positives
        precision = tp / max(tp + fp, 1)
        ap += (recall - previous_recall) * precision
        previous_recall = recall
    return ap


def recall_at_fpr(
    scores: Sequence[float], labels: Sequence[int], max_fpr: float
) -> float:
    negatives = sorted(
        (score for score, label in zip(scores, labels) if label == 0), reverse=True
    )
    positives = [score for score, label in zip(scores, labels) if label == 1]
    if not negatives or not positives:
        return 0.0
    allowed = int(len(negatives) * max_fpr)
    threshold = negatives[allowed] if allowed < len(negatives) else float("-inf")
    return sum(1 for score in positives if score > threshold) / len(positives)


def threshold_for_fpr(negative_scores: Sequence[float], max_fpr: float) -> float:
    """Ngưỡng tau để FPR trên tập sạch không vượt max_fpr (cùng quy ước recall_at_fpr)."""
    if not negative_scores:
        return 1.0
    ordered = sorted(negative_scores, reverse=True)
    allowed = int(len(ordered) * max_fpr)
    return ordered[allowed] if allowed < len(ordered) else float("-inf")


def measure_cpu_latency(model: nn.Module, seq_len: int = 64, runs: int = 10) -> float:
    """ms/câu trên CPU 1 luồng, mô phỏng điều kiện WASM trong Chrome.

    Lưu ý: đây là proxy FP32-execution trên trọng số đã lượng tử hóa, không
    phải tốc độ WASM INT8 thật.
    """
    previous_threads = torch.get_num_threads()
    torch.set_num_threads(1)
    try:
        cpu_model = copy.deepcopy(model).to("cpu").eval()
        tokens = [["kiểm"] * seq_len]
        token_ids = torch.zeros(1, seq_len, dtype=torch.long)
        feats = featurize_tokens(tokens)
        with torch.no_grad():
            for _ in range(2):
                cpu_model(token_ids, feats)
            timings = []
            for _ in range(runs):
                started = time.perf_counter()
                cpu_model(token_ids, feats)
                timings.append((time.perf_counter() - started) * 1000.0)
        return statistics.median(timings)
    finally:
        torch.set_num_threads(previous_threads)


def load_benchmark_slices(
    benchmark_dir: Path, limit: int
) -> Dict[str, List[Dict[str, object]]]:
    slices: Dict[str, List[Dict[str, object]]] = {}
    for path in sorted(benchmark_dir.glob("*.jsonl")):
        rows = [
            json.loads(line)
            for line in path.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        if limit > 0:
            rows = rows[:limit]
        slices[path.stem] = rows
    return slices


def token_spans(text: str, tokens: Sequence[str]) -> List[Tuple[int, int]]:
    spans: List[Tuple[int, int]] = []
    cursor = 0
    for token in tokens:
        start = text.find(token, cursor)
        if start < 0:
            start = cursor
        spans.append((start, start + len(token)))
        cursor = start + len(token)
    return spans


def spans_overlap(a_start: int, a_end: int, b_start: int, b_end: int) -> bool:
    return a_end > b_start and a_start < b_end


@torch.no_grad()
def evaluate_benchmark(
    model: nn.Module,
    vocab: Dict[str, int],
    slices: Dict[str, List[Dict[str, object]]],
    batch_size: int = 16,
) -> List[Dict[str, float]]:
    """Chấm mô hình PyTorch trên đúng benchmark JSONL mà vwi.exe đã chấm."""
    model.eval()
    device = next(model.parameters()).device
    table: List[Dict[str, float]] = []

    for name, samples in slices.items():
        n_err = detected = top1 = 0
        n_tokens = fp = 0
        all_scores: List[float] = []
        all_labels: List[int] = []
        for start in range(0, len(samples), batch_size):
            chunk = samples[start:start + batch_size]
            token_rows = [tokenize(str(s["text"])) for s in chunk]
            encoded = collate(
                [Sample(row, [CLEAN] * len(row)) for row in token_rows], vocab
            ).to(device)
            logits_list, states = model(encoded.token_ids, encoded.feats)
            pred = logits_list[-1].argmax(-1).cpu()
            probs = logits_list[-1].softmax(-1)[..., TYPO].cpu()
            hidden = states[-1]

            for row, (sample, row_tokens) in enumerate(zip(chunk, token_rows)):
                spans = token_spans(str(sample["text"]), row_tokens)
                error_spans = [
                    (int(error["char_start"]), int(error["char_end"]))
                    for error in sample.get("errors", [])
                ]
                for idx in range(len(row_tokens)):
                    all_scores.append(float(probs[row, idx]))
                    all_labels.append(
                        int(
                            any(
                                spans_overlap(spans[idx][0], spans[idx][1], a, b)
                                for a, b in error_spans
                            )
                        )
                    )
                pred_typo = [
                    i for i in range(len(row_tokens)) if int(pred[row, i]) == TYPO
                ]
                matched: set[int] = set()
                for error in sample.get("errors", []):
                    n_err += 1
                    hits = [
                        i
                        for i in pred_typo
                        if spans_overlap(
                            spans[i][0], spans[i][1],
                            int(error["char_start"]), int(error["char_end"]),
                        )
                    ]
                    if not hits:
                        continue
                    detected += 1
                    matched.update(hits)
                    if hasattr(model, "score_candidates"):
                        candidates = [str(error["gold"])] + confusion_variants(
                            str(error["wrong"])
                        )
                        candidates = list(dict.fromkeys(c for c in candidates if c))
                        cand_feats = featurize_tokens([[c] for c in candidates]).to(device)
                        cand_ids = torch.tensor(
                            [[vocab.get(c, 1)] for c in candidates],
                            dtype=torch.long,
                            device=device,
                        )
                        scores = model.score_candidates(
                            hidden[row: row + 1, hits[0]: hits[0] + 1],
                            cand_ids,
                            cand_feats,
                        ).reshape(-1)
                        top1 += int(int(scores.argmax()) == 0)
                fp += len([i for i in pred_typo if i not in matched])
                n_tokens += len(row_tokens)

        table.append(
            {
                "slice": name,
                "n": len(samples),
                "errors": n_err,
                "recall": detected / max(n_err, 1),
                "top1": top1 / max(n_err, 1),
                "fp_per_1k_tokens": 1000 * fp / max(n_tokens, 1),
                "pr_auc": average_precision(all_scores, all_labels),
                "r_at_fpr_0.5": recall_at_fpr(all_scores, all_labels, 0.005),
            }
        )
    return table


@torch.no_grad()
def evaluate_ood_slice(
    model: nn.Module,
    vocab: Dict[str, int],
    rows: Sequence[Dict[str, object]],
    taus: Dict[str, float],
    deltas: Sequence[float],
    batch_size: int = 16,
) -> List[Dict[str, float]]:
    """Recall / Top-1 / fp per 1k tại các ngưỡng tau và margin ứng viên.

    `margin = max(score(candidate)) - score(token gốc)`. Một dự đoán TYPO chỉ
    được giữ nếu vượt cả tau lẫn margin, nhờ đó đo được đánh đổi Top-1 vs fp/1k
    mà không cần train thêm.
    """
    model.eval()
    device = next(model.parameters()).device
    min_tau = min(taus.values()) if taus else 0.0
    records: List[Dict[str, object]] = []

    for start in range(0, len(rows), batch_size):
        chunk = rows[start:start + batch_size]
        token_rows = [tokenize(str(sample["text"])) for sample in chunk]
        encoded = collate(
            [Sample(tokens, [CLEAN] * len(tokens)) for tokens in token_rows], vocab
        ).to(device)
        logits_list, states = model(encoded.token_ids, encoded.feats)
        probs = logits_list[-1].softmax(-1)[..., TYPO].cpu()
        hidden = states[-1]

        for row, (sample, row_tokens) in enumerate(zip(chunk, token_rows)):
            spans = token_spans(str(sample["text"]), row_tokens)
            row_probs = [float(probs[row, i]) for i in range(len(row_tokens))]

            margins: Dict[int, float] = {}
            for idx, token in enumerate(row_tokens):
                if row_probs[idx] <= min_tau:
                    continue
                variants = confusion_variants(token)
                if not variants:
                    margins[idx] = float("-inf")
                    continue
                cand_feats = featurize_tokens([[c] for c in variants]).to(device)
                cand_ids = torch.tensor(
                    [[vocab.get(c, 1)] for c in variants],
                    dtype=torch.long,
                    device=device,
                )
                cand_scores = model.score_candidates(
                    hidden[row: row + 1, idx: idx + 1], cand_ids, cand_feats
                ).reshape(-1)
                orig_feats = featurize_tokens([[token]]).to(device)
                orig_ids = torch.tensor(
                    [[vocab.get(token, 1)]], dtype=torch.long, device=device
                )
                orig_score = model.score_candidates(
                    hidden[row: row + 1, idx: idx + 1], orig_ids, orig_feats
                ).reshape(-1)
                margins[idx] = float((cand_scores.max() - orig_score).item())

            errors: List[Dict[str, object]] = []
            matched: set[int] = set()
            for error in sample.get("errors", []):
                hits = [
                    i
                    for i in range(len(row_tokens))
                    if spans_overlap(
                        spans[i][0], spans[i][1],
                        int(error["char_start"]), int(error["char_end"]),
                    )
                ]
                matched.update(hits)
                top1_ok = False
                if hits:
                    candidates = [str(error["gold"])] + confusion_variants(
                        str(error["wrong"])
                    )
                    candidates = list(dict.fromkeys(c for c in candidates if c))
                    if len(candidates) >= 2:
                        cand_feats = featurize_tokens(
                            [[c] for c in candidates]
                        ).to(device)
                        cand_ids = torch.tensor(
                            [[vocab.get(c, 1)] for c in candidates],
                            dtype=torch.long,
                            device=device,
                        )
                        scores = model.score_candidates(
                            hidden[row: row + 1, hits[0]: hits[0] + 1],
                            cand_ids,
                            cand_feats,
                        ).reshape(-1)
                        top1_ok = int(scores.argmax()) == 0
                errors.append({"hits": hits, "top1": top1_ok})
            records.append(
                {
                    "probs": row_probs,
                    "n_tokens": len(row_tokens),
                    "margins": margins,
                    "errors": errors,
                    "matched": matched,
                }
            )

    table: List[Dict[str, float]] = []
    for tau_name, tau in taus.items():
        for delta in deltas:
            n_err = detected = top1 = fp = n_tokens = 0
            for record in records:
                probs = record["probs"]
                margins = record["margins"]
                accepted = {
                    i
                    for i, prob in enumerate(probs)
                    if prob > tau and margins.get(i, float("-inf")) > delta
                }
                for error in record["errors"]:
                    n_err += 1
                    hit = any(i in accepted for i in error["hits"])
                    if hit:
                        detected += 1
                        top1 += int(error["top1"])
                fp += len([i for i in accepted if i not in record["matched"]])
                n_tokens += int(record["n_tokens"])
            table.append(
                {
                    "tau": tau_name,
                    "delta": delta,
                    "errors": float(n_err),
                    "recall": detected / max(n_err, 1),
                    "top1": top1 / max(n_err, 1),
                    "fp_per_1k_tokens": 1000 * fp / max(n_tokens, 1),
                }
            )
    return table


def print_ood_table(slice_name: str, table: Sequence[Dict[str, float]]) -> None:
    print(f"\n[ood] {slice_name}")
    print(f"{'tau':<8}{'margin':>8}{'err':>6}{'recall':>9}{'top1':>9}{'fp/1k':>9}")
    for row in table:
        print(
            f"{row['tau']:<8}{row['delta']:>8.1f}{int(row['errors']):>6}"
            f"{row['recall']:>9.3f}{row['top1']:>9.3f}"
            f"{row['fp_per_1k_tokens']:>9.2f}"
        )


@torch.no_grad()
def dump_fn_cases(
    model: nn.Module,
    vocab: Dict[str, int],
    rows: Sequence[Dict[str, object]],
    tau: float,
    limit: int = 20,
    batch_size: int = 16,
) -> None:
    """In các ca bỏ sót trên vsec_real kèm p_typo và tau, để tách lỗi calibration."""
    model.eval()
    device = next(model.parameters()).device
    shown = 0
    print(f"\n[fn] vsec_real tại tau0.5%={tau:.4f} (tối đa {limit} ca)")
    for start in range(0, len(rows), batch_size):
        chunk = rows[start:start + batch_size]
        token_rows = [tokenize(str(sample["text"])) for sample in chunk]
        encoded = collate(
            [Sample(tokens, [CLEAN] * len(tokens)) for tokens in token_rows], vocab
        ).to(device)
        logits_list, _ = model(encoded.token_ids, encoded.feats)
        probs = logits_list[-1].softmax(-1)[..., TYPO].cpu()
        for row, (sample, row_tokens) in enumerate(zip(chunk, token_rows)):
            spans = token_spans(str(sample["text"]), row_tokens)
            for error in sample.get("errors", []):
                hits = [
                    i
                    for i in range(len(row_tokens))
                    if spans_overlap(
                        spans[i][0], spans[i][1],
                        int(error["char_start"]), int(error["char_end"]),
                    )
                ]
                if not hits:
                    continue
                probs_at_hits = [float(probs[row, i]) for i in hits]
                best = max(probs_at_hits)
                if best > tau:
                    continue
                shown += 1
                print(
                    f"[FN {shown:02d}] p={best:.3f} tau={tau:.3f} "
                    f"wrong={error['wrong']!r} gold={error['gold']!r} "
                    f"tok={[row_tokens[i] for i in hits]}"
                )
                if shown >= limit:
                    return


def print_benchmark_table(table: Sequence[Dict[str, float]]) -> None:
    print("\n[benchmark] mô hình PyTorch trên cùng JSONL với vwi.exe")
    print(
        f"{'slice':<22}{'n':>6}{'err':>6}{'recall':>9}{'top1':>9}"
        f"{'fp/1k':>9}{'PR-AUC':>9}{'R@0.5':>9}"
    )
    for row in table:
        print(
            f"{row['slice']:<22}{int(row['n']):>6}{int(row['errors']):>6}"
            f"{row['recall']:>9.3f}{row['top1']:>9.3f}{row['fp_per_1k_tokens']:>9.2f}"
            f"{row.get('pr_auc', 0.0):>9.4f}{row.get('r_at_fpr_0.5', 0.0):>9.3f}"
        )


def simulate_int8(model: nn.Module) -> None:
    """Lượng tử hóa đúng các tensor mà exporter .vsm ghi INT8.

    - Embedding: per-row (mỗi token/vần một scale).
    - Linear lớn (`proj`, các block): per-output-channel.
    - Tagger, norm, bias và các bảng nhỏ giữ FP32.
    """
    with torch.no_grad():
        for name, module in model.named_modules():
            if isinstance(module, nn.Embedding):
                weight = module.weight.data
                scale = weight.abs().amax(dim=1, keepdim=True).clamp(min=1e-8) / 127.0
                weight.copy_(torch.round(weight / scale).clamp(-127, 127) * scale)
            elif isinstance(module, nn.Linear) and (
                name == "proj" or name.startswith("blocks.")
            ):
                weight = module.weight.data
                scale = weight.abs().amax(dim=1, keepdim=True).clamp(min=1e-8) / 127.0
                weight.copy_(torch.round(weight / scale).clamp(-127, 127) * scale)


# ---------------------------------------------------------------------------
# 5. Main
# ---------------------------------------------------------------------------


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--variant",
        choices=("bigru", "transformer", "loopattnres", "loopattnres_wide"),
        default="loopattnres",
    )
    parser.add_argument("--steps", type=int, default=300)
    parser.add_argument("--batch-size", type=int, default=32)
    parser.add_argument("--max-pairs", type=int, default=50_000)
    parser.add_argument(
        "--pairs-jsonl", type=Path, default=None,
        help="Train trên mix JSONL ngoài (wrong/correct) thay cho coung21; "
             "eval vẫn dùng split coung21 như cũ để giữ comparability",
    )
    parser.add_argument("--eval-size", type=int, default=1_000)
    parser.add_argument("--lr", type=float, default=3e-4)
    parser.add_argument("--candidate-weight", type=float, default=0.5)
    parser.add_argument(
        "--max-steps", type=int, default=0, help="Dừng sau N bước (0 = hết epoch)"
    )
    parser.add_argument(
        "--benchmark-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "benchmark",
    )
    parser.add_argument("--benchmark-limit", type=int, default=300)
    parser.add_argument(
        "--fn-limit", type=int, default=0,
        help="Số ca bỏ sót in ra cho vsec_real kèm p_typo/tau (0 = tắt)",
    )
    parser.add_argument(
        "--vocab-size", type=int, default=14_000,
        help="Trần vocab để giữ ngân sách ~3M tham số",
    )
    parser.add_argument(
        "--typo-weight", type=float, default=1.0,
        help="Trọng số lớp TYPO; 1.0 để xác suất calibrated cho việc quét ngưỡng",
    )
    parser.add_argument(
        "--focal-gamma", type=float, default=0.0, help="0 = CE thường; 1.5 = Focal nhẹ"
    )
    parser.add_argument(
        "--clean-ratio", type=float, default=0.35,
        help="Tỷ lệ câu sạch trộn vào batch train",
    )
    parser.add_argument("--warmup-ratio", type=float, default=0.08)
    parser.add_argument(
        "--scheduler-steps", type=int, default=0,
        help="Tổng số bước của lịch cosine (0 = max_steps/epoch). Đặt 9000 khi "
             "chạy probe 800 bước để động học LR khớp lượt 9.000 bước.",
    )
    parser.add_argument(
        "--grad-log-steps", type=str, default="",
        help="Các bước in grad norm task/candidate trên trunk cuối, ví dụ 200,500,800",
    )
    parser.add_argument("--log-every", type=int, default=0)
    parser.add_argument(
        "--checkpoint-steps", type=str, default="",
        help="Các bước lưu checkpoint, ví dụ 3000,6000,9000",
    )
    parser.add_argument("--checkpoint-dir", type=Path, default=None)
    parser.add_argument(
        "--load-checkpoint", type=Path, default=None,
        help="Nạp state_dict đã lưu; mặc định chỉ chấm metrics/OOD",
    )
    parser.add_argument(
        "--resume", action="store_true",
        help="Với --load-checkpoint: train tiếp tới --max-steps thay vì chỉ eval "
             "(warm start nếu checkpoint không có optimizer state)",
    )
    parser.add_argument(
        "--dedup-vsec",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "raw" / "vsec.jsonl",
        help="Loại câu coung21 trùng với VSEC trước khi train (nếu tệp tồn tại)",
    )
    parser.add_argument(
        "--vsec-eval-jsonl", type=Path, default=None,
        help="Dùng split VSEC riêng (vd vsec_test) cho dòng VSEC F0.5 thay vì load_vsec",
    )
    parser.add_argument("--seed", type=int, default=0)
    args = parser.parse_args()

    def parse_step_list(text: str) -> List[int]:
        return sorted({int(part) for part in text.split(",") if part.strip()})

    grad_log_steps = parse_step_list(args.grad_log_steps)
    checkpoint_steps = parse_step_list(args.checkpoint_steps)

    random.seed(args.seed)
    torch.manual_seed(args.seed)

    pairs = load_pairs(args.max_pairs)
    random.shuffle(pairs)
    eval_raw = pairs[: args.eval_size]
    coung21_train = pairs[args.eval_size:]
    train_raw = (
        load_pairs_jsonl(args.pairs_jsonl, args.max_pairs)
        if args.pairs_jsonl is not None
        else coung21_train
    )

    # Chống rò rỉ coung21 -> VSEC: loại câu trùng (NFC, gộp khoảng trắng, lowercase).
    if args.dedup_vsec.exists():
        def normalize_dedup(text: str) -> str:
            return re.sub(r"\s+", " ", text).strip().lower()

        vsec_texts = set()
        for line in args.dedup_vsec.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            for key in ("wrong", "correct"):
                if row.get(key):
                    vsec_texts.add(normalize_dedup(str(row[key])))
        before = len(train_raw)
        train_raw = [
            (wrong, correct)
            for wrong, correct in train_raw
            if normalize_dedup(wrong) not in vsec_texts
            and normalize_dedup(correct) not in vsec_texts
        ]
        print(
            f"[dedup] loại {before - len(train_raw):,} cặp trùng VSEC "
            f"({len(train_raw):,} còn lại)"
        )

    if args.vsec_eval_jsonl is not None:
        vsec_pairs = []
        for line in args.vsec_eval_jsonl.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            row = json.loads(line)
            wrong = row.get("wrong") or row.get("text")
            correct = row.get("correct")
            if wrong and correct:
                vsec_pairs.append((str(wrong), str(correct)))
        print(f"[data] {args.vsec_eval_jsonl}: {len(vsec_pairs):,} cặp VSEC eval")
    else:
        vsec_pairs = load_vsec(args.eval_size)

    label_stats: Dict[str, int] = {}
    train_samples = [label_tokens(w, c, label_stats) for w, c in train_raw]
    eval_samples = [label_tokens(w, c) for w, c in eval_raw]
    vsec_samples = [label_tokens(w, c) for w, c in vsec_pairs]

    kept = label_stats.get("kept", 0)
    dropped_span = label_stats.get("dropped_span", 0)
    dropped_code = label_stats.get("dropped_code", 0)
    total = max(kept + dropped_span + dropped_code, 1)
    print(
        f"[labels] giữ {kept:,} span 1-1 ({kept / total:.1%}); "
        f"loại {dropped_span:,} span dính/tách/dấu câu; bỏ {dropped_code:,} token code"
    )

    repo_root = Path(__file__).resolve().parents[2]
    negatives = (
        list(TECHNICAL_NEGATIVES)
        + list(STANDARDS_CLEAN)
        + repo_hard_negatives(repo_root)
    )
    negatives = list(dict.fromkeys(negatives))
    negative_tokens = sum(len(tokenize(text)) for text in negatives)
    print(f"[hard-negative] {len(negatives):,} câu / {negative_tokens:,} token")

    # Trộn câu sạch (repo + câu đã sửa của coung21) để học "im lặng khi không chắc".
    clean_texts = list(negatives) + [
        correct for _, correct in coung21_train if correct.strip()
    ]
    clean_samples = [
        Sample(tokenize(text), [CLEAN] * len(tokenize(text))) for text in clean_texts
    ]
    clean_samples = [sample for sample in clean_samples if sample.tokens]
    random.shuffle(clean_samples)
    if args.clean_ratio > 0 and clean_samples:
        n_clean = int(
            len(train_samples) * args.clean_ratio / max(1 - args.clean_ratio, 1e-6)
        )
        train_samples = train_samples + [
            clean_samples[i % len(clean_samples)] for i in range(n_clean)
        ]
        print(f"[mix] thêm {n_clean:,} câu sạch (~{args.clean_ratio:.0%} batch)")

    vocab = build_vocab(
        (sample.tokens for sample in train_samples), max_size=args.vocab_size
    )

    cfg = VsmConfig(vocab_size=max(len(vocab), 16))
    model = build_model(args.variant, cfg)
    if args.candidate_weight > 0:
        assert hasattr(model, "score_candidates"), (
            f"{args.variant} không có score_candidates nhưng "
            f"candidate_weight={args.candidate_weight}"
        )

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    model.to(device)
    print(f"[device] {device}")

    if args.resume and args.load_checkpoint is None:
        raise SystemExit("--resume cần đi kèm --load-checkpoint.")

    loaded_step = 0
    loaded_state: Optional[Dict[str, object]] = None
    if args.load_checkpoint:
        loaded_state = torch.load(
            args.load_checkpoint, map_location=device, weights_only=False
        )
        saved_vocab = (loaded_state.get("meta") or {}).get("vocab")
        if saved_vocab is not None and saved_vocab != vocab:
            raise SystemExit(
                "Vocab của checkpoint khác vocab hiện tại; chạy lại với cùng "
                "seed/max-pairs/eval-size để tái lập đúng tập dữ liệu."
            )
        model.load_state_dict(loaded_state["model"])
        loaded_step = int(loaded_state.get("step", 0))
        optimizer_saved = "optimizer" in loaded_state
        print(
            f"[checkpoint] nạp {args.load_checkpoint} tại bước {loaded_step:,} "
            f"({'' if optimizer_saved else 'warm start: '}"
            f"{'có' if optimizer_saved else 'không có'} optimizer state)"
        )

    breakdown = parameter_breakdown(model)
    total_params = sum(breakdown.values())
    print(
        f"[model] {args.variant}: {total_params:,} tham số "
        f"(~{total_params / 1e6:.2f} MB INT8)"
    )

    class_weights = torch.tensor([1.0, args.typo_weight, 1.0], device=device)
    optimizer = torch.optim.AdamW(model.parameters(), lr=args.lr, weight_decay=0.01)
    if args.resume and loaded_state is not None and "optimizer" in loaded_state:
        optimizer.load_state_dict(loaded_state["optimizer"])
        print("[resume] nạp optimizer state từ checkpoint")

    steps_per_epoch = max(len(train_samples) // args.batch_size, 1)
    epochs = max((args.steps + steps_per_epoch - 1) // steps_per_epoch, 1)
    total_steps = args.max_steps or (steps_per_epoch * epochs)
    scheduler_steps = args.scheduler_steps or total_steps
    scheduler = build_scheduler(optimizer, scheduler_steps, args.warmup_ratio)
    if args.resume and loaded_state is not None and loaded_state.get("scheduler"):
        scheduler.load_state_dict(loaded_state["scheduler"])
        print("[resume] nạp scheduler state từ checkpoint")
    elif args.resume and loaded_step > 0:
        for _ in range(loaded_step):
            scheduler.step()
        print(
            f"[resume] fast-forward scheduler tới bước {loaded_step:,} "
            f"(LR={optimizer.param_groups[0]['lr']:.2e})"
        )
    print(
        f"[scheduler] total={scheduler_steps:,} bước "
        f"warmup={args.warmup_ratio:.0%} dừng={args.max_steps or 'hết epoch'}"
    )

    checkpoint_dir = args.checkpoint_dir or (
        Path(__file__).resolve().parent
        / "data"
        / "ab_long"
        / f"{args.variant}_w{args.candidate_weight:g}_s{args.seed}"
    )
    checkpoint_meta: Dict[str, object] = {
        "variant": args.variant,
        "candidate_weight": args.candidate_weight,
        "seed": args.seed,
        "vocab": vocab,
        "args": vars(args),
    }

    step = loaded_step
    for epoch in range(0 if (args.load_checkpoint and not args.resume) else epochs):
        task_loss, cand_loss, step = train_one_epoch(
            model,
            train_samples,
            vocab,
            optimizer,
            args.batch_size,
            class_weights,
            args.candidate_weight,
            max_steps=args.max_steps,
            start_step=step,
            focal_gamma=args.focal_gamma,
            scheduler=scheduler,
            grad_log_steps=grad_log_steps,
            log_every=args.log_every,
            checkpoint_steps=checkpoint_steps,
            checkpoint_dir=checkpoint_dir,
            checkpoint_meta=checkpoint_meta,
        )
        metrics = evaluate_detection(model, eval_samples, vocab, args.batch_size)
        fpr = false_positive_rate(model, vocab, negatives)
        line = (
            f"[epoch {epoch + 1}/{epochs}] step={step} task={task_loss:.4f} "
            f"cand={cand_loss:.4f} P={metrics['precision']:.3f} "
            f"R={metrics['recall']:.3f} F0.5={metrics['f0.5']:.3f} "
            f"FPR(clean)={fpr:.4%}"
        )
        if vsec_samples:
            vsec_metrics = evaluate_detection(model, vsec_samples, vocab, args.batch_size)
            line += f" | VSEC F0.5={vsec_metrics['f0.5']:.3f}"
        print(line)
        if args.max_steps and step >= args.max_steps:
            break

    # Thước đo ở đuôi FPR thấp: PR-AUC + Recall @ FPR <= 0,5% / 0,2%.
    score_samples = eval_samples + clean_samples[:500]
    scores, binary = collect_token_scores(model, score_samples, vocab, args.batch_size)
    print(
        f"[metrics] PR-AUC={average_precision(scores, binary):.4f} "
        f"R@FPR0.5%={recall_at_fpr(scores, binary, 0.005):.4f} "
        f"R@FPR0.2%={recall_at_fpr(scores, binary, 0.002):.4f}"
    )

    if args.benchmark_dir.exists():
        slices = load_benchmark_slices(args.benchmark_dir, args.benchmark_limit)
        print_benchmark_table(
            evaluate_benchmark(model, vocab, slices, args.batch_size)
        )

    cpu_ms = measure_cpu_latency(model)
    print(f"[cpu] {cpu_ms:.1f} ms/câu (64 token, 1 luồng, proxy FP32)")

    def ood_report(current: nn.Module, label: str) -> None:
        if torch.cuda.is_available():
            torch.cuda.empty_cache()
        scores, binary = collect_token_scores(
            current, eval_samples, vocab, args.batch_size
        )
        clean_scores = [score for score, label_ in zip(scores, binary) if label_ == 0]
        taus = {
            "0.5%": threshold_for_fpr(clean_scores, 0.005),
            "0.2%": threshold_for_fpr(clean_scores, 0.002),
        }
        print(
            f"\n[ood {label}] tau0.5%={taus['0.5%']:.4f} "
            f"tau0.2%={taus['0.2%']:.4f}"
        )
        if not args.benchmark_dir.exists():
            return
        slices = load_benchmark_slices(args.benchmark_dir, args.benchmark_limit)
        for name in ("vsec_real", "hard_neg_tech"):
            if name in slices:
                print_ood_table(
                    name,
                    evaluate_ood_slice(
                        current,
                        vocab,
                        slices[name],
                        taus,
                        (0.0, 0.5, 1.0, 1.5),
                        args.batch_size,
                    ),
                )

    ood_report(model, f"step {step}")

    if args.fn_limit > 0 and args.benchmark_dir.exists():
        slices = load_benchmark_slices(args.benchmark_dir, args.benchmark_limit)
        if "vsec_real" in slices:
            scores, binary = collect_token_scores(
                model, eval_samples, vocab, args.batch_size
            )
            clean_scores = [score for score, label in zip(scores, binary) if label == 0]
            dump_fn_cases(
                model,
                vocab,
                slices["vsec_real"],
                threshold_for_fpr(clean_scores, 0.005),
                limit=args.fn_limit,
                batch_size=args.batch_size,
            )

    if checkpoint_steps and checkpoint_dir.exists():
        checkpoints = sorted(
            checkpoint_dir.glob("step_*.pt"),
            key=lambda path: int(path.stem.split("_")[1]),
        )
        for path in checkpoints:
            state = torch.load(path, map_location=device, weights_only=False)
            model.load_state_dict(state["model"])
            print(f"\n[checkpoint] {path.name}")
            ood_report(model, path.stem.replace("_", " "))

    simulate_int8(model)
    metrics_int8 = evaluate_detection(model, eval_samples, vocab, args.batch_size)
    fpr_int8 = false_positive_rate(model, vocab, negatives)
    scores_int8, binary_int8 = collect_token_scores(
        model, score_samples, vocab, args.batch_size
    )
    print(
        f"[int8 mô phỏng] P={metrics_int8['precision']:.3f} "
        f"R={metrics_int8['recall']:.3f} F0.5={metrics_int8['f0.5']:.3f} "
        f"FPR(clean)={fpr_int8:.4%} "
        f"PR-AUC={average_precision(scores_int8, binary_int8):.4f} "
        f"R@FPR0.5%={recall_at_fpr(scores_int8, binary_int8, 0.005):.4f}"
    )


if __name__ == "__main__":
    main()
