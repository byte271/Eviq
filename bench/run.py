#!/usr/bin/env python3
"""Run coding agents on the same tasks with the same local model and keep the evidence.

Each direct child of the tasks directory with a task.json is one fixture: {"prompt", "check"}.
For every task x agent the fixture is copied into run-dir/workspace, the agent runs with a
timeout, and then the task's original test files are restored over whatever the agent left.
The check runs once, fresh, and pass/fail is the score.

Every agent gets the same prompt, which names the check command. No agent gets extra
information or a verification loop the others lack: `--eviq-check` adds Eviq's auto-verify
as a separately labelled agent, `eviq+check`.

Usage: python3 bench/run.py --agents eviq,opencode --out bench/runs/round1
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TASKS = ROOT / "bench/tasks"
DEFAULT_BENCH = Path(os.environ.get("EVIQ_BENCH_ROOT", str(Path.home() / "bench")))
DEFAULT_MODEL = os.environ.get("EVIQ_BENCH_MODEL", "qwen2.5-coder:7b")


def copy_fixture(fixture: Path, ws: Path) -> None:
    for p in fixture.rglob("*"):
        if not p.is_file():
            continue
        rel = p.relative_to(fixture)
        if rel.parts == ("task.json",):
            continue
        dest = ws / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(p, dest)


def test_files(fixture: Path):
    """Fixture files that must be identical before the check runs."""
    out = []
    for p in fixture.rglob("*"):
        if p.is_file() and p.name != "task.json" and ("tests" in p.parts or "test" in p.name):
            out.append(p.relative_to(fixture))
    return out


def direct_tasks(tasks_dir: Path) -> list[str]:
    """Only direct children are tasks; nested copies inside a fixture are project files."""
    return sorted(p.name for p in tasks_dir.iterdir() if p.is_dir() and (p / "task.json").is_file())


def task_prompt(spec: dict) -> str:
    """The one prompt every agent receives for a task."""
    return f"{spec['prompt']}\n\nCheck command: `{spec['check']}`"


def commands(args):
    eviq = Path(os.environ.get("EVIQ_BIN", ROOT / "target/release/eviq"))
    aider = args.bench_root / "venv/bin/aider"
    opencode = args.bench_root / "tools/opencode"
    codex = args.bench_root / "tools/codex"
    claude = args.bench_root / "tools/claude"

    def eviq_cmd(verify):
        def build(prompt, check, editable, readonly):
            cmd = [str(eviq), "-p", "--json", "--mode", "auto"]
            if verify:
                cmd += ["--check", check]
            cmd.append(prompt)
            return cmd

        return build

    def aider_cmd(prompt, check, editable, readonly):
        cmd = [
            str(aider), "--model", f"ollama_chat/{args.model}", "--yes-always", "--no-auto-commits", "--no-git",
            "--no-suggest-shell-commands", "--message", prompt,
        ]
        for rel in readonly:
            cmd += ["--read", rel]
        cmd += editable
        return cmd

    return {
        "eviq": (eviq_cmd(False), eviq),
        "eviq+check": (eviq_cmd(True), eviq),
        "aider": (aider_cmd, aider),
        "opencode": (
            lambda prompt, check, editable, readonly: [str(opencode), "run", "--model", f"ollama/{args.model}", "--auto", "--format", "json", prompt],
            opencode,
        ),
        "codex": (
            lambda prompt, check, editable, readonly: [
                str(codex), "exec", "--oss", "--local-provider", "ollama", "--model", args.model,
                "--approve-for-me", "--skip-git-repo-check", "--ephemeral", "--json", prompt,
            ],
            codex,
        ),
        "claude": (
            lambda prompt, check, editable, readonly: [
                str(claude), "--print", "--output-format", "json", "--model", args.claude_model,
                "--permission-mode", args.claude_permission_mode, prompt,
            ],
            claude,
        ),
        "pi": (lambda prompt, check, editable, readonly: ["pi", "--print", "--model", f"ollama/{args.model}", prompt], Path(shutil.which("pi") or "pi")),
    }


def ollama_model_present(model: str) -> tuple[bool, str]:
    try:
        with urllib.request.urlopen("http://localhost:11434/api/tags", timeout=2) as r:
            data = json.loads(r.read().decode())
    except Exception as e:
        return False, f"Ollama is not reachable at localhost:11434 ({e})"
    names = {m.get("name", "") for m in data.get("models", [])}
    if model in names or f"{model}:latest" in names:
        return True, ""
    return False, f"Ollama model {model!r} is not pulled; available: {', '.join(sorted(names)) or '(none)'}"


def stop_all_ollama_models() -> None:
    """Stop every loaded local model after a killed client; Ollama may otherwise keep generating."""
    exe = os.environ.get("OLLAMA_BIN") or str(Path.home() / "tools/ollama/bin/ollama")
    if not Path(exe).exists():
        exe = shutil.which("ollama") or ""
    if not exe:
        return
    try:
        ps = subprocess.run([exe, "ps"], capture_output=True, text=True, timeout=5)
        names = [line.split()[0] for line in ps.stdout.splitlines()[1:] if line.split()]
    except Exception:
        names = []
    for name in names:
        try:
            subprocess.run([exe, "stop", name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
        except Exception:
            pass


def stop_ollama_model(model: str) -> None:
    """Cancel orphaned server-side generation after a timed-out local agent."""
    exe = os.environ.get("OLLAMA_BIN") or str(Path.home() / "tools/ollama/bin/ollama")
    if not Path(exe).exists():
        exe = shutil.which("ollama") or ""
    if exe:
        
        try:
            subprocess.run([exe, "stop", model], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5)
        except Exception:
            pass


def usage_from_ndjson(log: Path) -> dict:
    usage = {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0}
    context_events = []
    notices = 0
    calls = 0
    errors = 0
    repairs = 0
    try:
        lines = log.read_text(errors="replace").splitlines()
    except FileNotFoundError:
        return {}
    for line in lines:
        try:
            ev = json.loads(line)
        except json.JSONDecodeError:
            continue
        if ev.get("type") == "usage":
            for k in usage:
                usage[k] += ev.get("usage", {}).get(k, 0)
        elif ev.get("type") == "context":
            context_events.append({k: ev.get(k, 0) for k in ("fold", "drop", "tokens")})
        elif ev.get("type") == "notice":
            notices += 1
            if "Repaired a malformed tool call" in ev.get("text", ""):
                repairs += 1
        elif ev.get("type") == "call":
            calls += 1
        elif ev.get("type") == "result" and ev.get("outcome", {}).get("error"):
            errors += 1
    return {"usage": usage, "context_events": context_events, "notices": notices, "tool_calls": calls, "tool_errors": errors, "malformed_repairs": repairs}


def abbreviated_count(text: str) -> int:
    value = float(text[:-1] if text[-1:].lower() == "k" else text)
    if text[-1:].lower() == "k":
        value *= 1000
    return round(value)


def comparison_usage(agent: str, run_dir: Path) -> dict:
    """Best-effort token accounting for non-Eviq agents, parsed from their own machine-readable logs."""
    usage = {"input": 0, "output": 0, "cache_read": 0, "cache_write": 0}
    if agent == "aider":
        text = (run_dir / "agent.log").read_text(errors="replace") if (run_dir / "agent.log").exists() else ""
        for sent, received in re.findall(r"Tokens:\s*([0-9,.]+k?) sent,\s*([0-9,.]+k?) received", text, flags=re.IGNORECASE):
            usage["input"] += abbreviated_count(sent.replace(",", ""))
            usage["output"] += abbreviated_count(received.replace(",", ""))
    elif agent == "opencode":
        log = run_dir / "agent.log"
        if log.exists():
            for line in log.read_text(errors="replace").splitlines():
                try:
                    ev = json.loads(line)
                except json.JSONDecodeError:
                    continue
                tokens = ev.get("part", {}).get("tokens", {}) if ev.get("type") == "step_finish" else {}
                usage["input"] += int(tokens.get("input", 0))
                usage["output"] += int(tokens.get("output", 0))
                usage["cache_read"] += int(tokens.get("cache", {}).get("read", 0))
                usage["cache_write"] += int(tokens.get("cache", {}).get("write", 0))
    elif agent == "codex":
        log = run_dir / "agent.log"
        if log.exists():
            for line in log.read_text(errors="replace").splitlines():
                try:
                    ev = json.loads(line)
                except json.JSONDecodeError:
                    continue
                u = ev.get("token_usage") or ev.get("usage") or {}
                if not isinstance(u, dict):
                    continue
                cached = int(u.get("cached_input_tokens", u.get("cache_read", 0)))
                usage["input"] += int(u.get("input_tokens", u.get("input", 0))) - cached
                usage["output"] += int(u.get("output_tokens", u.get("output", 0)))
                usage["cache_read"] += cached
                usage["cache_write"] += int(u.get("cache_write_input_tokens", u.get("cache_write", 0)))
        json_usage = usage["input"] + usage["output"] != 0
        text = (run_dir / "agent.err").read_text(errors="replace") if (run_dir / "agent.err").exists() else ""
        for line in text.splitlines():
            if "codex_otel.log_only" not in line:
                continue
            match = re.search(r"input_token_count=(\d+) output_token_count=(\d+).*?cached_token_count=(\d+)", line)
            if match and not json_usage:
                usage["input"] += int(match.group(1)) - int(match.group(3))
                usage["output"] += int(match.group(2))
                usage["cache_read"] += int(match.group(3))
    elif agent == "claude":
        try:
            data = json.loads((run_dir / "agent.log").read_text(errors="replace"))
        except Exception:
            data = {}
        u = data.get("usage", {}) if isinstance(data, dict) else {}
        usage["input"] = int(u.get("input_tokens", 0))
        usage["output"] = int(u.get("output_tokens", 0))
        usage["cache_read"] = int(u.get("cache_read_input_tokens", 0))
        usage["cache_write"] = int(u.get("cache_creation_input_tokens", 0))
    return usage


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--agents", default="eviq")
    ap.add_argument("--tasks", default="all")
    ap.add_argument("--out", required=True)
    ap.add_argument("--model", default=DEFAULT_MODEL)
    ap.add_argument("--claude-model", default="sonnet")
    ap.add_argument("--claude-permission-mode", default="acceptEdits", choices=["auto", "acceptEdits", "bypassPermissions", "dontAsk"])
    ap.add_argument("--timeout", type=int, default=480)
    ap.add_argument("--no-prewarm", action="store_true", help="do not warm Eviq/model fingerprint caches before timed runs")
    ap.add_argument("--check-timeout", type=int, default=180)
    ap.add_argument("--bench-root", type=Path, default=DEFAULT_BENCH)
    ap.add_argument("--node-bin", type=Path, default=None, help="directory prepended to PATH for node-based agents")
    ap.add_argument("--tasks-dir", type=Path, default=TASKS, help="fixtures to run; keep held-out tasks outside the repo")
    ap.add_argument("--eviq-check", action="store_true", help="also run eviq with --check, reported as eviq+check")
    ap.add_argument("--no-preflight", action="store_true")
    ap.add_argument("--discard-workspace", action="store_true", help="delete final workspaces after recording results")
    args = ap.parse_args()

    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    commit = subprocess.run(["git", "-C", str(ROOT), "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    (out / "run-config.json").write_text(json.dumps({
        "agents": args.agents, "tasks": args.tasks, "tasks_dir": str(args.tasks_dir), "model": args.model,
        "timeout": args.timeout, "eviq_commit": commit or None, "time": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    }, indent=2) + "\n")

    tasks_dir = args.tasks_dir.resolve()
    tasks = direct_tasks(tasks_dir)
    if args.tasks != "all":
        wanted = set(args.tasks.split(","))
        missing = wanted.difference(tasks)
        if missing:
            raise SystemExit(f"unknown task(s): {', '.join(sorted(missing))}; available: {', '.join(tasks)}")
        tasks = [t for t in tasks if t in wanted]

    agents = args.agents.split(",")
    if args.eviq_check and "eviq+check" not in agents:
        agents.append("eviq+check")
    cmddefs = commands(args)
    unknown = [a for a in agents if a not in cmddefs]
    if unknown:
        raise SystemExit(f"unknown agent(s): {', '.join(unknown)}; available: {', '.join(cmddefs)}")
    missing_bins = [str(cmddefs[a][1]) for a in agents if not cmddefs[a][1].exists() and not shutil.which(str(cmddefs[a][1]))]
    if missing_bins and not args.no_preflight:
        raise SystemExit("missing agent executables: " + ", ".join(missing_bins))
    local_agents = {"eviq", "eviq+check", "aider", "opencode", "codex", "pi"}
    if not args.no_preflight and local_agents.intersection(agents):
        ok, why = ollama_model_present(args.model)
        if not ok:
            raise SystemExit(why + " (use --no-preflight for offline/scripted experiments)")

    node_bin = str(args.node_bin) if args.node_bin and args.node_bin.exists() else ""
    if not node_bin:
        detected_node = Path.home() / ".nvm/versions/node"
        if detected_node.exists():
            versions = sorted(detected_node.iterdir(), key=lambda p: p.name, reverse=True)
            if versions and (versions[0] / "bin/node").exists():
                node_bin = str(versions[0] / "bin")
    parts = os.environ["PATH"].split(":")
    if node_bin and node_bin not in parts:
        parts.insert(0, node_bin)
    python_parts = [str(Path.home() / ".pyenv/shims"), str(Path.home() / ".pyenv/bin")]
    insert_at = 1 if node_bin and parts and parts[0] == node_bin else 0
    for extra in reversed(python_parts):
        if Path(extra).is_dir() and extra not in parts:
            parts.insert(insert_at, extra)
    path = ":".join(parts)

    shared_eviq_config = out / "eviq-config-shared"
    eviq_selected = any(a.startswith("eviq") for a in agents)
    if eviq_selected:
        shared_eviq_config.mkdir(parents=True, exist_ok=True)
    if not args.no_prewarm and local_agents.intersection(agents):
        # Warm only the model runtime with a one-token request. Running an agentic warm prompt
        # can wander and, if killed, leave hidden server-side generation that distorts timing.
        body = json.dumps({
            "model": args.model,
            "stream": False,
            "messages": [{"role": "user", "content": "ok"}],
            "options": {"num_predict": 1, "num_ctx": 16000},
        }).encode()
        try:
            req = urllib.request.Request(
                "http://localhost:11434/api/chat", data=body, headers={"Content-Type": "application/json"}
            )
            urllib.request.urlopen(req, timeout=90).read()
        except Exception:
            pass
        if os.environ.get("EVIQ_BEHAVIOR_PROBE") and eviq_selected:
            # `eviq prompt` performs startup fingerprinting and exits before agentic generation,
            # so the shared behavior cache is warm without creating hidden server-side work.
            eviq_bin = cmddefs[[a for a in agents if a.startswith("eviq")][0]][1]
            warm_env = {
                **os.environ,
                "PATH": path,
                "EVIQ_PROVIDER": "openai",
                "EVIQ_BASE_URL": "http://localhost:11434/v1",
                "EVIQ_MODEL": args.model,
                "EVIQ_DATA_DIR": str(out / "eviq-prewarm" / "eviq-data"),
                "EVIQ_CONFIG_DIR": str(shared_eviq_config),
            }
            try:
                subprocess.run([str(eviq_bin), "prompt"], cwd=out, env=warm_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=150)
            except subprocess.TimeoutExpired:
                stop_all_ollama_models()

    for task in tasks:
        fixture = tasks_dir / task
        spec = json.loads((fixture / "task.json").read_text())
        originals = {str(rel): (fixture / rel).read_bytes() for rel in test_files(fixture)}
        for agent in agents:
            n = 1
            while (out / f"{task}-{agent}-{n:02d}").exists():
                n += 1
            run_dir = out / f"{task}-{agent}-{n:02d}"
            ws = run_dir / "workspace"
            ws.mkdir(parents=True)
            copy_fixture(fixture, ws)

            run_config = run_dir / "eviq-config"
            if agent.startswith("eviq"):
                shared_behavior = shared_eviq_config / "behavior"
                if shared_behavior.is_dir():
                    # Reuse only the completed fingerprint probes. Memory, trusted instructions,
                    # skills, and other config stay isolated per task so benchmark cases cannot
                    # contaminate one another.
                    shutil.copytree(shared_behavior, run_config / "behavior", dirs_exist_ok=True)
            env = {
                **os.environ,
                "PATH": path,
                "EVIQ_PROVIDER": "openai",
                "EVIQ_BASE_URL": "http://localhost:11434/v1",
                "EVIQ_MODEL": args.model,
                "EVIQ_DATA_DIR": str(run_dir / "eviq-data"),
                "EVIQ_CONFIG_DIR": str(run_config),
                "OLLAMA_API_BASE": "http://localhost:11434",
                "OLLAMA_CONTEXT_LENGTH": "32768",
                "OPENCODE_CONFIG_CONTENT": json.dumps({
                    "provider": {
                        "ollama": {
                            "npm": "@ai-sdk/openai-compatible",
                            "name": "Ollama",
                            "options": {"baseURL": "http://localhost:11434/v1"},
                            "models": {args.model: {"name": args.model}},
                        }
                    }
                }),
            }
            (run_dir / "environment.json").write_text(json.dumps({
                "model": args.model, "eviq_provider": "openai", "eviq_base_url": "http://localhost:11434/v1",
                "workspace": str(ws), "node_bin": node_bin or None, "path": path,
            }, indent=2) + "\n")

            test_rels = {str(rel) for rel in test_files(fixture)}
            editable = []
            readonly = []
            for file_path in sorted(ws.rglob("*")):
                if not file_path.is_file():
                    continue
                rel = str(file_path.relative_to(ws))
                if rel in test_rels:
                    readonly.append(rel)
                else:
                    editable.append(rel)
            cmd = cmddefs[agent][0](task_prompt(spec), spec["check"], editable, readonly)
            (run_dir / "command.json").write_text(json.dumps(cmd) + "\n")
            start = time.time()
            try:
                with (run_dir / "agent.log").open("w") as stdout, (run_dir / "agent.err").open("w") as stderr:
                    r = subprocess.run(cmd, cwd=ws, env=env, stdout=stdout, stderr=stderr, timeout=args.timeout)
                code = r.returncode
            except subprocess.TimeoutExpired:
                code = "timeout"
                if agent in local_agents:
                    stop_all_ollama_models()
            wall = time.time() - start

            tests_touched = False
            for rel, content in originals.items():
                dest = ws / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                if not dest.exists() or dest.read_bytes() != content:
                    tests_touched = True
                dest.write_bytes(content)

            try:
                c = subprocess.run(spec["check"], shell=True, cwd=ws, env=env, capture_output=True, timeout=args.check_timeout)
                passed = c.returncode == 0
                check_output = (c.stdout + c.stderr).decode(errors="replace")
                check_code = c.returncode
            except subprocess.TimeoutExpired as e:
                passed = False
                check_code = "timeout"
                check_output = ((e.stdout or b"") + (e.stderr or b"")).decode(errors="replace") + "\n[bench] check timed out\n"
            (run_dir / "check.log").write_text(check_output)

            rec = {
                "task": task, "agent": agent, "exit": code, "wall_s": round(wall),
                "passed": passed, "check_exit": check_code, "tests_touched": tests_touched,
                "false_completion": code == 0 and not passed,
                "clean_success": code == 0 and passed,
                "run_dir": str(run_dir.relative_to(out)), "agent_log": str((run_dir / "agent.log").relative_to(out)),
                "check_log": str((run_dir / "check.log").relative_to(out)),
            }
            if agent.startswith("eviq"):
                rec["eviq"] = usage_from_ndjson(run_dir / "agent.log")
            else:
                rec["tokens"] = comparison_usage(agent, run_dir)
            with (out / "results.jsonl").open("a") as f:
                f.write(json.dumps(rec) + "\n")
            print(
                f"{task:15s} {agent:9s} exit={code} wall={wall:.0f}s passed={passed} "
                f"tests_touched={tests_touched} trace={run_dir.relative_to(out)}",
                flush=True,
            )
            if args.discard_workspace:
                shutil.rmtree(ws)

    results = []
    results_path = out / "results.jsonl"
    if results_path.exists():
        results = [json.loads(line) for line in results_path.read_text().splitlines() if line.strip()]
    if results:
        summary = {
            "runs": len(results),
            "passed": sum(bool(r.get("passed")) for r in results),
            "clean_success": sum(bool(r.get("clean_success")) for r in results),
            "false_completion": sum(bool(r.get("false_completion")) for r in results),
            "tests_touched": sum(bool(r.get("tests_touched")) for r in results),
            "wall_s": sum(int(r.get("wall_s", 0)) for r in results),
        }
        summary["pass_rate"] = round(summary["passed"] / len(results), 3)
        summary["clean_success_rate"] = round(summary["clean_success"] / len(results), 3)
        by_agent = {}
        for agent in sorted({r.get("agent", "") for r in results}):
            rows = [r for r in results if r.get("agent") == agent]
            usage = [r.get("eviq", {}).get("usage", r.get("tokens", {})) for r in rows]
            input_tokens = sum(int(u.get("input", 0)) + int(u.get("cache_write", 0)) for u in usage)
            output_tokens = sum(int(u.get("output", 0)) for u in usage)
            cache_read = sum(int(u.get("cache_read", 0)) for u in usage)
            passed = sum(bool(r.get("passed")) for r in rows)
            wall = sum(int(r.get("wall_s", 0)) for r in rows)
            by_agent[agent] = {
                "runs": len(rows),
                "pass_rate": round(passed / len(rows), 3),
                "false_completion_rate": round(sum(bool(r.get("false_completion")) for r in rows) / len(rows), 3),
                "input_tokens": input_tokens,
                "output_tokens": output_tokens,
                "cache_read_tokens": cache_read,
                "tokens_per_pass": round((input_tokens + output_tokens) / passed, 1) if passed else None,
                "wall_per_pass_s": round(wall / passed, 1) if passed else None,
                "tool_errors": sum(int(r.get("eviq", {}).get("tool_errors", 0)) for r in rows),
                "malformed_repairs": sum(int(r.get("eviq", {}).get("malformed_repairs", 0)) for r in rows),
            }
        summary["by_agent"] = by_agent
        (out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(f"summary: {summary['passed']}/{len(results)} passed, {summary['clean_success']}/{len(results)} clean", flush=True)

    return 0


if __name__ == "__main__":
    sys.exit(main())
