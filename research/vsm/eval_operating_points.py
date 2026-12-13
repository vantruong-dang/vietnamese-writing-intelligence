"""So checkpoint tại cùng hard_neg fp/1k và soi các FP calibration p > 0,99.

Chạy::

    python research/vsm/eval_operating_points.py \
      --checkpoint "coung21=research/vsm/data/ab_long/transformer_w0.25_s0/step_9000.pt" \
      --checkpoint "d1=research/vsm/data/ab_long/d1v2_transformer_w0.25_s0/step_9000.pt"
"""

from __future__ import annotations

import argparse
import difflib
import json
import random
from pathlib import Path
from typing import Dict, List, Sequence, Tuple

import torch

import benchmark_colab as bc
from model_loopattnres import VsmConfig


def load_rows(path: Path, limit: int) -> List[Dict[str, object]]:
    rows = [
        json.loads(line)
        for line in path.read_text(encoding="utf-8").splitlines()
        if line.strip()
    ]
    return rows[:limit] if limit > 0 else rows


def load_model(path: Path, device: torch.device):
    state = torch.load(path, map_location=device, weights_only=False)
    meta = state.get("meta") or {}
    vocab = meta["vocab"]
    variant = meta.get("variant", "transformer")
    cfg = VsmConfig(vocab_size=max(len(vocab), 16))
    model = bc.build_model(variant, cfg).to(device)
    model.load_state_dict(state["model"])
    model.eval()
    return model, vocab, variant, int(state.get("step", 0))


def probs_for_rows(
    model: torch.nn.Module,
    vocab: Dict[str, int],
    rows: Sequence[Dict[str, object]],
    batch_size: int,
) -> List[Tuple[List[str], List[float], torch.Tensor]]:
    device = next(model.parameters()).device
    out: List[Tuple[List[str], List[float], torch.Tensor]] = []
    for start in range(0, len(rows), batch_size):
        chunk = rows[start:start + batch_size]
        token_rows = [bc.tokenize(str(row["text"])) for row in chunk]
        encoded = bc.collate(
            [bc.Sample(tokens, [bc.CLEAN] * len(tokens)) for tokens in token_rows],
            vocab,
        ).to(device)
        with torch.no_grad():
            logits_list, states = model(encoded.token_ids, encoded.feats)
        probs = logits_list[-1].softmax(-1)[..., bc.TYPO].cpu()
        hidden = states[-1]
        for row, tokens in enumerate(token_rows):
            out.append(
                (
                    tokens,
                    [float(probs[row, i]) for i in range(len(tokens))],
                    hidden[row: row + 1],
                )
            )
    return out


def ignored_positions(wrong: str, correct: str) -> set[int]:
    """Token nằm trong bất kỳ opcode diff nào (không chỉ span 1-1 đã giữ nhãn).

    Những token này không phải CLEAN đáng tin: `label_tokens` bỏ chúng khỏi nhãn
    TYPO vì không phải diff 1-1, nhưng chúng vẫn là chỗ sai của coung21.
    """
    left = bc.tokenize(wrong)
    right = bc.tokenize(correct)
    ignored: set[int] = set()
    for tag, i1, i2, _, _ in difflib.SequenceMatcher(
        a=left, b=right, autojunk=False
    ).get_opcodes():
        if tag != "equal":
            ignored.update(range(i1, i2))
    return ignored


def is_style_variant(error: Dict[str, object]) -> bool:
    """hoà/hòa, Uỷ/Ủy, kĩ/kỹ: cùng mặt chữ gốc + thanh, chỉ khác vị trí dấu/i-y."""
    wrong = str(error["wrong"]).lower()
    gold = str(error["gold"]).lower()
    base_wrong, tone_wrong = bc.strip_tone(wrong)
    base_gold, tone_gold = bc.strip_tone(gold)
    if tone_wrong != tone_gold:
        return False
    return base_wrong.replace("y", "i") == base_gold.replace("y", "i")


