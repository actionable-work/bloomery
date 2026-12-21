"""Manual Linux admission comparison. Embedded by the CLI."""
import contextlib
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import secrets
import shutil
import signal
import subprocess
import sys
import tempfile
import time


def refuse(force, cores, load, occupied):
    if not force and (occupied or load > cores / 4):
        sys.exit("another check or high load would distort this benchmark (override with --force)")


def another_check():
    for path in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            args = path.read_bytes().split(b"\0")
        except (FileNotFoundError, PermissionError, ProcessLookupError):
            continue
        if b"bloomery" in os.path.basename(args[0]) and b"check" in args[1:]:
            return True
    return False


def counters():
    fields = Path("/proc/stat").read_text().splitlines()[0].split()
    ticks = list(map(int, fields[1:9]))
    yield sum(ticks)
    yield ticks[3] + ticks[4]
    for resource in ("cpu", "io"):
        lines = Path("/proc/pressure", resource).read_text().splitlines()
        some = next(line for line in lines if line.startswith("some "))
        yield int(some.split("total=")[1])


def status(env):
    data = subprocess.check_output(
        [cli, "daemon", "status", "--json"], env=env, timeout=5
    )
    return json.loads(data)["result"]


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def launch(stack, args, root, env, log):
    stream = stack.enter_context(log.open("wb"))
    child = subprocess.Popen(
        [cli, *args], cwd=root, env=env, stdout=stream, stderr=subprocess.STDOUT
    )
    stack.callback(stop, child)
    return child


def serve(stack, tmp, env):
    socket = tmp / "daemon.sock"
    env["BLOOMERY_DAEMON_SOCKET"] = str(socket)
    server = launch(stack, ["daemon", "serve"], tmp, env, output / "server.log")
    deadline = time.monotonic() + 10
    while not socket.exists():
        if server.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError("private daemon failed to start, see server.log")
        time.sleep(0.02)
    status(env)


def fixture(tmp, index):
    root = tmp / str(index)
    source = Path(os.environ["BLOOMERY_BENCH_FIXTURE"])
    (root / ".bloomery").mkdir(parents=True)
    for name in ("flake.nix", ".bloomery/config.toml"):
        shutil.copyfile(source / name, root / name)
    shutil.copyfile(os.environ["BLOOMERY_BENCH_LOCK"], root / "flake.lock")
    (root / "nonce").write_text(secrets.token_hex(16))
    return root


def measure(mode, stack, tmp):
    env = os.environ.copy()
    env.pop("BLOOMERY_DAEMON_SOCKET", None)
    env.pop("BLOOMERY_DAEMON_PRIORITY", None)
    env["NIX_CONFIG"] = env.get("NIX_CONFIG", "") + f"\nmax-jobs = {cores}\n"
    roots = [fixture(tmp, i) for i in range(count)]
    if mode == "daemon":
        serve(stack, tmp, env)
    durations = [0.0] * count
    samples = []
    running = {}
    before = list(counters())
    start = time.monotonic()
    for i, root in enumerate(roots):
        log = output / f"{mode}-{i}.log"
        launched = time.monotonic()
        child = launch(stack, ["check", "--jobs", str(cores)], root, env, log)
        running[i] = child, launched, log
    sample_at = start
    while running:
        now = time.monotonic()
        if now - start > 1800:
            raise RuntimeError(f"{mode} exceeded 30 minutes")
        for i, (child, launched, log) in list(running.items()):
            if child.poll() is None:
                continue
            if child.returncode:
                raise RuntimeError(f"check failed, see {log}")
            durations[i] = round(now - launched, 4)
            del running[i]
        if running and mode == "daemon" and now >= sample_at:
            samples.append(status(env)["totals"]["queueWaitMs"])
            sample_at = now + 0.25
        if running:
            time.sleep(0.01)
    elapsed = now - start
    total, idle, cpu, io = (a - b for a, b in zip(counters(), before))
    result = dict(
        makespan_s=round(elapsed, 4),
        check_s=durations,
        utilization_pct=round(100 * (total - idle) / total, 3),
        cpu_some_pct=round(cpu / (elapsed * 10000), 3),
        io_some_pct=round(io / (elapsed * 10000), 3),
    )
    if mode == "daemon":
        builds = status(env)["daemon"]["cumulative"]["build"]["admitted"]
        identities = set()
        with (output / "server.log").open() as log:
            for line in log:
                if line.startswith("{"):
                    event = json.loads(line)
                    if event["decision"] == "admitted" and event["slots"]:
                        identities.add(event["identity"])
        if len(identities) != count:
            raise RuntimeError("too few build grants, inspect server.log")
        if not samples:
            raise RuntimeError("no daemon samples collected")
        samples.sort()
        result.update(build_grants=builds, queue_samples=len(samples))
        for p in (50, 95, 100):
            result[f"queue_wait_p{p}_ms"] = samples[(len(samples) * p - 1) // 100]
    return result


def interrupted(signum, frame):
    raise SystemExit(128 + signum)


def main():
    global cli, count, cores, output
    signal.signal(signal.SIGTERM, interrupted)
    cli, number, selection, directory, force = sys.argv[1:]
    count = int(number)
    cores = len(os.sched_getaffinity(0))
    output = Path(directory)
    started = datetime.now(timezone.utc).isoformat()
    load = os.getloadavg()[0]
    refuse(force == "true", cores, load, another_check())
    if "BLOOMERY_BENCH_FIXTURE" not in os.environ:
        repo = Path(subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip())
        os.environ["BLOOMERY_BENCH_FIXTURE"] = str(repo / "tests/daemon-bench")
        os.environ["BLOOMERY_BENCH_LOCK"] = str(repo / "tests/template-nix/flake.lock")
        os.environ["BLOOMERY_REVISION"] = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    nix = subprocess.check_output(["nix", "--version"], text=True).strip()
    output.mkdir()
    modes = ["native", "daemon"] if selection == "both" else [selection]
    if len(modes) == 2:
        # Warm the shared inputs before timing either policy.
        with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as stack:
            measure("native", stack, Path(tmp))
    with (output / "report.toml").open("w") as report:
        print(f"checks = {count}\ncores = {cores}", file=report)
        print(f"date = {started}", file=report)
        print(f"starting_load = {load}", file=report)
        print("bloomery_revision =", json.dumps(os.environ["BLOOMERY_REVISION"]), file=report)
        print("nix_version =", json.dumps(nix), file=report)
        for mode in modes:
            with contextlib.ExitStack() as stack:
                tmp = stack.enter_context(tempfile.TemporaryDirectory())
                result = measure(mode, stack, Path(tmp))
            print(f"\n[{mode}]", file=report)
            for key, value in result.items():
                print(f"{key} = {value}", file=report)
            report.flush()


if __name__ == "__main__":
    main()
