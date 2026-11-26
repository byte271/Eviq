---
name: releasing
description: Prepare a release, such as choosing the version number, writing the changelog, bumping versions everywhere they live, tagging, and checking what will ship.
---
# Releasing

1. **Find the process.** `CONTRIBUTING.md`, `RELEASING.md`, CI workflows, scripts in `package.json`
   or a `Makefile`. Follow it if it exists.
2. **Pick the version** with SemVer: breaking change → major (or minor before 1.0), new feature →
   minor, fix only → patch. List the changes since the last tag:
   `git log --oneline $(git describe --tags --abbrev=0)..HEAD`.
3. **Write the changelog** for users: what changed for them, grouped (Added, Changed, Fixed,
   Removed, Security), with migration steps for anything breaking. No commit hashes as content.
4. **Bump every place** the version lives (`Cargo.toml` and `Cargo.lock`, `package.json` and its
   lockfile, `pyproject.toml`, `__version__`, docs). Search for the old version string to be sure.
5. **Build and test** the release configuration exactly as CI will.
6. **Check what ships:** `cargo package --list`, `npm pack --dry-run`, `python -m build` and inspect
   the archive. No secrets, no test fixtures that do not belong, no missing files.
7. **Stop before publishing.** Tagging, pushing tags and publishing to a registry are the user's
   call: prepare the exact commands and let them run or approve them.
