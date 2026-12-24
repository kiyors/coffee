#!/usr/bin/env python3
"""Reproduce the coffee performance baselines.

Run from the repo root:

    python3 scripts/bench.py

`coffee update` and `coffee pin` are deliberately not timed: they are
network-bound and their cost is dominated by upstream servers, not by this
code. Their startup is covered by the CLI numbers below.
"""

import argparse
import json
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TMP = ROOT / "target" / "bench"


def run(cmd, **kwargs):
    return subprocess.run(cmd, cwd=ROOT, check=True, **kwargs)


def cargo(*args):
    run(["nix", "shell", ".#rust.stock", "-c", "cargo", *args],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def timed(cmd, runs):
    samples = []
    for _ in range(runs):
        start = time.perf_counter()
        subprocess.run(cmd, cwd=ROOT, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL)
        samples.append((time.perf_counter() - start) * 1000)
    return {
        "runs": runs,
        "median_ms": round(statistics.median(samples), 3),
        "mean_ms": round(statistics.mean(samples), 3),
    }


def build(skip):
    if skip:
        return
    TMP.mkdir(parents=True, exist_ok=True)
    for profile, flag in (("debug", []), ("release", ["--release"])):
        for variant, features in (("user", ["--no-default-features"]), ("full", [])):
            cargo("build", *flag, "-p", "coffee", *features)
            shutil.copy(ROOT / "target" / profile / "coffee",
                        TMP / f"coffee-{variant}-{profile}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--runs", type=int, default=60,
                        help="invocations per CLI timing (default: 60)")
    parser.add_argument("--skip-build", action="store_true",
                        help="reuse binaries already in target/bench")
    parser.add_argument("--json", action="store_true", help="emit JSON")
    args = parser.parse_args()

    build(args.skip_build)

    results = {"rev": run(["git", "rev-parse", "--short", "HEAD"],
                          capture_output=True, text=True).stdout.strip()}
    for profile in ("debug", "release"):
        for variant in ("user", "full"):
            binary = str(TMP / f"coffee-{variant}-{profile}")
            results[f"cli_{variant}_{profile}_help"] = timed([binary, "--help"], args.runs)
    results["flake_show"] = timed(["nix", "flake", "show", "--json"], min(args.runs, 10))
    results["cargo_test_workspace"] = timed(
        ["nix", "shell", ".#rust.stock", "-c", "cargo", "test", "--workspace"],
        min(args.runs, 5),
    )

    if args.json:
        print(json.dumps(results, indent=2))
    else:
        print(f"rev {results.pop('rev')}")
        for name, value in results.items():
            print(f"{name:30s} median={value['median_ms']:9.3f} ms  "
                  f"mean={value['mean_ms']:9.3f} ms  n={value['runs']}")


if __name__ == "__main__":
    sys.exit(main())
