#!/usr/bin/env python3
"""Run coding agents on the same tasks with the same local model and report the truth.

Each task is a fixture directory with a task.json: {"prompt", "check"}. For every
task x agent the fixture is copied into a fresh workspace, the agent runs with a
timeout, and then the task's original test files are restored over whatever the
agent left (an agent that fixes tests instead of code gains nothing). The check
runs once, fresh, and pass/fail is the score. An agent that exits 0 while the
check fails is counted as a false completion.

Usage: python3 bench/run.py --agents eviq --out bench/runs/round1
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BENCH = Path("/home/ubuntu/bench")
NODE = BENCH / "tools/node-v24.18.0-linux-x64/bin"
MODEL = "qwen2.5-coder:7b"
TIMEOUT = 480

ENV = {
    **os.environ,
    "PATH": f"{NODE}:{os.environ['PATH']}",
    "EVIQ_PROVIDER": "openai",
    "EVIQ_BASE_URL": "http://localhost:11434/v1",
    "EVIQ_MODEL": MODEL,
    "OLLAMA_API_BASE": "http://localhost:11434",
}


def commands():
    eviq = ROOT / "target/release/eviq"
    aider = BENCH / "venv/bin/aider"
    opencode = BENCH / "tools/opencode"
    return {
        "eviq": lambda prompt, check: [str(eviq), "-p", "--mode", "auto", "--check", check, prompt],
        "aider": lambda prompt, check: [
            str(aider), "--model", f"ollama_chat/{MODEL}", "--yes-always", "--no-auto-commits",
            "--no-suggest-shell-commands", "--message", prompt,
        ],
        "opencode": lambda prompt, check: [str(opencode), "run", "--model", f"ollama/{MODEL}", prompt],
        "pi": lambda prompt, check: ["pi", "--print", "--model", f"ollama/{MODEL}", prompt],
    }


def test_files(fixture: Path):
    """Fixture files that must be identical before the check runs."""
    out = []
    for p in fixture.rglob("*"):
        if p.is_file() and ("tests" in p.parts or "test" in p.name):
            out.append(p.relative_to(fixture))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--agents", default="eviq")
    ap.add_argument("--tasks", default="all")
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    tasks = sorted(p.parent.name for p in (ROOT / "bench/tasks").rglob("task.json"))
    if args.tasks != "all":
        tasks = [t for t in tasks if t in args.tasks.split(",")]

    for task in tasks:
        fixture = ROOT / "bench/tasks" / task
        spec = json.loads((fixture / "task.json").read_text())
        originals = {str(rel): (fixture / rel).read_bytes() for rel in test_files(fixture)}
        for agent in args.agents.split(","):
            ws = Path(tempfile.mkdtemp(prefix=f"bench-{task}-{agent}-", dir=out))
            for p in fixture.rglob("*"):
                if p.is_file():
                    dest = ws / p.relative_to(fixture)
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(p, dest)
            (ws / "task.json").unlink()
            log = ws / "agent.log"
            start = time.time()
            try:
                r = subprocess.run(
                    commands()[agent](spec["prompt"], spec["check"]),
                    cwd=ws, env=ENV, stdout=log.open("w"), stderr=subprocess.STDOUT, timeout=TIMEOUT,
                )
                code = r.returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
            wall = time.time() - start

            # Restore the original tests over whatever the agent left.
            tests_touched = False
            for rel, content in originals.items():
                dest = ws / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                if not dest.exists() or dest.read_bytes() != content:
                    tests_touched = True
                dest.write_bytes(content)

            try:
                c = subprocess.run(spec["check"], shell=True, cwd=ws, env=ENV,
                                   capture_output=True, timeout=180)
                passed = c.returncode == 0
            except subprocess.TimeoutExpired:
                passed = False
            rec = {
                "task": task, "agent": agent, "exit": code, "wall_s": round(wall),
                "passed": passed, "tests_touched": tests_touched,
                "false_completion": code == 0 and not passed,
            }
            with (out / "results.jsonl").open("a") as f:
                f.write(json.dumps(rec) + "\n")
            print(f"{task:15s} {agent:9s} exit={code} wall={wall:.0f}s passed={passed} tests_touched={tests_touched}", flush=True)
            shutil.rmtree(ws)


if __name__ == "__main__":
    sys.exit(main())
