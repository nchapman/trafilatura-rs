"""Record Python trafilatura's output for every HTML fixture.

Writes comparison-data/python_reference.jsonl.gz, which tests/parity_test.rs
compares against. One JSON object per page; variants of a page sit next to
each other so they compress well. See scripts/README.md for usage.
"""

import gzip
import json
import logging
from pathlib import Path

from trafilatura import bare_extraction
from trafilatura import __version__ as VERSION
from trafilatura.utils import normalize_unicode
from trafilatura.xml import xmltotxt

PINNED = "2.4.0"
ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "comparison-data" / "python_reference.jsonl.gz"

# Keep in sync with `variant_options` in tests/parity_test.rs.
VARIANTS = {
    "default": {},
    "fast": {"fast": True},
    "precision": {"favor_precision": True},
    "recall": {"favor_recall": True},
    "links": {"include_links": True},
    "no_tables": {"include_tables": False},
}
META_FIELDS = (
    "title author url hostname description sitename date categories tags license image pagetype"
).split()


def record(page: str, html: str) -> dict:
    entry: dict = {"page": page, "text": {}}
    for name, kwargs in VARIANTS.items():
        # Metadata is always on in Rust, and its URL is what relative links resolve against.
        doc = bare_extraction(html, include_comments=False, with_metadata=True, **kwargs)
        # Plain text in every variant: markup is compared by unit tests, not here.
        entry["text"][name] = None if doc is None else normalize_unicode(xmltotxt(doc.body, False))
        if name == "default" and doc is not None:
            entry["meta"] = {field: getattr(doc, field) or None for field in META_FIELDS}
    with_comments = bare_extraction(html, include_comments=True)
    entry["comments"] = None if with_comments is None else normalize_unicode(xmltotxt(with_comments.commentsbody, False))
    return entry


def main() -> None:
    if VERSION != PINNED:
        raise SystemExit(f"need trafilatura {PINNED}, found {VERSION}")
    logging.disable(logging.CRITICAL)
    skipped = written = 0
    # mtime=0 and no name keep the archive byte-identical between runs
    with open(OUT, "wb") as raw, gzip.GzipFile("", "wb", 9, raw, mtime=0) as out:
        for path in sorted((ROOT / "test-files").rglob("*.htm*")):
            try:
                html = path.read_bytes().decode("utf-8")
            except UnicodeDecodeError:
                skipped += 1  # the Rust API takes &str: charset detection is out of scope
                continue
            page = path.relative_to(ROOT / "test-files").as_posix()
            out.write((json.dumps(record(page, html), ensure_ascii=False) + "\n").encode())
            written += 1
    print(f"wrote {written} pages to {OUT.relative_to(ROOT)}, skipped {skipped} non-UTF-8")


if __name__ == "__main__":
    main()
