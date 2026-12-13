"""Chọn (tau, margin) trên hard_neg calib + vsec_val, báo cáo trên test, kèm INT8.

Chạy::

    python research/vsm/eval_d2_operating_point.py \
      --checkpoint "d2=research/vsm/data/ab_long/d2_transformer_w0.25_s0/step_9000.pt"
"""

from __future__ import annotations

import argparse
import json
import math
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

import torch

import benchmark_colab as bc
from eval_operating_points import is_style_variant, load_model, load_rows


def prepare_records(
    model: torch.nn.Module,
    vocab: Dict[str, int],
    rows: Sequence[Dict[str, object]],
    batch_size: int,
    min_tau: float,
) -> List[Dict[str, object]]:
    """Chấm 1 lát cắt: probs, margin từng token, hits + Top-1 từng lỗi."""
    device = next(model.parameters()).device
    records: List[Dict[str, object]] = []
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
            row_probs = [float(probs[row, i]) for i in range(len(tokens))]
            margins: Dict[int, float] = {}
            for idx, token in enumerate(tokens):
                if row_probs[idx] <= min_tau:
                    continue
                variants = bc.confusion_variants(token)
                if not variants:
                    margins[idx] = float("-inf")
                    continue
                cand_feats = bc.featurize_tokens([[c] for c in variants]).to(device)
                cand_ids = torch.tensor(
                    [[vocab.get(c, 1)] for c in variants],
                    dtype=torch.long,
                    device=device,
                )
                with torch.no_grad():
                    cand_scores = model.score_candidates(
                        hidden[row: row + 1, idx: idx + 1], cand_ids, cand_feats
                    ).reshape(-1)
                    orig_feats = bc.featurize_tokens([[token]]).to(device)
                    orig_ids = torch.tensor(
                        [[vocab.get(token, 1)]], dtype=torch.long, device=device
                    )
                    orig_score = model.score_candidates(
                        hidden[row: row + 1, idx: idx + 1], orig_ids, orig_feats
                    ).reshape(-1)
                margins[idx] = float((cand_scores.max() - orig_score).item())

            errors: List[Dict[str, object]] = []
            matched: set[int] = set()
            spans = bc.token_spans(str(sample["text"]), tokens)
            for error in sample.get("errors", []):
                hits = [
                    i
                    for i in range(len(tokens))
                    if bc.spans_overlap(
                        spans[i][0], spans[i][1],
                        int(error["char_start"]), int(error["char_end"]),
                    )
                ]
                matched.update(hits)
                top1_ok = False
                if hits:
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
                        top1_ok = int(scores.argmax()) == 0
                errors.append(
                    {"hits": hits, "top1": top1_ok, "style": is_style_variant(error)}
                )
            records.append(
                {
                    "probs": row_probs,
                    "margins": margins,
                    "errors": errors,
                    "matched": matched,
                    "n_tokens": len(tokens),
                }
            )
    return records


def aggregate(
    records: Sequence[Dict[str, object]],
    tau: float,
    margin: float,
    exclude_style: bool = False,
) -> Dict[str, float]:
    n_err = detected = top1 = fp = n_tokens = 0
    for record in records:
        probs = record["probs"]
        margins = record["margins"]
        accepted = {
            i
            for i, prob in enumerate(probs)
            if prob > tau and margins.get(i, float("-inf")) > margin
        }
        for error in record["errors"]:
            if exclude_style and error["style"]:
                continue
            n_err += 1
            if any(i in accepted for i in error["hits"]):
                detected += 1
                top1 += int(error["top1"])
        fp += len([i for i in accepted if i not in record["matched"]])
        n_tokens += int(record["n_tokens"])
    return {
        "errors": float(n_err),
        "recall": detected / max(n_err, 1),
        "top1": top1 / max(n_err, 1),
        "fp_per_1k": 1000 * fp / max(n_tokens, 1),
    }


