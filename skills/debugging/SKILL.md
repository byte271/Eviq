---
name: debugging
description: Find and fix the root cause of a bug, crash, wrong output, or failing test.
---
# Debugging

1. **Reproduce first.** Run the failing test, command or input and capture the exact output. If
   you cannot reproduce it, say so and gather facts (versions, inputs, environment) before changing
   code. A fix you never saw fail is a guess.
2. **Read the error literally.** The first error, its file and line, and the stack frame inside
   this project are usually the real lead; later errors are often fallout.
3. **Form one hypothesis at a time** and test it with the cheapest experiment: a focused test,
   a print, a smaller input, `git log -p` on the suspect lines, `git bisect` for regressions.
4. **Locate the cause, not the symptom.** Ask why the bad value exists, then why again, until the
   answer is a specific line. Do not catch, ignore or special-case an error just to silence it.
5. **Fix minimally**, in the place that owns the invariant. Keep unrelated cleanups out.
6. **Prove it.** Re-run the original reproduction and the surrounding tests. Add a regression test
   that fails without the fix when the project has tests.
7. **Report** the cause in one or two sentences, the fix, and how it was verified.

Stop and tell the user if the root cause is outside the workspace (a dependency bug, the
environment, a service) instead of working around it silently.
