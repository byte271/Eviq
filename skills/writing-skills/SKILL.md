---
name: writing-skills
description: Write a new skill for Eviq or other agents, including what belongs in one, the SKILL.md format, keeping it short, and testing that it helps.
---
# Writing skills

A skill is a directory with a `SKILL.md` and, optionally, more files. Eviq lists only the name and
description in the system prompt and loads the rest when the model asks, so the description decides
when the skill is used.

```markdown
---
name: deploying          # lowercase words joined by hyphens; the directory has the same name
description: What it covers and when to load it, in one or two sentences with the words a user would say.
---
# Deploying

Steps, checks and pitfalls. Commands to copy. Nothing the model already knows.
```

## What makes a skill worth having

- **Specific knowledge:** this team's process, a tool's sharp edges, an order of steps that matters.
- **Short:** under a page in `SKILL.md`. Put long material in extra files (`reference.md`,
  `scripts/check.sh`) and say in `SKILL.md` when to load or run each; Eviq loads one with
  `skill {"name": ..., "file": ...}`.
- **Checkable steps:** each step says how to know it worked.
- **No secrets** and no machine-specific paths.

## Where it goes

- Personal: `~/.config/eviq/skills/<name>/`, or install a folder or git URL with `eviq skill add`.
- Project: `.eviq/skills/<name>/` (loads once the user trusts the workspace with `eviq trust add`).

## Test it

Ask for a task the skill should cover and check that the model loads it and follows it; then ask
for a nearby task it should not cover. Tighten the description until both behave.
