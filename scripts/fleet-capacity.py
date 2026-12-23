#!/usr/bin/env python3
"""Measure local Eve fixture workloads on Linux with /proc and no credentials."""

import argparse
import json
import math
import os
from pathlib import Path
import signal
import subprocess
from tempfile import TemporaryDirectory
import time

COUNTS = (1, 10, 30, 50, 100)
QUEUE_ITEMS = 8
FLEET_TURN_LIMIT = 8
POLL_SECONDS = 0.02
PROC = Path("/proc")


def process_tree(roots):
    pending = list(roots)
    seen = set()
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for task in (PROC / str(pid) / "task").glob("[0-9]*"):
            try:
                pending.extend(int(child) for child in (task / "children").read_text().split())
            except FileNotFoundError:
                pass
    return seen


def sample(roots):
    rss = pss = fds = 0
    missing_pss = 0
    for pid in process_tree(roots):
        proc = PROC / str(pid)
        try:
            fds += len(list((proc / "fd").iterdir()))
            status = (proc / "status").read_text()
            rss += next((int(line.split()[1]) for line in status.splitlines()
                         if line.startswith("VmRSS:")), 0)
            rollup = (proc / "smaps_rollup").read_text()
            pss += next(int(line.split()[1]) for line in rollup.splitlines()
                        if line.startswith("Pss:"))
        except (OSError, StopIteration):
            missing_pss += 1
    return rss, pss, fds, missing_pss


