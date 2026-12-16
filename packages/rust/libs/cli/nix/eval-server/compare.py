"""Compare all checks with the pinned Nix CLI on PATH. Run outside bloomery check."""

import concurrent.futures
import json
import os
import resource
import subprocess
import sys
import time
from pathlib import Path

server, ref, jobs, output = sys.argv[1:]
root = Path(output)
root.mkdir()
system = "x86_64-linux"
prefix = f"checks.{system}"
target = f"{ref}#{prefix}"
jobs = int(jobs)


def run(args, stats=None, data=None):
    env = os.environ.copy()
    if stats:
        env.update(NIX_SHOW_STATS="1", NIX_SHOW_STATS_PATH=str(stats))
    p = subprocess.run(
        args,
        check=False,
        input=data,
        capture_output=True,
        text=True,
        env=env,
        timeout=900,
    )
    if p.returncode:
        raise RuntimeError(p.stderr[-2000:])
    return p.stdout


def measure(label, action):
    def cpu():
        r = resource.getrusage(resource.RUSAGE_CHILDREN)
        return r.ru_utime + r.ru_stime

    start, before = time.monotonic(), cpu()
    rows = action()
    print(
        label, round(time.monotonic() - start, 2), round(cpu() - before, 2), flush=True
    )
    (root / label).write_text(json.dumps(rows))
    return rows


def cli(i):
    path = root / str(i)
    drv = run(
        ["nix", "eval", "--no-eval-cache", "--raw", f"{ref}#{attrs[i]}.drvPath"], path
    )
    return {"attr": attrs[i], "drvPath": drv, "stats": json.loads(path.read_text())}


def processes():
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        return list(pool.map(cli, range(len(attrs))))


def forks():
    lines = run([server, ref, system, str(jobs)], data="".join(a + "\n" for a in attrs))
    return [json.loads(line) for line in lines.splitlines()]


def compare(left, right, baseline):
    assert len(left) == len(right) == len(attrs)
    errors = []
    diffs = {
        k: [] for k in ("thunks", "function_calls", "allocated_bytes", "cpu_seconds")
    }
    for a, b in zip(left, right):
        if b["error"] or a["attr"] != b["attr"] or a["drvPath"] != b["drvPath"]:
            errors.append(b["attr"])
            continue

        def values(s):
            return (
                s["nrThunks"],
                s["nrFunctionCalls"],
                s["gc"]["totalBytes"],
                s["cpuTime"],
            )

        for k, total, common in zip(diffs, values(a["stats"]), values(baseline)):
            delta = max(0, total - common)
            diffs[k].append((abs(b["stats"][k] - delta), delta))
    print("path failures", len(errors), errors[:4])
    for k, pairs in diffs.items():
        if pairs:
            print(
                k,
                "max abs",
                max(pairs)[0],
                "max relative",
                max(d / max(v, 1e-9) for d, v in pairs),
                flush=True,
            )
    assert not errors
    assert all(d == 0 for key in ("thunks", "function_calls") for d, _ in diffs[key])
    assert all(d <= max(65536, v * 0.01) for d, v in diffs["allocated_bytes"])
    # Diagnostic only. The reference subtracts two different processes.
    misses = sum(d > 0.25 + v * 0.25 for d, v in diffs["cpu_seconds"])
    print("CPU outside 250 ms + 25%", misses, flush=True)


def baseline(label):
    path = root / label
    names = run(
        [
            "nix",
            "eval",
            "--no-eval-cache",
            "--json",
            target,
            "--apply",
            "builtins.attrNames",
        ],
        path,
    )
    return [f"{prefix}.{n}" for n in json.loads(names)], json.loads(path.read_text())


attrs, base = baseline("base")
print("checks", len(attrs), flush=True)
left = measure("cli", processes)
right = measure("fork", forks)
compare(left, right, base)
if os.getenv("REPEAT"):
    repeated, base = baseline("base2")
    assert repeated == attrs
    right = measure("fork2", forks)
    left = measure("cli2", processes)
    compare(left, right, base)
