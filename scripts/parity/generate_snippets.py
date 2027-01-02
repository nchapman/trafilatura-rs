"""Record Python trafilatura's output for the snippets in its own test suite.

Runs the tests with the public functions wrapped, collects the HTML and the
options they are called with, and then extracts every distinct case again in
a clean state. Writes comparison-data/python_snippets.jsonl.gz, which
tests/parity_test.rs compares against. See scripts/README.md for usage.
"""

import gzip
import inspect
import json
import logging
import sys
from functools import wraps
from pathlib import Path

import pytest
import trafilatura
from generate_reference import META_FIELDS, PINNED, ROOT
from lxml import etree
from trafilatura import core, metadata
from trafilatura.settings import DEFAULT_CONFIG, use_config
from trafilatura.utils import normalize_unicode
from trafilatura.xml import xmltotxt

OUT = ROOT / "comparison-data" / "python_snippets.jsonl.gz"
MODULES = ("unit_tests", "metadata_tests", "json_metadata_tests", "baseline_tests", "filters_tests")
MAX_LENGTH = 50_000
# Keep in sync with `snippet_options` in tests/parity_test.rs.
OPTIONS = (
    "url fast favor_precision favor_recall include_comments include_tables include_images include_links"
).split()
LIMITS = "MIN_EXTRACTED_SIZE MIN_OUTPUT_SIZE MIN_OUTPUT_COMM_SIZE".split()

cases: dict[str, dict] = {}


def collect(html, options: dict, config) -> None:
    if isinstance(html, etree._Element):
        html = etree.tostring(html, encoding="unicode", method="html")
    if isinstance(html, bytes):
        try:
            html = html.decode("utf-8")
        except UnicodeDecodeError:
            return
    if not isinstance(html, str) or not 0 < len(html) <= MAX_LENGTH or "<" not in html:
        return
    try:
        html.encode("utf-8")
    except UnicodeEncodeError:
        return
    changed = {}
    for name in LIMITS:
        value = config.getint("DEFAULT", name)
        if value != DEFAULT_CONFIG.getint("DEFAULT", name):
            changed[name] = value
    case = {"html": html, "options": options, "limits": changed}
    cases.setdefault(json.dumps(case, sort_keys=True), case)


def wrap(function):
    signature = inspect.signature(function)
    defaults = {name: p.default for name, p in signature.parameters.items()}

    @wraps(function)
    def recorder(*args, **kwargs):
        try:
            given = signature.bind(*args, **kwargs).arguments
        except TypeError:
            return function(*args, **kwargs)
        # options given as an object would need translation
        if given.get("options") is None:
            options = {
                name: value
                for name, value in given.items()
                if name in OPTIONS and value != defaults[name] and isinstance(value, (bool, str))
            }
            if "default_url" in given and isinstance(given["default_url"], str):
                options["url"] = given["default_url"]
            html = given.get("filecontent")
            collect(html, options, given.get("config") or DEFAULT_CONFIG)
        return function(*args, **kwargs)

    return recorder


def install() -> None:
    "Replaces the functions before the tests import them."
    for module, name in (
        (core, "extract"),
        (core, "bare_extraction"),
        (core, "extract_with_metadata"),
        (metadata, "extract_metadata"),
    ):
        recorder = wrap(getattr(module, name))
        setattr(module, name, recorder)
        if hasattr(trafilatura, name):
            setattr(trafilatura, name, recorder)


def record(case: dict, extract) -> dict:
    config = use_config()
    for name, value in case["limits"].items():
        config.set("DEFAULT", name, str(value))
    doc = extract(case["html"], with_metadata=True, config=config, **case["options"])
    if doc is None:
        return {**case, "text": None}
    return {
        **case,
        "text": normalize_unicode(xmltotxt(doc.body, False)),
        "comments": normalize_unicode(xmltotxt(doc.commentsbody, False)),
        "meta": {field: getattr(doc, field) or None for field in META_FIELDS},
    }


def main() -> None:
    if trafilatura.__version__ != PINNED or len(sys.argv) != 2:
        raise SystemExit(f"usage: generate_snippets.py <trafilatura {PINNED} checkout>")
    tests = Path(sys.argv[1]) / "tests"
    clean = core.bare_extraction
    install()
    pytest.main(["-q", "-p", "no:cacheprovider", *(str(tests / f"{m}.py") for m in MODULES)])
    logging.disable(logging.CRITICAL)
    with open(OUT, "wb") as raw, gzip.GzipFile("", "wb", 9, raw, mtime=0) as out:
        for case in cases.values():
            out.write((json.dumps(record(case, clean), ensure_ascii=False) + "\n").encode())
    print(f"wrote {len(cases)} snippets to {OUT.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
