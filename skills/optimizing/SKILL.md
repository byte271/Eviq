---
name: optimizing
description: Make code faster or lighter (CPU, memory, startup, I/O, queries) by measuring first, finding the real bottleneck, and proving the gain.
---
# Optimizing

1. **Define the target.** Which operation, how slow now, how fast is enough, on what input. Without
   a number there is no finish line.
2. **Measure before changing.** Build a repeatable benchmark at a realistic size. Run it several
   times and note the spread.
3. **Profile; do not guess.**

   | Language | Profiler |
   |---|---|
   | Rust | `cargo build --release`, then `perf record -g` and `perf report`, or `cargo flamegraph` |
   | Python | `python -m cProfile -s cumtime script.py`, `py-spy top`, `py-spy record` |
   | Node | `node --cpu-prof`, Chrome DevTools |
   | Go | `pprof` (`go test -cpuprofile`) |
   | SQL | `EXPLAIN ANALYZE` |
   | Any | `time`, `/usr/bin/time -v` for peak memory |

4. **Fix the biggest cost first.** Usually an algorithm, repeated work, I/O in a loop, an N+1 query,
   or a missing index; rarely micro-tuning.
5. **Keep behavior identical.** Run the tests after every change.
6. **Prove it.** Re-run the benchmark with the same input and report before → after, with the
   spread. Revert changes that do not pay for their complexity.
