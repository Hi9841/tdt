# /// script
# requires-python = ">=3.10"
# dependencies = ["whisper-normalizer==0.1.12"]
# ///
"""Audit WER and RTFX with and without TDT's bundled dictionary on identical decodes."""
import argparse
import csv
import json
import os
import statistics
import subprocess
from pathlib import Path

from accuracy import DESKTOP, edits, words

MODELS = ("cohere-transcribe-2.0-nano", "cohere-transcribe-2-q8", "parakeet-unified-en",
          "parakeet-tdt-0.6b-v3", "whisper-large-v3-turbo")


def run(exe, backend, model, subset):
    folder = DESKTOP / "target/accuracy" / subset
    args = [str(exe), "--dir", str(folder), "--model", model, "--audit-dictionary"]
    args.extend(["--device", "gpu" if backend == "CUDA" else "cpu"])
    env = os.environ.copy()
    for key in ("TRIT_DEVICE", "TDT_BIAS", "TDT_DICTIONARY", "TDT_TERMS", "TRIT_GPU_BACKEND"):
        env.pop(key, None)
    if backend == "CUDA":
        env["TRIT_GPU_BACKEND"] = "cuda"
    proc = subprocess.run(args, cwd=DESKTOP, env=env, capture_output=True,
                          text=True, encoding="utf-8", check=True)
    lines = proc.stdout.splitlines()
    devices = [line for line in lines if line.startswith("Speech backend: ")]
    if len(devices) != 1 or backend not in devices[0] or "fallback" in proc.stderr.lower():
        raise RuntimeError(f"{devices} {proc.stderr}")
    rows = [json.loads(line[6:]) for line in lines if line.startswith("AUDIT ")]
    expected = {p.name for p in folder.glob("*.wav")}
    if len(rows) != len(expected) or len(rows) != (40 if subset == "tech" else 200) or {
            r["clip"] for r in rows} != expected:
        raise RuntimeError(f"Incomplete audit for {model} {subset}")
    for row in rows:
        ref = words((folder / row["clip"]).with_suffix(".txt").read_text(encoding="utf-8-sig"))
        row["words"] = len(ref)
        for key in ("raw", "formatted"):
            row[key + "_errors"] = edits(ref, words(row[key]))
    return rows


def summarize(rows):
    def total(key):
        return sum(r[key] for r in rows)
    duration = total("seconds")
    raw = total("decode_ns")
    check = total("refresh_ns")
    fmt = total("format_ns")
    on = raw + check + fmt
    count = len(rows)
    times = sorted((r["decode_ns"] + r["refresh_ns"] + r["format_ns"]) / 1e6 for r in rows)
    return dict(clips=count, words=total("words"), errors_off=total("raw_errors"),
                errors_on=total("formatted_errors"),
                wer_off=round(100 * total("raw_errors") / total("words"), 3),
                wer_on=round(100 * total("formatted_errors") / total("words"), 3),
                changed=sum(r["raw"] != r["formatted"] for r in rows),
                worse=sum(r["raw_errors"] < r["formatted_errors"] for r in rows),
                audio_s=round(duration, 4), raw_s=round(raw / 1e9, 6),
                check_us=round(check / count / 1000, 3), format_us=round(fmt / count / 1000, 3),
                rtfx_off=round(duration * 1e9 / raw, 3), rtfx_on=round(duration * 1e9 / on, 3),
                median_ms=round(statistics.median(times), 3), p95_ms=round(times[int(count * 0.95)], 3),
                cost_pct=round(100 * (check + fmt) / on, 5))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sets", nargs="+", choices=["clean", "other", "tech"], default=["clean", "other", "tech"])
    parser.add_argument("--backend", choices=["CPU", "CUDA"], required=True)
    parser.add_argument("--max-cost-pct", type=float, default=0.2,
                        help="Fail above this RTFX loss per model and set (default 0.2 percent)")
    args = parser.parse_args()
    failures = []
    with args.output.open("w", newline="") as out:
        writer = None
        for model in MODELS:
            for subset in args.sets:
                rows = run(args.exe.resolve(), args.backend, model, subset)
                report = dict(backend=args.backend, model=model, subset=subset, **summarize(rows))
                if writer is None:
                    writer = csv.DictWriter(out, fieldnames=list(report), lineterminator="\n")
                    writer.writeheader()
                writer.writerow(report)
                out.flush()
                print(model, subset, report["errors_off"], report["errors_on"],
                      report["rtfx_off"], report["rtfx_on"], report["cost_pct"], flush=True)
                for row in rows:
                    if row["raw"] != row["formatted"]:
                        print(row["clip"], row["raw"], "=>", row["formatted"])
                if report["worse"] or report["cost_pct"] > args.max_cost_pct:
                    failures.append((model, subset))
    if failures:
        raise SystemExit(f"Dictionary regression, inspect {failures}")


if __name__ == "__main__":
    main()
