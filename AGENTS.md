# AGENTS.md

Rust port of [Python trafilatura](https://github.com/adbar/trafilatura) 2.4.0: HTML main-content and metadata extraction, plus uniffi bindings (Swift/Kotlin/Ruby/Dart/C#/JS) in `uniffi/`.

## Commands

```sh
cargo test                                      # full suite (fixtures + doc tests)
cargo test --lib metadata::dates                # fast loop for date-cascade work
cargo test --test parity_test -- --nocapture    # match rates with Python's recorded output
cargo fmt --check && cargo clippy --lib --all-targets
(cd uniffi/wasm && cargo check)                 # wasm32 build (restores Cargo.lock after)
cargo bench                                     # criterion: single_document / corpus / modes
cargo test --test comparison_test -- --nocapture  # 960-entry quality scores
make test-js                                    # or test-swift/test-kotlin/... for bindings
```

There is no `check` script; run the fmt/clippy/wasm lines above after changes.

## Layout

- `src/extraction/` — main content and comments; each file names the Python module it ports
- `src/metadata/` — title/sitename/author/date/...; `dates/` ports htmldate, `data/` holds generated tables
- `src/etree/` — lxml-like tree (text and tails on elements) that all extraction code uses; `src/xpaths.rs` ports Python's XPath rules onto it
- `src/dom/` — public `Document` (scraper); only used for `extract_document` and `prune_selector`
- `src/urls/` — courlan and `urllib.parse` semantics
- `test-files/{mock,comparison,simple}/`, `comparison-data/` — fixtures and the eval dataset

## Parity contract

Python trafilatura, pinned in `scripts/parity/requirements.txt`, is the oracle. When unsure what is right, run Python instead of reasoning about it; expected values in tests come from Python.

- `tests/parity_test.rs` compares with Python's recorded output and fails below `comparison-data/parity_floor.json`. Raise the floor after an improvement (`PARITY_UPDATE=1`), never lower it without a documented reason.
- `PARITY_REPORT=dir` writes the mismatching texts. `scripts/README.md` tells how to regenerate the recordings and tables.
- Every intentional deviation must be documented in `DEVIATIONS.md`.

## Platform gates

- wasm32-unknown-unknown has no clock: `chrono::Local::now()`, `Utc::now()` and `SystemTime::now()` compile but panic. Gate every use behind `#[cfg(not(target_arch = "wasm32"))]` with a fixed fallback (see `Range::until_today` in `src/metadata/dates/mod.rs`). `cargo check` does not notice, `make test-js` does.
- Tests must not pin the `TZ` env var: chrono ignores it on Windows, and `set_var` races sibling test threads. Inject `FixedOffset` at a seam instead.

## Releases

One tag does everything: pushing `vX.Y.Z` triggers five workflows — crates.io (`publish.yml`) plus Maven Central, NuGet, RubyGems, and Swift packages. All publish steps are tag-conditional; ordinary branch pushes never publish.

1. Bump `version` in `Cargo.toml` (refresh `Cargo.lock` via `cargo check`). Minor bump for new public API or changed defaults, patch otherwise.
2. Commit `Release vX.Y.Z` with the rationale; annotated tag; push `main` + tag together.
3. The crates.io publish is version-guarded (tag must match `Cargo.toml`), so bindings-only tags skip it; `workflow_dispatch` re-runs a single registry.
4. Watch `gh run list`, then `gh release create vX.Y.Z` — notes style follows previous releases, ending with the `vA...vB` compare link.

## Conventions

- MSRV 1.88, edition 2021.
- Commits: imperative subject, body explaining what and why (see `git log`).
- Perf numbers in README tables must be re-measured with `cargo bench`, never extrapolated. Machine drift is ±2%: use warm A/B/A runs before believing small deltas; prefer per-benchmark medians.