def vsec_metrics(
    model: torch.nn.Module,
    vocab: Dict[str, int],
    rows: Sequence[Dict[str, object]],
    tau: float,
    batch_size: int,
    exclude_style: bool,
) -> Dict[str, float]:
    device = next(model.parameters()).device
    n_err = detected = top1 = fp = n_tokens = 0
    for start in range(0, len(rows), batch_size):
        chunk = rows[start:start + batch_size]
        token_rows = [bc.tokenize(str(row["text"])) for row in chunk]
        encoded = bc.collate(
            [bc.Sample(tokens, [bc.CLEAN] * len(tokens)) for tokens in token_rows],
            vocab,
        ).to(device)
        with torch.no_grad():
            logits_list, states = model(encoded.token_ids, encoded.feats)
        probs = logits_list[-1].softmax(-1)[..., bc.TYPO].cpu()
        hidden = states[-1]
        for row, (sample, tokens) in enumerate(zip(chunk, token_rows)):
            spans = bc.token_spans(str(sample["text"]), tokens)
            predicted = [
                i for i in range(len(tokens)) if float(probs[row, i]) > tau
            ]
            matched: set[int] = set()
            for error in sample.get("errors", []):
                all_hits = [
                    i
                    for i in range(len(tokens))
                    if bc.spans_overlap(
                        spans[i][0], spans[i][1],
                        int(error["char_start"]), int(error["char_end"]),
                    )
                ]
                matched.update(all_hits)
                if exclude_style and is_style_variant(error):
                    continue
                n_err += 1
                hits = [i for i in all_hits if i in predicted]
                if not hits:
                    continue
                detected += 1
                candidates = [str(error["gold"])] + bc.confusion_variants(
                    str(error["wrong"])
                )
                candidates = list(dict.fromkeys(c for c in candidates if c))
                if len(candidates) >= 2:
                    cand_feats = bc.featurize_tokens(
                        [[c] for c in candidates]
                    ).to(device)
                    cand_ids = torch.tensor(
                        [[vocab.get(c, 1)] for c in candidates],
                        dtype=torch.long,
                        device=device,
                    )
                    with torch.no_grad():
                        scores = model.score_candidates(
                            hidden[row: row + 1, hits[0]: hits[0] + 1],
                            cand_ids,
                            cand_feats,
                        ).reshape(-1)
                    top1 += int(int(scores.argmax()) == 0)
            fp += len([i for i in predicted if i not in matched])
            n_tokens += len(tokens)
    return {
        "errors": float(n_err),
        "recall": detected / max(n_err, 1),
        "top1": top1 / max(n_err, 1),
        "fp_per_1k": 1000 * fp / max(n_tokens, 1),
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--checkpoint", action="append", required=True,
        help="name=path, ví dụ coung21=.../step_9000.pt",
    )
    parser.add_argument("--max-pairs", type=int, default=100_000)
    parser.add_argument("--eval-size", type=int, default=2_000)
    parser.add_argument("--batch-size", type=int, default=32)
    parser.add_argument(
        "--benchmark-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "benchmark",
    )
    parser.add_argument("--benchmark-limit", type=int, default=300)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--fp-limit", type=int, default=15)
    args = parser.parse_args()

    checkpoints = []
    for item in args.checkpoint:
        name, path = item.split("=", 1)
        checkpoints.append((name, Path(path)))

    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    random.seed(args.seed)
    pairs = bc.load_pairs(args.max_pairs)
    random.shuffle(pairs)
    eval_raw = pairs[: args.eval_size]
    eval_samples = [bc.label_tokens(wrong, correct) for wrong, correct in eval_raw]

    hard_rows = load_rows(args.benchmark_dir / "hard_neg_tech.jsonl", args.benchmark_limit)
    vsec_rows = load_rows(args.benchmark_dir / "vsec_real.jsonl", args.benchmark_limit)

    for name, path in checkpoints:
        model, vocab, variant, step = load_model(path, device)
        print(
            f"\n===== {name} | {variant} | step {step:,} | "
            f"{sum(p.numel() for p in model.parameters()):,} tham số ====="
        )

        scores, labels = bc.collect_token_scores(
            model, eval_samples, vocab, args.batch_size
        )
        flat = 0
        shown = 0
        verified_clean: List[float] = []
        for (wrong, correct), sample in zip(eval_raw, eval_samples):
            ignored = ignored_positions(wrong, correct)
            for idx, token in enumerate(sample.tokens):
                prob = scores[flat]
                label = labels[flat]
                flat += 1
                if label == 0 and idx not in ignored:
                    verified_clean.append(prob)
                if shown >= args.fp_limit or label != 0 or prob <= 0.99:
                    continue
                context = " ".join(
                    sample.tokens[max(0, idx - 4): idx + 5]
                )
                print(f"[FP] p={prob:.4f} tok={token!r} ctx={context!r}")
                print(f"     wrong  ={wrong[:140]!r}")
                print(f"     correct={correct[:140]!r}")
                shown += 1
        print(f"[calib] in {shown} token p>0.99 mang nhãn CLEAN")

        hard_scores = [
            prob
            for _, probs, _ in probs_for_rows(model, vocab, hard_rows, args.batch_size)
            for prob in probs
        ]

        tau_v = bc.threshold_for_fpr(verified_clean, 0.005)
        hard_fp_v = (
            1000
            * sum(1 for prob in hard_scores if prob > tau_v)
            / max(len(hard_scores), 1)
        )
        m_all_v = vsec_metrics(
            model, vocab, vsec_rows, tau_v, args.batch_size, exclude_style=False
        )
        m_ex_v = vsec_metrics(
            model, vocab, vsec_rows, tau_v, args.batch_size, exclude_style=True
        )
        print(
            f"[op-verified] calib n={len(verified_clean):,} tau0.5={tau_v:.4f} "
            f"hard_neg fp/1k={hard_fp_v:.2f} | "
            f"vsec all: R={m_all_v['recall']:.3f} Top1={m_all_v['top1']:.3f} "
            f"fp/1k={m_all_v['fp_per_1k']:.2f} | "
            f"excl-style: R={m_ex_v['recall']:.3f} Top1={m_ex_v['top1']:.3f}"
        )

        for target in (1.0, 0.5):
            tau = bc.threshold_for_fpr(hard_scores, target / 1000.0)
            m_all = vsec_metrics(
                model, vocab, vsec_rows, tau, args.batch_size, exclude_style=False
            )
            m_ex = vsec_metrics(
                model, vocab, vsec_rows, tau, args.batch_size, exclude_style=True
            )
            print(
                f"[op] hard_neg<={target:g}/1k tau={tau:.4f} | "
                f"vsec all: R={m_all['recall']:.3f} Top1={m_all['top1']:.3f} "
                f"fp/1k={m_all['fp_per_1k']:.2f} n={int(m_all['errors'])} | "
                f"excl-style: R={m_ex['recall']:.3f} Top1={m_ex['top1']:.3f} "
                f"fp/1k={m_ex['fp_per_1k']:.2f} n={int(m_ex['errors'])}"
            )


if __name__ == "__main__":
    main()
