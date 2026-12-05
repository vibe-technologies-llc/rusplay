---
name: check
description: Run Rusplay's full verification (format, comment scan, clippy, tests). Use before every commit and after any change to Rust, WGSL or manifests.
---

# Check

Run `cargo xtask check` from the repository root. It stops at the first failure of, in order:

1. `cargo xtask fmt`, formatting Rust and TOML through `rust-formatter` (never `cargo fmt`), then
   `cargo xtask fmt --check` to confirm it is clean.
2. `cargo xtask comments`. Any finding is a comment that must go.
3. `cargo xtask lint`: clippy over the workspace, all targets and features, `-D warnings`.
4. `cargo xtask test`: cargo-nextest with `--workspace --all-features`, listing the run-time
   hardware skips after the summary.

CI runs the same steps, minus the formatting write, so a tree that passes here passes there.

Fix failures at the source. Do not add `#[allow]` to quiet clippy unless the lint is wrong for that
exact item, and then on the narrowest item.