def choose_tau(
    records: Sequence[Dict[str, object]], target_fp_per_1k: float, margin: float
) -> float:
    """Tau nhỏ nhất (recall tối đa) mà hard_neg fp/1k vẫn <= target."""
    scores = [
        prob
        for record in records
        for i, prob in enumerate(record["probs"])
        if record["margins"].get(i, float("-inf")) > margin
    ]
    if not scores:
        return 1.0
    n_tokens = sum(int(record["n_tokens"]) for record in records)
    allowed = int(target_fp_per_1k * n_tokens / 1000)
    ordered = sorted(scores, reverse=True)
    return ordered[allowed] if allowed < len(ordered) else float("-inf")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--checkpoint", action="append", required=True)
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
        "--vsec-val",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec" / "val.jsonl",
    )
    parser.add_argument(
        "--vsec-test",
        type=Path,
        default=Path(__file__).resolve().parent / "data" / "vsec" / "test.jsonl",
    )
    parser.add_argument("--batch-size", type=int, default=32)
    parser.add_argument("--targets", type=str, default="1.0,0.5")
    parser.add_argument("--margins", type=str, default="0.0,0.5,1.0")
    parser.add_argument("--min-tau", type=float, default=0.05)
    args = parser.parse_args()

    targets = [float(x) for x in args.targets.split(",") if x.strip()]
    margins = [float(x) for x in args.margins.split(",") if x.strip()]
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")

    hard_calib = load_rows(args.hard_neg_calib, 0)
    hard_test = load_rows(args.hard_neg_test, 0)
    vsec_val = load_rows(args.vsec_val, 0)
    vsec_test = load_rows(args.vsec_test, 0)

    for item in args.checkpoint:
        name, path = item.split("=", 1)
        model, vocab, variant, step = load_model(Path(path), device)
        print(f"\n===== {name} | {variant} | step {step:,} =====")

        calib_hard = prepare_records(
            model, vocab, hard_calib, args.batch_size, args.min_tau
        )
        calib_vsec = prepare_records(
            model, vocab, vsec_val, args.batch_size, args.min_tau
        )
        test_hard = prepare_records(
            model, vocab, hard_test, args.batch_size, args.min_tau
        )
        test_vsec = prepare_records(
            model, vocab, vsec_test, args.batch_size, args.min_tau
        )

        chosen: List[Tuple[float, float, float]] = []
        for target in targets:
            best_key: Optional[Tuple[float, float, float]] = None
            best_tau = 0.0
            best_margin = 0.0
            best_val: Dict[str, float] = {}
            for margin in margins:
                tau = choose_tau(calib_hard, target, margin)
                val = aggregate(calib_vsec, tau, margin)
                key = (val["recall"], val["top1"], -margin)
                if best_key is None or key > best_key:
                    best_key = key
                    best_tau, best_margin, best_val = tau, margin, val
            assert best_key is not None
            chosen.append((target, best_margin, best_tau))
            test = aggregate(test_vsec, best_tau, best_margin)
            test_style = aggregate(
                test_vsec, best_tau, best_margin, exclude_style=True
            )
            hard = aggregate(test_hard, best_tau, best_margin)
            print(
                f"[choose] hard_neg<={target:g}/1k margin={best_margin:g} "
                f"tau={best_tau:.4f} | val R={best_val['recall']:.3f} "
                f"Top1={best_val['top1']:.3f} | test vsec R={test['recall']:.3f} "
                f"Top1={test['top1']:.3f} fp/1k={test['fp_per_1k']:.2f} | "
                f"excl-style R={test_style['recall']:.3f} "
                f"Top1={test_style['top1']:.3f} | "
                f"hard_neg fp/1k={hard['fp_per_1k']:.2f}"
            )

        bc.simulate_int8(model)
        print("[int8] chấm lại tại operating point đã chọn")
        for target, margin, tau in chosen:
            test = aggregate(test_vsec, tau, margin)
            hard = aggregate(test_hard, tau, margin)
            print(
                f"[int8] hard_neg<={target:g}/1k margin={margin:g} tau={tau:.4f} | "
                f"vsec R={test['recall']:.3f} Top1={test['top1']:.3f} "
                f"fp/1k={test['fp_per_1k']:.2f} | hard_neg fp/1k={hard['fp_per_1k']:.2f}"
            )


if __name__ == "__main__":
    main()
