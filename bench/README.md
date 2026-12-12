# Bench

Every agent gets the same model, prompt and information. A task is a directory with `task.json`
(`prompt`, `check`) and its files. After the agent finishes, the original tests are restored and the
check runs once. The internal suite is a regression check, not a public benchmark result. Do not
treat its runs as Terminal-Bench scores.

```sh
python3 bench/run.py --agents eviq,opencode,aider --out bench/runs/<name>
```

- Keep held-out tasks outside this repository and pass `--tasks-dir`.
- `--eviq-check` adds `eviq+check` (Eviq's auto-verify loop) as a separate row. Compare agents on
  equal terms with plain `eviq`.
- Prompts and code must not contain hints for a specific task. A change that only helps the tasks
  here is overfitting, and it will be reverted.
- Each run writes `results.jsonl` and `summary.json`. Use these files to investigate regressions,
  including false completions (the agent exited 0 but the check fails); do not publish a score from
  the internal suite.
