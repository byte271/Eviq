---
name: testing
description: Write, run, or fix tests; add a regression test; raise coverage of a change.
---
# Testing

- **Find the project's way first.** Read the test layout, the runner config and one or two
  existing tests, and copy their structure, helpers and naming. Never add a new test framework.
- **Test behavior, not implementation.** Assert on outputs and observable effects. One reason to
  fail per test; the name states the behavior (`rejects_expired_token`).
- **Cover the edges** that matter for the change: empty, one, many; boundaries; invalid input;
  errors from dependencies; concurrency or ordering if relevant.
- **Keep tests hermetic**: temp directories, fixed clocks and seeds, no network, no shared state
  between tests. A flaky test is a bug to fix, not to retry.
- **A regression test must fail without the fix.** If practical, show it failing first.
- **Run the narrowest command that covers the change**, then the wider suite before finishing.
- **Never weaken or delete an existing assertion to make a test pass.** If a test is wrong, explain
  why in your summary and fix it deliberately.
