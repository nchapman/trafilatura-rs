# Scripts

Tooling for comparison with [trafilatura](https://github.com/adbar/trafilatura)
(Python), the reference, and
[go-trafilatura](https://github.com/markusmobius/go-trafilatura). The Go/Python
numbers in the README's benchmark tables come from these — re-run them
whenever a new upstream version ships.

The speed and quality harnesses all use the same fixtures and options
(fallback enabled, balanced focus, comments excluded) so the columns are
comparable:

- fixtures: `test-files/mock/{die-partei.net.luebeck.html, zeit.de.zugverkehr.html,
  reuters.com.parasite.html, pcgamer.com.skyrim.html}`
- corpus: `comparison-data/entries.json` (960 entries)
- the Rust side is `benches/extraction.rs` (`cargo bench`) and
  `tests/comparison_test.rs`

## Speed (single-document, median per page)

### Rust

```sh
cargo bench --bench extraction -- 'single_document|corpus'
```

### Go

From inside a go-trafilatura checkout (v2 module path):

```sh
go run /path/to/trafilatura-rs/scripts/bench_go.go \
    -testfiles /path/to/trafilatura-rs/test-files
```

Without `-corpus` only the single-document benchmarks run; add
`-corpus <entries.json>` for the corpus pass too. Like the Rust benchmark, it
skips the 26 entries that are not UTF-8, which leaves 934.
The `-single <file>` / `-single-n <N>` / `-no-fallback` flags benchmark one
file with mean timing instead.

### Python

```sh
python3 scripts/bench_speed.py            # add --corpus comparison-data/entries.json
```

Metadata is included, because the Rust and Go versions always extract it.

### How the README numbers are made

On an idle machine, one implementation at a time: start three runs at once
without pinning them to cores, and take the median of the three. Use the
latest releases and name the versions and the machine next to the table.

## Quality (960-entry corpus)

### Rust

```sh
cargo test --test comparison_test -- --nocapture
```

### Go

```sh
cd /path/to/go-trafilatura
go run /path/to/trafilatura-rs/scripts/compare_go.go \
    -corpus /path/to/trafilatura-rs/comparison-data/entries.json \
    -testfiles /path/to/trafilatura-rs/test-files
```

### Python

```sh
python3 scripts/compare_python.py          # scores on stderr
```

## Other

- `compare_rust.rs` — standalone Rust quality scorer (same evaluation as
  `comparison_test.rs`, usable outside `cargo test`).
- `diff_comparison.py` — per-file diff of Rust vs Go/Python extraction
  output, for drilling into quality differences.
- `convert_comparison_data` — rebuilds `comparison-data/` from
  go-trafilatura's `comparisonData` dump.

## Parity with Python trafilatura

Python trafilatura is the reference for this crate's behavior.
`comparison-data/python_reference.jsonl.gz` holds its output for every UTF-8
fixture, and `tests/parity_test.rs` fails if we match it less often than
`comparison-data/parity_floor.json` records.

```sh
cargo test --test parity_test -- --nocapture                # print scores
PARITY_REPORT=/tmp/parity cargo test --test parity_test     # write mismatching texts
PARITY_UPDATE=1 cargo test --test parity_test               # raise the floor
```

Regenerate the reference only when fixtures, variants or the pinned Python
version change:

```sh
python3 -m venv .venv-parity
.venv-parity/bin/pip install -r scripts/parity/requirements.txt
.venv-parity/bin/python scripts/parity/generate_reference.py
```

`comparison-data/python_snippets.jsonl.gz` holds the pages in Python's own unit
tests with its output for them. To record it again, pass a checkout of
trafilatura at the pinned version:

```sh
.venv-parity/bin/python scripts/parity/generate_snippets.py path/to/trafilatura
```

The same environment generates the tables in `src/metadata/data` (public
suffixes from courlan, month and day names from dateparser). Run this when
the pinned versions change:

```sh
.venv-parity/bin/python scripts/parity/generate_tables.py
```
