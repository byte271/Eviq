# Parser fuzz targets

Install a nightly Rust toolchain and `cargo-fuzz`, then build with one Cargo
job. Run from the repository root:

```sh
for target in textual_tool_call shell_policy workspace_import session_loader; do
  mkdir -p "fuzz/corpus/$target"
  CARGO_BUILD_JOBS=1 cargo +nightly fuzz run "$target" "fuzz/corpus/$target" "fuzz/seeds/$target" -- -max_total_time=600
done
```

The workspace target exercises the authenticated envelope and, separately, the
decoded payload parser and scanner so mutations can reach code behind the
authentication boundary. None of the targets execute shell commands or write
imported data to a workspace.
