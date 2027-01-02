# Deviations from Python trafilatura

[Python trafilatura](https://github.com/adbar/trafilatura) 2.4.0, with
htmldate 1.11 and courlan 1.5, is the reference for what this crate extracts.
This document lists the known differences. `tests/parity_test.rs` measures
them: see [scripts/README.md](scripts/README.md#parity-with-python-trafilatura).

Crawling, downloads, feeds, TEI/XML output and Python's command line are not
part of this crate.

## HTML parser

Python parses with lxml (libxml2), this crate with html5ever, which follows the
HTML standard like browsers do. Broken pages can give different trees, and so
different output. Nearly all remaining text differences have this cause: given
html5ever's tree, Python returns the same text as we do on all but three
fixtures. Examples:

- Content after `</html>` is kept; libxml2 can drop it. On `simple_scam.html`
  we find a date there that Python does not see.
- Block elements in a link in a paragraph, unclosed headings and misnested
  tables are repaired differently.

Two adjustments bring the parser closer to lxml (`src/etree/parse.rs`):

- A `<noscript>` in the head does not end the head, whatever it contains.
- Characters that are invalid in XML are removed.

Elements nested deeper than 500 levels are moved up to that depth, which makes
recursion over the tree safe. Text at the bottom of such pages may be treated
differently.

## Extraction

- **`<hi>` in the source.** `hi` is Python's internal name for formatting, so
  it treats a literal `<hi>` element in a page as such. It is not an HTML
  element, and we treat it as any other unknown one.
- **Deduplication.** Python counts a text once per page in a cache shared by
  the whole process, and drops it after it was seen on several pages. Our
  cache belongs to one `extract` call, so we count every occurrence, and drop
  texts repeated within a page.
- **Options without a counterpart.** `fallback_candidates` are tried before
  the built-in readability. `prune_selector` takes a CSS selector where Python
  takes XPath.
- **Errors.** Where Python returns `None`, `extract` returns an error that
  tells the reason.

## Output

- **`content_html` keeps inline formatting** such as `<b>`, `<em>` or `<sub>`
  with its original tags. Python drops it by default, and maps it to a few tags
  with `include_formatting`. The text and the block structure are Python's.
- **Inline code is `<code>`**, where Python writes `<pre>`.
- **`content_text` has no Markdown for formatting**, like Python's default.
  Use the `markdown` feature for Markdown made from `content_html`.

## Metadata

- **Page URL.** `original_url` is a `url::Url`, which is normalized
  (`http://example.org` becomes `http://example.org/`) and cannot hold an
  invalid URL. Python passes on any string.
- **Date words.** Python hands dates it cannot parse to dateparser. We only
  parse complete dates, with a day, a month and a year, using month names
  generated from dateparser's locales (`src/metadata/dates/words.rs`).
- **Today.** Dates in the future are rejected. `wasm32-unknown-unknown` has no
  clock, so dates up to the end of 2035 are accepted there.
- **`HtmlDateMode`.** `Default` and `Extensive` are what trafilatura does,
  `Fast` is its fast mode.

## Language detection

Python uses py3langid, this crate `whatlang`, which knows 69 languages. Results
can differ, mostly for short texts.
