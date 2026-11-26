# Scripts and automation

## Shell scripts

```sh
#!/usr/bin/env bash
set -euo pipefail
IFS=$'\n\t'
```

- Quote every expansion: `"$file"`. Use `find ... -print0 | xargs -0` or `while IFS= read -r` loops
  for names with spaces.
- `mktemp -d` for scratch space, removed in a `trap ... EXIT`.
- Make it re-runnable: check before creating, skip what is done.
- `shellcheck script.sh` when available.

## Python scripts

- `argparse` for options, `pathlib` for paths, `logging` or plain prints for progress.
- A `--dry-run` flag for anything that moves, renames or deletes; run it dry first and show the plan.
- Exit non-zero on failure so callers notice.

## Batch work on files

1. List what will change (count and a sample) before changing anything.
2. Work on copies or write to a new folder; keep the originals until the user confirms.
3. Report what changed, what was skipped, and why.

Renames: build the full old→new map first, check for collisions, then apply.

## Scheduling

| Platform | Tool |
|---|---|
| Linux | `systemd` user timer (`systemctl --user`), or `crontab -e` |
| macOS | `launchd` agent in `~/Library/LaunchAgents` (`launchctl bootstrap gui/$UID file.plist`) |

Use absolute paths, set the environment the job needs, log to a file, and run the job once by hand
before scheduling it. Ask the user before adding anything that runs on its own.

## Text processing

`rg` to find, `sed -E` / `perl -pe` for substitutions (try without `-i` first), `jq` for JSON,
`yq` for YAML, `awk` for columns.
