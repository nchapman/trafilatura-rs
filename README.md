# trafilatura

[![Crates.io](https://img.shields.io/crates/v/trafilatura.svg)](https://crates.io/crates/trafilatura)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust: 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)
[![NuGet](https://img.shields.io/nuget/v/Trafilatura)](https://www.nuget.org/packages/Trafilatura)

Extract readable content, comments, and metadata from web pages.

A Rust port of the Python [trafilatura](https://github.com/adbar/trafilatura)
library by Adrien Barbaresi. Its output is tested against Python trafilatura
2.4.0: by default, the text is the same on 1,028 of 1,050 test pages. Known
differences are listed in [DEVIATIONS.md](DEVIATIONS.md).

## Usage

Add to your `Cargo.toml`:

```toml
[dependencies]
trafilatura = "0.7"
```

### Library

```rust
use trafilatura::{extract, Options};

let html = r#"<html><body>
  <nav>Menu items</nav>
  <article><p>This is the main article content.</p></article>
  <footer>Copyright 2024</footer>
</body></html>"#;

let result = extract(html, &Options::default()).unwrap();
println!("{}", result.content_text);   // "This is the main article content."
println!("{}", result.metadata.title); // extracted <title> or og:title
```

### With options

```rust
use trafilatura::{extract, Options, ExtractionFocus};

let opts = Options::default()
    .with_fallback(true)              // use readability fallback
    .with_links(true)                 // preserve <a> tags in HTML output
    .with_focus(ExtractionFocus::FavorRecall); // extract more content

let result = extract(html, &opts).unwrap();
```

### Markdown output

Enable the `markdown` feature to convert extracted content to Markdown:

```toml
[dependencies]
trafilatura = { version = "0.7", features = ["markdown"] }
```

```rust
use trafilatura::{extract, create_markdown_document, Options};

let result = extract(html, &Options::default()).unwrap();

// Just the content as markdown:
let md = result.content_markdown();

// Full document with YAML front matter + content + comments:
let doc = create_markdown_document(&result);
```

### CLI

```sh
# Extract from a URL
trafilatura https://example.com/article

# Extract as markdown (with front matter)
trafilatura --format md --links https://example.com/article

# Extract from a file
trafilatura path/to/page.html

# Include links in output
trafilatura --links https://example.com/article
```

## What it extracts

- **Content** — main article body as plain text, cleaned HTML, or Markdown
- **Comments** — user comments, separately from article content
- **Metadata** — title, author, date, description, site name, categories,
  tags, license, language, and image URL (from meta tags, OpenGraph, JSON-LD)

## How it works

1. Parse HTML and extract metadata from `<meta>`, OpenGraph, and JSON-LD
2. Clean the DOM (remove scripts, styles, hidden elements, boilerplate)
3. Select content using Python trafilatura's rules and paragraph heuristics
4. With fallback enabled, compare the result with readability and jusText, and
   use theirs if it is better
5. If there is still too little text, use a simple baseline extraction
6. Filter duplicates and check language constraints

## Language bindings

Native bindings are available via [UniFFI](https://mozilla.github.io/uniffi-rs/) for Swift, Kotlin, Ruby, Dart, C#, and JavaScript/TypeScript.

```sh
make test-bindings   # run all binding test suites
make test-swift      # Swift only (XCTest)
make test-kotlin     # Kotlin only (JUnit 5)
make test-ruby       # Ruby only (Minitest)
make test-dart       # Dart only
make test-cs         # C# only (xUnit)
make test-js         # JS/TS only (Vitest, WASM)
```

### Swift ([full API docs](swift/README.md))

```swift
// Package.swift
.package(url: "https://github.com/nchapman/trafilatura-swift", from: "0.7.0"),
```

```swift
import Trafilatura

let result = try extractSimple(html: html)
print(result.contentText, result.metadata.title)
```

### Kotlin / Android ([full API docs](android/README.md))

```kotlin
// build.gradle.kts
implementation("io.github.nchapman:trafilatura:0.7.0")
```

```kotlin
import trafilatura.*

val result = extractSimple(html)
println("${result.contentText} ${result.metadata.title}")
```

### Ruby ([full API docs](gem/README.md))

```sh
gem install trafilatura
```

```ruby
require "trafilatura"

result = Trafilatura.extract_simple(html)
puts result.content_text, result.metadata.title
```

### Dart

```dart
import 'package:trafilatura/trafilatura.dart';

final result = extractSimple(html: html);
print('${result.contentText} ${result.metadata.title}');
```

### C# (.NET) ([full API docs](nuget/README.md))

```sh
dotnet add package Trafilatura
```

```csharp
using Trafilatura;

var result = Extractor.ExtractSimple(html);
Console.WriteLine($"{result.contentText} {result.metadata.title}");
```

### JavaScript / TypeScript (WASM)

```typescript
import { Trafilatura } from "./trafilatura.js";

const { extractSimple } = Trafilatura;
const result = extractSimple(html);
console.log(result.contentText, result.metadata.title);
```

## Benchmarks

### Speed

**4.4x faster than Go and 7x faster than Python** over the 934 pages of the test corpus.

Extraction time, Rust vs Go ([go-trafilatura](https://github.com/markusmobius/go-trafilatura)) vs Python ([trafilatura](https://github.com/adbar/trafilatura)):

| Document | Rust | Go | Python |
|----------|-----:|---:|-------:|
| small (12 KB) | 0.25 ms | 1.06 ms | 2.24 ms |
| medium (185 KB) | 2.12 ms | 6.13 ms | 7.43 ms |
| large (383 KB) | 1.24 ms | 6.02 ms | 4.98 ms |
| xlarge (906 KB) | 3.84 ms | 16.7 ms | 12.7 ms |
| corpus (934 pages) | 1.86 s | 8.18 s | 12.95 s |

Medians of three simultaneous runs on an otherwise idle AMD Ryzen 9 7950X3D (Linux): this crate built with Rust 1.99, go-trafilatura v2.2.6 with Go 1.27.5, and Python trafilatura 2.4.0 with Python 3.15.3. All three extract text and metadata; Python ran without its optional language detector `py3langid`.

### Extraction quality

Evaluated on a 960-entry dataset (strings expected to be present/absent in extracted text):

| Implementation | Precision | Recall | Accuracy | F-score |
|----------------|----------:|-------:|---------:|--------:|
| **Rust** (balanced + fallback) | 0.921 | 0.924 | 0.923 | 0.923 |
| Python trafilatura 2.4.0 | 0.921 | 0.922 | 0.922 | 0.921 |
| Go go-trafilatura v2.2.6 | 0.916 | 0.917 | 0.916 | 0.916 |

All three implementations produce near-identical quality scores. Minor differences between Rust and Python stem from the HTML parsers.

Reproduce:

```sh
cargo bench --bench extraction -- 'single_document|corpus'  # Rust speed (criterion medians)
cargo test --test comparison_test -- --nocapture     # Rust quality
cd /path/to/go-trafilatura && \
  go run /path/to/trafilatura-rs/scripts/bench_go.go \
    -corpus /path/to/trafilatura-rs/comparison-data/entries.json \
    -testfiles /path/to/trafilatura-rs/test-files     # Go speed
cd /path/to/go-trafilatura && \
  go run /path/to/trafilatura-rs/scripts/compare_go.go \
    -corpus /path/to/trafilatura-rs/comparison-data/entries.json \
    -testfiles /path/to/trafilatura-rs/test-files     # Go quality
python3 scripts/bench_speed.py \
  --corpus comparison-data/entries.json               # Python speed (medians)
python3 scripts/compare_python.py > /dev/null         # Python quality (stderr)
```

## Acknowledgements

- **[Adrien Barbaresi](https://github.com/adbar)** for [trafilatura](https://github.com/adbar/trafilatura) and [htmldate](https://github.com/adbar/htmldate) — the Python libraries this crate is ported from, along with [courlan](https://github.com/adbar/courlan).
- **[Markus Mobius](https://github.com/markusmobius)** for [go-trafilatura](https://github.com/markusmobius/go-trafilatura) (the porting target of earlier versions) and the test corpora: the 960-entry comparison dataset (serialized from go-trafilatura's `comparisonData`, itself derived from trafilatura's evaluation data) and the cached-page fixtures in `test-files/mock` used for metadata and date testing.

## License

Apache-2.0
