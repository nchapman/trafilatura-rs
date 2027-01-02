// Parity with Python trafilatura, the reference implementation.
//
// Compares our output with comparison-data/python_reference.jsonl.gz, recorded
// by scripts/parity/generate_reference.py, and python_snippets.jsonl.gz, recorded
// by generate_snippets.py, and fails if any score drops below
// comparison-data/parity_floor.json. After an improvement, raise the floor:
//
//     PARITY_UPDATE=1 cargo test --test parity_test
//
// PARITY_REPORT=<dir> writes both texts of every mismatching page to <dir>.

use flate2::read::GzDecoder;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use trafilatura::{extract, ExtractResult, ExtractionFocus, Options};

const VARIANTS: [&str; 6] = [
    "default",
    "fast",
    "precision",
    "recall",
    "links",
    "no_tables",
];

#[derive(Deserialize)]
struct Reference {
    page: String,
    text: BTreeMap<String, Option<String>>,
    #[serde(default)]
    meta: BTreeMap<String, serde_json::Value>,
    comments: Option<String>,
}

/// A snippet from the tests of Python trafilatura, with its options.
#[derive(Deserialize)]
struct Snippet {
    html: String,
    options: BTreeMap<String, serde_json::Value>,
    limits: BTreeMap<String, usize>,
    text: Option<String>,
    #[serde(default)]
    comments: String,
    #[serde(default)]
    meta: BTreeMap<String, serde_json::Value>,
}

/// Running score of one output: pages equal up to whitespace, and word overlap.
#[derive(Default, Clone)]
struct Score {
    pages: usize,
    equal: usize,
    overlap: f64,
}

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

/// Keep in sync with `VARIANTS` in scripts/parity/generate_reference.py.
fn variant_options(name: &str) -> Options {
    let opts = Options::default()
        .with_fallback(true)
        .with_exclude_comments(true);
    match name {
        "default" => opts,
        "fast" => opts.with_fallback(false),
        "precision" => opts.with_focus(ExtractionFocus::FavorPrecision),
        "recall" => opts.with_focus(ExtractionFocus::FavorRecall),
        "links" => opts.with_links(true),
        "no_tables" => opts.with_exclude_tables(true),
        other => panic!("unknown variant {other}"),
    }
}

/// Keep in sync with `OPTIONS` and `LIMITS` in
/// scripts/parity/generate_snippets.py.
fn snippet_options(snippet: &Snippet) -> Options {
    let mut opts = Options::default().with_fallback(true);
    for (name, value) in &snippet.options {
        let flag = value.as_bool().unwrap_or_default();
        match name.as_str() {
            "url" => opts.original_url = value.as_str().and_then(|url| url::Url::parse(url).ok()),
            "fast" => opts.enable_fallback = !flag,
            "favor_precision" if flag => opts.focus = ExtractionFocus::FavorPrecision,
            "favor_recall" if flag => opts.focus = ExtractionFocus::FavorRecall,
            "favor_precision" | "favor_recall" => {}
            "include_comments" => opts.exclude_comments = !flag,
            "include_tables" => opts.exclude_tables = !flag,
            "include_images" => opts.include_images = flag,
            "include_links" => opts.include_links = flag,
            other => panic!("unknown option {other}"),
        }
    }
    for (name, &value) in &snippet.limits {
        match name.as_str() {
            "MIN_EXTRACTED_SIZE" => opts.config.min_extracted_size = value,
            "MIN_OUTPUT_SIZE" => opts.config.min_output_size = value,
            "MIN_OUTPUT_COMM_SIZE" => opts.config.min_output_comment_size = value,
            other => panic!("unknown limit {other}"),
        }
    }
    opts
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// F1 of the word multisets.
fn word_overlap(ours: &str, theirs: &str) -> f64 {
    let mut counts: HashMap<&str, isize> = HashMap::new();
    let (mut total, mut common) = (0usize, 0usize);
    for word in theirs.split_whitespace() {
        *counts.entry(word).or_default() += 1;
        total += 1;
    }
    for word in ours.split_whitespace() {
        total += 1;
        if let Some(left) = counts.get_mut(word).filter(|left| **left > 0) {
            *left -= 1;
            common += 1;
        }
    }
    if total == 0 {
        1.0
    } else {
        2.0 * common as f64 / total as f64
    }
}

/// Our metadata in the reference's shape; empty values are dropped.
fn metadata(result: &ExtractResult) -> BTreeMap<&'static str, String> {
    let m = &result.metadata;
    BTreeMap::from([
        ("title", m.title.clone()),
        ("author", m.author.clone()),
        ("url", m.url.clone()),
        ("hostname", m.hostname.clone()),
        ("description", m.description.clone()),
        ("sitename", m.sitename.clone()),
        ("date", m.date.map(|d| d.to_string()).unwrap_or_default()),
        ("categories", m.categories.join("; ")),
        ("tags", m.tags.join("; ")),
        ("license", m.license.clone()),
        ("image", m.image.clone()),
        ("pagetype", m.page_type.clone()),
    ])
}

fn reference_value(value: Option<&serde_json::Value>) -> String {
    match value {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join("; "),
        _ => String::new(),
    }
}

type Scores = BTreeMap<String, Score>;

