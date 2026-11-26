# Bench

Every agent gets the same model, the same prompt and the same information. A task is a directory
with `task.json` (`prompt`, `check`) and its files. After the agent finishes, the original tests are
restored and the check runs once; that run is the score.

```sh
python3 bench/run.py --agents eviq,opencode,aider --out bench/runs/<name>
```

- Keep held-out tasks outside this repository and pass `--tasks-dir`.
- `--eviq-check` adds `eviq+check` (Eviq's auto-verify loop) as a separate row. Compare agents on
  equal terms with plain `eviq`.
- Prompts and code must not contain hints for a specific task. A change that only helps the tasks
  here is overfitting, and it will be reverted.
- Each run writes `results.jsonl` and `summary.json`. Report the pass rate and false completions
  (the agent exited 0 but the check fails).
