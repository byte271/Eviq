---
name: refactoring
description: Restructure, rename, extract, or simplify code without changing behavior.
---
# Refactoring

1. **Pin behavior first.** Run the existing tests. If the code you will move has no coverage,
   add characterization tests that capture what it does today, including odd cases.
2. **Find every use** before renaming or changing a signature: `grep` for the symbol (and string
   forms of it in configs, docs, reflection, serialization), and `outline` the module.
3. **Move in small, verified steps.** Each step compiles and passes tests: rename, then move,
   then change shape. Do not mix behavior changes into a refactor; do them separately.
4. **Delete what becomes dead.** No commented-out code, no unused re-exports, no compatibility
   shims unless the code is a public API with outside users.
5. **Keep public interfaces stable** unless the user asked to change them; say so when you do.
6. **Finish with the full build, tests and linter**, and summarize what moved where.
