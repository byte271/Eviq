---
name: upgrading
description: Upgrade dependencies, a framework or a language version safely, including reading changelogs for breaking changes, upgrading in small steps, and proving nothing broke.
---
# Upgrading

1. **Start green.** Run the build and tests before touching anything; note failures that already
   exist so they are not blamed on the upgrade.
2. **See what is outdated:** `cargo outdated`, `npm outdated`, `pip list --outdated`,
   `go list -u -m all`. Upgrading means changing dependencies, so confirm the plan with the user.
3. **Read the changelogs** between the current and target versions for breaking changes,
   deprecations and new minimum versions (language, OS, peers).
4. **One step at a time.** One major upgrade per commit; for a big jump, go through each major
   version. Update the lockfile with the project's own tool.
5. **Fix what broke** at the root: follow the migration guide; do not pin around a problem silently.
6. **Prove it:** full build, tests, lint, and a run of the app. Compare warnings before and after.
7. **Report:** what moved from which version to which, what code changed and why, and anything left
   (deprecations to address later).
