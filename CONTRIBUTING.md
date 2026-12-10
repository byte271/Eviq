# Contributing

Every kind of contribution is welcome and counts, including code, tests, docs, bug reports, reviews,
benchmark tasks, security findings, translations and ideas. There is no CLA. Contributions are
accepted under the project license, Apache-2.0.

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

CI runs all four on Linux and macOS, plus `cargo deny`.

## Pull requests

- Keep each pull request to one concern, and add a test for any behavior you change.
- Run the four commands above before you push.
- Add yourself to [CONTRIBUTORS.md](CONTRIBUTORS.md) in the same pull request if you want to be
  listed.
- For a security issue that is not public yet, follow [SECURITY.md](SECURITY.md) instead of opening
  a pull request.

## Naming

Names follow these rules.

| What | Rule | Examples |
|---|---|---|
| Branches | [Conventional Branch](https://conventional-branch.github.io/): `type/short-description` | `feature/task-brief`, `bugfix/torn-session-log`, `release/v0.3.0-alpha.1` |
| Commits | [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): summary`; the scope is a module | `fix(sandbox): keep .git read-only` |
| Versions | [SemVer](https://semver.org/); tags `vX.Y.Z` or `vX.Y.Z-alpha.N` | `v0.3.0-alpha.1` |
| CLI | Collections are singular nouns with `list`/`add`/`rm`; one-shot actions are verbs | `eviq session rm`, `eviq doctor` |
| Tools | One lowercase word, or `snake_case`; the verb or noun models already know | `read`, `apply_patch`, `web_search` |
| MCP tools | `mcp__<server>__<tool>` | `mcp__github__create_issue` |
| Config and env | `snake_case` keys; `EVIQ_*` variables | `small_model`, `EVIQ_MODEL` |
| Modules | The singular domain noun the module owns | `snapshot.rs`, `subagent.rs` |

Product names are written as **Eviq** and **Eusophic**. The binary is `eviq`.

## Benchmark tasks

New tasks under `bench/tasks` are welcome. Prompts and code must never carry hints for a specific
task. See [bench/README.md](bench/README.md).
