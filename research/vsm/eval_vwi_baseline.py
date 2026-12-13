"""Harness đo baseline vwi.exe trên benchmark JSONL 4 lát cắt.

Đo hai mốc:
- `symbolic`: vwi.exe mặc định (chỉ tầng luật xác định).
- `cascade`: bật `--context-hints` (mô hình 96/4 + bigram hiện có).

Chỉ số: Detection P/R/F0.5, Correction Top-1/Top-3, FPR trên lát sạch,
Latency p50/p95 (ms/câu, lấy `execution_time_ms` của báo cáo).

Chạy::

    python research/vsm/eval_vwi_baseline.py --mode both --jobs 8
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import tempfile
import time
import unicodedata
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

SEVERITY_RANK = {"advisory": 0, "suggestion": 1, "minor": 2, "major": 3, "critical": 4}
_TOKEN_RE = re.compile(r"\S+")
DEFAULT_REPO_ROOT = Path(__file__).resolve().parents[2]


# ---------------------------------------------------------------------------
# 1. Chạy vwi.exe
# ---------------------------------------------------------------------------


def run_vwi(
    exe: Path,
    text: str,
    register: str,
    mode: str,
    timeout: float,
) -> Dict[str, object]:
    with tempfile.NamedTemporaryFile(
        "w", suffix=".txt", delete=False, encoding="utf-8"
    ) as handle:
        handle.write(text)
        path = Path(handle.name)

    command = [
        str(exe), "check", "-i", str(path),
        "--register", register, "--format", "json",
    ]
    if mode == "cascade":
        command.append("--context-hints")

    started = time.perf_counter()
    try:
        proc = subprocess.run(command, capture_output=True, timeout=timeout)
        wall_ms = (time.perf_counter() - started) * 1000.0
        stdout = proc.stdout.decode("utf-8-sig", errors="replace").strip()
        stderr = proc.stderr.decode("utf-8", errors="replace").strip()
        try:
            report = json.loads(stdout) if stdout else {}
        except json.JSONDecodeError:
            report = {}
            stderr = f"{stderr}\n[invalid json] {stdout[:400]}"
        return {
            "report": report,
            "execution_time_ms": report.get("execution_time_ms", wall_ms),
            "wall_ms": wall_ms,
            "returncode": proc.returncode,
            "stderr": stderr,
        }
    except subprocess.TimeoutExpired:
        return {
            "findings": [], "execution_time_ms": timeout * 1000.0,
            "wall_ms": timeout * 1000.0, "returncode": -1, "stderr": "timeout",
        }
    finally:
        path.unlink(missing_ok=True)


# ---------------------------------------------------------------------------
# 2. So khớp finding với lỗi vàng
# ---------------------------------------------------------------------------


def nfc(text: object) -> str:
    return unicodedata.normalize("NFC", str(text or ""))


def overlaps(start: int, end: int, err_start: int, err_end: int) -> bool:
    return end > err_start and start < err_end


def byte_to_char(text: str, byte_offset: int) -> int:
    """Đổi byte offset UTF-8 sang char offset (Rust `char` = code point)."""
    encoded = text.encode("utf-8")
    return len(encoded[:byte_offset].decode("utf-8", errors="ignore"))


SCAN_SEVERITY = {"error": "major", "warning": "minor", "advisory": "advisory"}


def normalize_findings(
    report: Dict[str, object], text: str, scan_all_issues: bool
) -> List[Dict[str, object]]:
    """Đưa báo cáo đầy đủ và báo cáo scan về cùng một cấu trúc finding.

    Chế độ `--context-hints` của CLI xuất báo cáo scan (`issues`, offset BYTE,
    severity đã thu gọn). Các trường được quy đổi về char offset để so khớp với
    nhãn vàng (char offset trên chuỗi NFC).
    """
    findings: List[Dict[str, object]] = []

    for finding in report.get("findings", []) or []:
        findings.append(
            {
                "start": int(finding.get("start", 0)),
                "end": int(finding.get("end", 0)),
                "severity": str(finding.get("severity", "suggestion")),
                "suggestion": finding.get("suggestion"),
                "fix": finding.get("fix"),
                "matched_span": finding.get("matched_span"),
            }
        )

    for issue in report.get("issues", []) or []:
        if not scan_all_issues and str(issue.get("severity")) != "error":
            continue
        start = byte_to_char(text, int(issue.get("start", 0)))
        end = byte_to_char(text, int(issue.get("end", 0)))
        findings.append(
            {
                "start": start,
                "end": end,
                "severity": SCAN_SEVERITY.get(
                    str(issue.get("severity")), str(issue.get("severity"))
                ),
                "suggestion": issue.get("suggestion"),
                "fix": None,
                "matched_span": issue.get("raw"),
            }
        )

    return findings


def candidates_of(finding: Dict[str, object]) -> List[str]:
    out: List[str] = []
    suggestion = finding.get("suggestion")
    if isinstance(suggestion, str) and suggestion:
        out.append(suggestion)
    fix = finding.get("fix") or {}
    replacement = fix.get("replacement") if isinstance(fix, dict) else None
    if isinstance(replacement, str) and replacement and replacement not in out:
        out.append(replacement)
    return out


@dataclass
class SampleResult:
    slice: str
    tokens: int
    findings: int
    false_positives: int
    errors: int = 0
    detected: int = 0
    top1: int = 0
    top3: int = 0
    latency_ms: float = 0.0
    per_type: Dict[str, List[int]] = field(default_factory=dict)  # type -> [n, det, top1]
    error: Optional[str] = None


def score_sample(
    sample: Dict[str, object],
    result: Dict[str, object],
    min_severity: int,
    scan_all_issues: bool = False,
) -> SampleResult:
    text = str(sample.get("text", ""))
    findings = [
        finding
        for finding in normalize_findings(result.get("report", {}), text, scan_all_issues)
        if SEVERITY_RANK.get(str(finding.get("severity", "suggestion")), 0) >= min_severity
    ]
    errors = sample.get("errors", []) or []

    matched_findings = set()
    sample_result = SampleResult(
        slice=str(sample.get("slice", "")),
        tokens=len(_TOKEN_RE.findall(text)),
        findings=len(findings),
        false_positives=0,
        errors=len(errors),
        # Dùng wall-clock để 2 chế độ so được với nhau: báo cáo scan không có
        # execution_time_ms, còn chi phí khởi động tiến trình là như nhau.
        latency_ms=float(result.get("wall_ms", 0.0) or 0.0),
        error=str(result.get("stderr") or "") or None,
    )

    for err_idx, error in enumerate(errors):
        err_start, err_end = int(error["char_start"]), int(error["char_end"])
        overlapping = [
            (idx, finding)
            for idx, finding in enumerate(findings)
            if overlaps(int(finding.get("start", 0)), int(finding.get("end", 0)), err_start, err_end)
        ]
        for idx, _ in overlapping:
            matched_findings.add(idx)

        detected = bool(overlapping)
        sample_result.detected += int(detected)

        candidates: List[str] = []
        for _, finding in overlapping:
            for candidate in candidates_of(finding):
                if candidate not in candidates:
                    candidates.append(candidate)

        gold = nfc(error["gold"])
        top1 = detected and bool(candidates) and nfc(candidates[0]) == gold
        top3 = detected and gold in [nfc(c) for c in candidates[:3]]
        sample_result.top1 += int(top1)
        sample_result.top3 += int(top3)

        error_type = str(error.get("error_type", "UNKNOWN"))
        bucket = sample_result.per_type.setdefault(error_type, [0, 0, 0])
        bucket[0] += 1
        bucket[1] += int(detected)
        bucket[2] += int(top1)

    sample_result.false_positives = len(findings) - len(matched_findings)
    return sample_result


# ---------------------------------------------------------------------------
# 3. Tổng hợp
# ---------------------------------------------------------------------------


def f_score(precision: float, recall: float, beta: float = 0.5) -> float:
    beta2 = beta * beta
    denominator = beta2 * precision + recall
    if denominator <= 0:
        return 0.0
    return (1 + beta2) * precision * recall / denominator


def summarize(results: Sequence[SampleResult]) -> Dict[str, float]:
    errors = sum(r.errors for r in results)
    detected = sum(r.detected for r in results)
    top1 = sum(r.top1 for r in results)
    top3 = sum(r.top3 for r in results)
    findings = sum(r.findings for r in results)
    false_positives = sum(r.false_positives for r in results)
    tokens = sum(r.tokens for r in results)
    true_positive_findings = findings - false_positives

    precision = true_positive_findings / max(findings, 1)
    recall = detected / max(errors, 1)
    latencies = sorted(r.latency_ms for r in results)

    def percentile(values: Sequence[float], fraction: float) -> float:
        if not values:
            return 0.0
        index = min(len(values) - 1, max(0, int(round(fraction * (len(values) - 1)))))
        return values[index]

    return {
        "n_samples": len(results),
        "n_tokens": tokens,
        "n_errors": errors,
        "n_findings": findings,
        "n_false_positives": false_positives,
        "detection_precision": round(precision, 4),
        "detection_recall": round(recall, 4),
        "detection_f0.5": round(f_score(precision, recall), 4),
        "correction_top1": round(top1 / max(errors, 1), 4),
        "correction_top3": round(top3 / max(errors, 1), 4),
        "fpr_tokens_pct": round(100.0 * false_positives / max(tokens, 1), 4),
        "latency_p50_ms": round(percentile(latencies, 0.50), 2),
        "latency_p95_ms": round(percentile(latencies, 0.95), 2),
    }


def summarize_by_type(results: Sequence[SampleResult]) -> Dict[str, Dict[str, float]]:
    merged: Dict[str, List[int]] = {}
    for result in results:
        for error_type, bucket in result.per_type.items():
            target = merged.setdefault(error_type, [0, 0, 0])
            for idx in range(3):
                target[idx] += bucket[idx]
    return {
        error_type: {
            "n": bucket[0],
            "detected": bucket[1],
            "recall": round(bucket[1] / max(bucket[0], 1), 4),
            "top1": round(bucket[2] / max(bucket[0], 1), 4),
        }
        for error_type, bucket in sorted(merged.items())
    }


# ---------------------------------------------------------------------------
# 4. Main
# ---------------------------------------------------------------------------


def load_slices(benchmark_dir: Path, limit: int) -> Dict[str, List[Dict[str, object]]]:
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


def evaluate_mode(
    exe: Path,
    slices: Dict[str, List[Dict[str, object]]],
    mode: str,
    min_severity: int,
    jobs: int,
    timeout: float,
    scan_all_issues: bool = False,
) -> Dict[str, object]:
    tasks: List[Tuple[str, Dict[str, object]]] = [
        (name, sample) for name, rows in slices.items() for sample in rows
    ]

    def work(task: Tuple[str, Dict[str, object]]):
        name, sample = task
        result = run_vwi(
            exe, str(sample.get("text", "")), str(sample.get("register", "general")), mode, timeout
        )
        return name, score_sample(sample, result, min_severity, scan_all_issues)

    with ThreadPoolExecutor(max_workers=max(jobs, 1)) as pool:
        scored = list(pool.map(work, tasks))

    by_slice: Dict[str, List[SampleResult]] = {}
    for name, sample_result in scored:
        by_slice.setdefault(name, []).append(sample_result)

    summary = {name: summarize(results) for name, results in by_slice.items()}
    by_type = {
        name: summarize_by_type(results) for name, results in by_slice.items()
    }
    return {"mode": mode, "vwi": str(exe), "slices": summary, "by_error_type": by_type}


def print_table(payload: Dict[str, object]) -> None:
    print(f"\n===== {payload['mode']} =====")
    print(
        f"{'slice':<22}{'n':>6}{'err':>6}{'P':>8}{'R':>8}{'F0.5':>8}"
        f"{'@1':>8}{'@3':>8}{'FPR%':>8}{'p50ms':>8}{'p95ms':>8}"
    )
    for name, metrics in payload["slices"].items():
        print(
            f"{name:<22}{metrics['n_samples']:>6}{metrics['n_errors']:>6}"
            f"{metrics['detection_precision']:>8.3f}{metrics['detection_recall']:>8.3f}"
            f"{metrics['detection_f0.5']:>8.3f}{metrics['correction_top1']:>8.3f}"
            f"{metrics['correction_top3']:>8.3f}{metrics['fpr_tokens_pct']:>8.3f}"
            f"{metrics['latency_p50_ms']:>8.1f}{metrics['latency_p95_ms']:>8.1f}"
        )

    for name, types in payload["by_error_type"].items():
        if not types:
            continue
        print(f"\n-- {name} theo error_type --")
        for error_type, metrics in types.items():
            print(
                f"  {error_type:<20} n={metrics['n']:<5} "
                f"R={metrics['recall']:.3f} @1={metrics['top1']:.3f}"
            )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--vwi", type=Path, default=DEFAULT_REPO_ROOT / "target" / "release" / "vwi.exe"
    )
    parser.add_argument(
        "--benchmark", type=Path, default=Path(__file__).resolve().parent / "data" / "benchmark"
    )
    parser.add_argument("--mode", choices=("symbolic", "cascade", "both"), default="both")
    parser.add_argument("--limit", type=int, default=0, help="Giới hạn mẫu mỗi lát cắt (0 = tất cả)")
    parser.add_argument("--jobs", type=int, default=8)
    parser.add_argument("--timeout", type=float, default=120.0)
    parser.add_argument(
        "--min-severity", choices=tuple(SEVERITY_RANK), default="minor",
        help="Chỉ tính finding từ mức này trở lên là lỗi",
    )
    parser.add_argument(
        "--scan-all-issues",
        action="store_true",
        help="Chế độ cascade xuất báo cáo scan: tính cả issue mức advisory",
    )
    parser.add_argument(
        "--out-dir", type=Path, default=Path(__file__).resolve().parent / "data"
    )
    args = parser.parse_args()

    if not args.vwi.exists():
        raise SystemExit(f"Không thấy vwi.exe tại {args.vwi}")

    slices = load_slices(args.benchmark, args.limit)
    if not slices:
        raise SystemExit(f"Không có JSONL trong {args.benchmark}")

    modes = ["symbolic", "cascade"] if args.mode == "both" else [args.mode]
    min_severity = SEVERITY_RANK[args.min_severity]

    args.out_dir.mkdir(parents=True, exist_ok=True)
    for mode in modes:
        payload = evaluate_mode(
            args.vwi,
            slices,
            mode,
            min_severity,
            args.jobs,
            args.timeout,
            args.scan_all_issues,
        )
        print_table(payload)
        out_path = args.out_dir / f"baseline_vwi_{mode}.json"
        out_path.write_text(
            json.dumps(payload, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )
        print(f"[write] {out_path}")


if __name__ == "__main__":
    main()
