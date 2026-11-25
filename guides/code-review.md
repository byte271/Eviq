---
name: code-review
description: Review a diff, branch, or pull request for bugs, risks, and quality.
---
# Code review

Read the whole change and the code it touches before commenting. Then report findings in this
order, each with `path:line`, what is wrong, why it matters, and a concrete fix:

1. **Correctness**: logic errors, off-by-one, wrong conditions, unhandled errors and `None`/null,
   races, resource leaks, broken invariants, behavior changes the description does not mention.
2. **Security**: injection (SQL, shell, path), missing authorization, secrets in code or logs,
   unsafe deserialization, untrusted input reaching dangerous sinks.
3. **Tests**: is the new behavior tested, and would the tests catch the bug they claim to?
4. **Design and clarity**: duplication, wrong layer, misleading names, dead code.

Rules: verify each finding against the code (run it or the tests when you can); never report a
guess as a bug. Mark uncertain points as questions. Skip style nits a formatter or linter would
catch. If the change is good, say so briefly instead of inventing problems.