fn compare(scores: &mut Scores, page: &str, key: &str, ours: &str, theirs: &str) {
    let (ours_norm, theirs_norm) = (normalize(ours), normalize(theirs));
    let equal = ours_norm == theirs_norm;
    let score = scores.entry(key.to_string()).or_default();
    score.pages += 1;
    score.equal += equal as usize;
    score.overlap += word_overlap(&ours_norm, &theirs_norm);
    if let (false, Ok(dir)) = (equal, std::env::var("PARITY_REPORT")) {
        let dir = Path::new(&dir).join(key.replace(':', "_"));
        std::fs::create_dir_all(&dir).unwrap();
        let name = page.replace('/', "_");
        std::fs::write(dir.join(format!("{name}.rust.txt")), ours).unwrap();
        std::fs::write(dir.join(format!("{name}.python.txt")), theirs).unwrap();
    }
}

fn score_page(scores: &mut Scores, reference: &Reference) {
    let html = std::fs::read_to_string(repo("test-files").join(&reference.page)).unwrap();
    for name in VARIANTS {
        let result = extract(&html, &variant_options(name)).ok();
        let ours = result.as_ref().map_or("", |r| r.content_text.as_str());
        let theirs = reference.text[name].as_deref().unwrap_or("");
        compare(
            scores,
            &reference.page,
            &format!("text:{name}"),
            ours,
            theirs,
        );
        if let (Some(result), "default", false) = (&result, name, reference.meta.is_empty()) {
            for (field, ours) in metadata(result) {
                let theirs = reference_value(reference.meta.get(field));
                compare(
                    scores,
                    &reference.page,
                    &format!("meta:{field}"),
                    &ours,
                    &theirs,
                );
            }
        }
    }
    let result = extract(&html, &Options::default().with_fallback(true)).ok();
    let ours = result.as_ref().map_or("", |r| r.comments_text.as_str());
    let theirs = reference.comments.as_deref().unwrap_or("");
    compare(scores, &reference.page, "comments", ours, theirs);
}

fn score_snippet(scores: &mut Scores, index: usize, snippet: &Snippet) {
    let page = format!("{index:04}");
    let result = extract(&snippet.html, &snippet_options(snippet)).ok();
    let ours = result.as_ref().map_or("", |r| r.content_text.as_str());
    let theirs = snippet.text.as_deref().unwrap_or("");
    compare(scores, &page, "snippet:text", ours, theirs);
    let ours = result.as_ref().map_or("", |r| r.comments_text.as_str());
    compare(scores, &page, "snippet:comments", ours, &snippet.comments);
    if let (Some(result), false) = (&result, snippet.meta.is_empty()) {
        for (field, ours) in metadata(result) {
            let theirs = reference_value(snippet.meta.get(field));
            let key = format!("snippet:{field}");
            compare(scores, &page, &key, &ours, &theirs);
        }
    }
}

fn read_lines<T: serde::de::DeserializeOwned>(path: &str) -> Vec<T> {
    let file = std::fs::File::open(repo(path)).unwrap();
    BufReader::new(GzDecoder::new(file))
        .lines()
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}

fn score_corpus(references: &[Reference]) -> Scores {
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let partials: Vec<Scores> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut scores = Scores::new();
                    while let Some(r) = references.get(next.fetch_add(1, Ordering::Relaxed)) {
                        score_page(&mut scores, r);
                    }
                    scores
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let mut total = Scores::new();
    for (key, part) in partials.into_iter().flatten() {
        let score = total.entry(key).or_default();
        score.pages += part.pages;
        score.equal += part.equal;
        score.overlap += part.overlap;
    }
    total
}

#[test]
fn parity_with_python_does_not_regress() {
    let references: Vec<Reference> = read_lines("comparison-data/python_reference.jsonl.gz");
    let mut scores = score_corpus(&references);
    let snippets: Vec<Snippet> = read_lines("comparison-data/python_snippets.jsonl.gz");
    for (index, snippet) in snippets.iter().enumerate() {
        score_snippet(&mut scores, index, snippet);
    }

    // [pages equal, mean word overlap in basis points, rounded down]
    let actual: BTreeMap<String, [usize; 2]> = scores
        .iter()
        .map(|(key, s)| {
            let overlap = (s.overlap / s.pages as f64 * 1e4 + 1e-6).floor() as usize;
            println!(
                "{key:<18} equal {:>4}/{}  overlap {overlap}",
                s.equal, s.pages
            );
            (key.clone(), [s.equal, overlap])
        })
        .collect();

    let floor_path = repo("comparison-data/parity_floor.json");
    if std::env::var_os("PARITY_UPDATE").is_some() {
        let json = serde_json::to_string_pretty(&actual).unwrap();
        std::fs::write(&floor_path, json + "\n").unwrap();
        return;
    }
    let floor: BTreeMap<String, [usize; 2]> =
        serde_json::from_str(&std::fs::read_to_string(&floor_path).unwrap()).unwrap();
    let regressions: Vec<String> = floor
        .iter()
        .filter(|(key, min)| {
            actual
                .get(*key)
                .is_none_or(|got| got[0] < min[0] || got[1] < min[1])
        })
        .map(|(key, min)| format!("{key}: floor {min:?}, got {:?}", actual.get(key)))
        .collect();
    assert!(
        regressions.is_empty(),
        "parity with Python regressed [pages equal, overlap]:\n{}",
        regressions.join("\n")
    );
}