def workload(binary, home, mode, count, width, root):
    root.mkdir()
    env = {"PATH": os.environ["PATH"], "HOME": str(home),
           "EVE_CREDENTIALS_FILE": str(home / "credentials.env"),
           "EVE_CONFIG_FILE": str(home / "config")}
    jobs = []
    if mode == "queue":
        for index in range(count):
            directory = root / str(index)
            directory.mkdir()
            queue = directory / "work.queue"
            queue.write_text("".join(f"i{turn}\tlocal fixture prompt {turn}\n"
                                     for turn in range(QUEUE_ITEMS)))
            jobs.append((directory, directory / "events.ndjson", [
                "queue", "run", "work.queue", "--session-root", "session",
                "--events", "events.ndjson",
            ]))
    else:
        jobs.append((root, root / "fleet/fleet-status.tsv", [
            "fleet", "run", "--dir", "fleet", "--sessions", str(count),
            "--concurrency", str(width), "--turns", str(FLEET_TURN_LIMIT),
        ]))

    active = {}
    launched = 0
    start = time.monotonic()
    first = None
    peak_rss = peak_pss = peak_fds = missed = samples = 0
    try:
        while active or launched < len(jobs):
            while len(active) < width and launched < len(jobs):
                directory, _, args = jobs[launched]
                with (directory / "output.log").open("xb") as trace:
                    child = subprocess.Popen([binary, *args], cwd=directory, env=env,
                                             stdin=subprocess.DEVNULL, stdout=trace,
                                             stderr=subprocess.STDOUT, start_new_session=True)
                active[child.pid] = (child, directory)
                launched += 1
            rss, pss, fds, missing = sample(active)
            peak_rss, peak_pss, peak_fds = max(peak_rss, rss), max(peak_pss, pss), max(peak_fds, fds)
            missed += missing
            samples += 1
            now = time.monotonic()
            for pid, (child, directory) in list(active.items()):
                status = child.poll()
                if status is not None:
                    del active[pid]
                    if status:
                        raise RuntimeError((directory / "output.log").read_text())
            if first is None and any(event.exists() and event.stat().st_size
                                     for _, event, _ in jobs[:launched]):
                first = time.monotonic() - start
            if now - start > 240:
                raise TimeoutError(f"{mode} count={count} width={width}")
            if active:
                time.sleep(POLL_SECONDS)
    finally:
        for pid, (child, _) in active.items():
            try:
                os.killpg(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            child.wait()

    elapsed = time.monotonic() - start
    if first is None:
        raise RuntimeError(f"{mode} completed without a first event")
    if mode == "queue":
        turns = count * QUEUE_ITEMS
        for _, event, _ in jobs:
            last = json.loads(event.read_text().splitlines()[-1])
            assert last["event"] == "run-closed"
            assert last["completed"] == QUEUE_ITEMS and last["failed"] == last["unknown"] == 0
    else:
        rows = jobs[0][1].read_text().splitlines()
        assert rows[-1] == "# eve fleet status: done"
        reports = [line.split("\t") for line in rows if line.startswith("s-")]
        assert len(reports) == count
        assert all(report[1:7] == ["1", "Completed", "1", "1", "0", "0"] for report in reports), rows
        turns = count

    journals = sum(path.stat().st_size for path in root.rglob("seg-*.evej"))
    return dict(mode=mode, sessions=count, width=width, elapsed_s=round(elapsed, 3),
                first_event_s=round(first, 3), turns=turns, turns_per_s=round(turns / elapsed, 1),
                peak_tree_rss_kib=peak_rss, peak_sampled_tree_pss_kib=peak_pss,
                peak_tree_fds=peak_fds, missed_pss_reads=missed, samples=samples,
                journal_bytes=journals)


def idle_observer(binary, directory):
    directory.mkdir(parents=True, exist_ok=True)
    trace = directory / "observer.log"
    with trace.open("xb") as output, subprocess.Popen([
        binary, "fleet", "status", "--dir", str(directory / "missing-fleet"),
        "--follow", "--poll-ms", "100",
    ], stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT) as child:
        stat = PROC / str(child.pid) / "stat"

        def cpu_ticks():
            _, _, fields = stat.read_text().rpartition(") ")
            info = fields.split()
            return int(info[11]) + int(info[12])

        try:
            deadline = time.monotonic() + 5
            while "waiting for" not in trace.read_text():
                if child.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(f"observer did not begin waiting: {trace.read_text()}")
                time.sleep(POLL_SECONDS)
            before = cpu_ticks()
            start = time.monotonic()
            time.sleep(3)
            elapsed = time.monotonic() - start
            cpu_s = (cpu_ticks() - before) / os.sysconf("SC_CLK_TCK")
            assert child.poll() is None, trace.read_text()
        finally:
            child.terminate()
        return dict(mode="idle-fleet-observer", poll_ms=100, elapsed_s=round(elapsed, 3),
                    cpu_s=cpu_s, percent_one_core=round(100 * cpu_s / elapsed, 2))


def load_average():
    """Return the one-minute load average when the host exposes procfs."""
    try:
        return float(Path("/proc/loadavg").read_text().split()[0])
    except (OSError, IndexError, ValueError):
        return None


def positive_load(value):
    """Parse a finite, non-negative load threshold."""
    try:
        parsed = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("--max-load must be a number") from error
    if not math.isfinite(parsed) or parsed < 0:
        raise argparse.ArgumentTypeError("--max-load must be finite and non-negative")
    return parsed


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("eve", type=Path)
    cli.add_argument("--width", type=int, default=8, choices=range(1, 65))
    cli.add_argument("--sessions", type=int, nargs="+", default=COUNTS, choices=range(1, 101))
    cli.add_argument("--repeats", type=int, default=1, choices=range(1, 11))
    cli.add_argument(
        "--max-load",
        type=positive_load,
        help="refuse a repeat when /proc/loadavg one-minute load exceeds this value",
    )
    args = cli.parse_args()
    binary = args.eve.resolve(strict=True)
    with TemporaryDirectory(prefix="eve-fleet-capacity-") as temporary:
        directory = Path(temporary)
        home = directory / "home"
        home.mkdir()
        for repeat in range(args.repeats):
            load = load_average()
            if args.max_load is not None and (load is None or load > args.max_load):
                raise SystemExit(
                    f"refusing repeat {repeat + 1}: one-minute load {load!r} exceeds --max-load {args.max_load}"
                )
            print(json.dumps({"repeat": repeat + 1, "load_1m": load}), flush=True)
            print(json.dumps(idle_observer(binary, directory / f"{repeat}-idle")), flush=True)
            for index, count in enumerate(args.sessions):
                width = min(count, args.width)
                for mode in ("fleet", "queue"):
                    root = directory / f"{repeat}-{index}-{mode}"
                    result = workload(binary, home, mode, count, width, root)
                    result["repeat"] = repeat + 1
                    result["load_1m"] = load
                    print(json.dumps(result), flush=True)


if __name__ == "__main__":
    main()
