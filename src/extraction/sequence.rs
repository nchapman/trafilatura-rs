//! The cascade of extractors, ported from `trafilatura_sequence` in
//! `core.py` of Python trafilatura 2.4.0.

use std::sync::LazyLock;

use regex::Regex;

use super::baseline::{baseline, json_ld_scripts, page_text};
use super::external::{compare, justext_rescue};
use super::main_content::{deferred_lists, extract_comments, extract_content, DEFERRED};
use super::processing::{clean, convert_tags, prune, Context};
use super::text::{element_text, joined_text, length};
use super::Extracted;
use crate::etree::{Id, Tree};
use crate::options::ExtractionFocus;
use crate::xpaths::{self, Rule};

/// Shorter extractions are tried again if they cover little of the page.
const ESCALATION_MAX_LENGTH: usize = 3000;
const ESCALATION_PAGE_SHARE: f64 = 0.2;
/// How much longer the other attempts have to be.
const ESCALATION_ACCEPT_RATIO: f64 = 1.5;
const ESCALATION_JUSTEXT_RATIO: usize = 2;

static FORUM_POSTING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#""@type"\s*:\s*"DiscussionForumPosting"|"@type"\s*:\s*\[[^\]]*"DiscussionForumPosting""#,
    )
    .expect("valid regex")
});

/// Whether the page is a forum thread, whose posts are in the containers that
/// hold comments elsewhere.
fn is_forum_thread(tree: &Tree) -> bool {
    json_ld_scripts(tree).any(|script| FORUM_POSTING.is_match(script))
}

fn pruned(tree: &Tree, rule: Rule) -> Tree {
    let mut copy = tree.clone();
    let root = copy.root();
    prune(&mut copy, root, &[rule]);
    copy
}

fn prepare(tree: &Tree, ctx: &Context) -> Tree {
    let mut prepared = tree.clone();
    clean(&mut prepared, ctx);
    convert_tags(&mut prepared, ctx);
    prepared
}

fn extract_and_compare(prepared: Tree, tree: &Tree, ctx: &Context) -> Extracted {
    let own = extract_content(prepared, ctx);
    if ctx.opts.enable_fallback {
        compare(tree, own, ctx)
    } else {
        own
    }
}

/// Looks for a better result if little of the page was extracted.
fn escalate(tree: &Tree, current: &Extracted, ctx: &Context) -> Option<Extracted> {
    let current_length = length(&current.text);
    if let Some(candidate) = ctx
        .opts
        .enable_fallback
        .then(|| justext_rescue(tree, ctx))
        .filter(|found| length(&found.text) > ESCALATION_JUSTEXT_RATIO * current_length)
    {
        return Some(candidate);
    }
    if ctx.recall() {
        return None;
    }
    let ctx = ctx.with_focus(ExtractionFocus::FavorRecall);
    let retry = extract_and_compare(prepare(tree, &ctx), tree, &ctx);
    let retry_length = length(&retry.text);
    let is_better = retry_length >= ctx.min_extracted_size()
        && retry_length as f64 > ESCALATION_ACCEPT_RATIO * current_length as f64;
    is_better.then_some(retry)
}

/// Adds the posts of a forum thread that the extraction missed.
fn add_missing_posts(result: &mut Extracted, posts: &Extracted) {
    let (tree, body) = (&mut result.tree, result.body);
    let existing: Vec<String> = tree
        .children(body)
        .map(|id| element_text(tree, id))
        .filter(|text| !text.is_empty())
        .collect();
    let existing = existing.join("\n");
    let missing: Vec<Id> = posts
        .tree
        .children(posts.body)
        .filter(|&post| {
            let text = element_text(&posts.tree, post);
            !text.is_empty() && !existing.contains(&text)
        })
        .collect();
    if missing.is_empty() {
        return;
    }
    for post in missing {
        let copy = tree.import(&posts.tree, post);
        tree.append(body, copy);
    }
    result.text = joined_text(tree, body);
}

/// Extracts the main content and the comments of a page.
pub(crate) fn run(mut tree: Tree, ctx: &Context) -> (Extracted, Option<Extracted>) {
    let root = tree.root();
    let with_comments = !ctx.opts.exclude_comments;
    let is_forum = is_forum_thread(&tree);
    prune(&mut tree, root, &xpaths::RAW_TREE_PRUNE);
    if !with_comments && (ctx.precision() || !is_forum) {
        prune(&mut tree, root, &[xpaths::remove_comments_and_lists]);
    }

    let mut prepared = prepare(&tree, ctx);
    let mut comments = None;
    let mut posts = None;
    if with_comments {
        comments = extract_comments(&mut prepared, ctx).filter(|found| !found.text.is_empty());
        if is_forum && comments.is_some() {
            posts = comments.take();
            prepared = prepare(&tree, ctx);
        }
    }
    if ctx.precision() && !is_forum {
        let root = prepared.root();
        prune(&mut prepared, root, &[xpaths::remove_comments]);
    }
    let mut result = extract_and_compare(prepared, &tree, ctx);

    // rescue, only if it adds text
    if length(&result.text) < ctx.min_extracted_size() && !ctx.precision() {
        let found = if comments.is_some() {
            baseline(&pruned(&tree, xpaths::remove_comments_and_lists))
        } else {
            baseline(&tree)
        };
        if length(&found.text) > length(&result.text) {
            result = found;
            // the whole page was considered, so nothing was missed
            posts = None;
        }
    }

    let result_length = length(&result.text);
    if (ctx.balanced() || (ctx.recall() && ctx.opts.enable_fallback))
        && (1..ESCALATION_MAX_LENGTH).contains(&result_length)
        && (result_length as f64) < ESCALATION_PAGE_SHARE * length(&page_text(&tree)) as f64
    {
        let found = if is_forum || !with_comments {
            escalate(&tree, &result, ctx)
        } else if comments.is_some() {
            let tree = pruned(&tree, xpaths::remove_comments_and_lists);
            escalate(&tree, &result, ctx)
        } else {
            escalate(&pruned(&tree, xpaths::remove_comments), &result, ctx)
        };
        if let Some(found) = found {
            result = found;
            posts = None;
        }
    }

    let deferred = deferred_lists(&result.tree, result.body);
    if !deferred.is_empty() {
        for list in deferred {
            result.tree.remove_attr(list, DEFERRED);
        }
        result.text = joined_text(&result.tree, result.body);
    }
    if let Some(posts) = posts {
        add_missing_posts(&mut result, &posts);
    }
    (result, comments)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The detection regex deliberately matches raw script text rather than parsed
    // JSON: real-world payloads can be invalid JSON yet still carry the marker,
    // and conversely a padded or URL-prefixed type must not match.
    const FORUM_SAMPLES: &[(&str, bool)] = &[
    // (html, is_forum)
    (r#"<script type="application/ld+json">null</script>"#, false),
    (r#"<script type="application/json">null</script>"#, false),
    (r#"<script type="APPLICATION/LD+JSON">null</script>"#, false),
    (
        r#"<script type="application/ld+json">{"@type":"DiscussionForumPosting"}</script>"#,
        true,
    ),
    (
        r#"<script type="application/json">{"@type":"DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@type":"DiscussionForumPosting"}</script>"#,
        false,
    ),
    // padded type inside array: not the exact quoted string
    (
        r#"<script type="application/ld+json">{"@type":["Article"," DiscussionForumPosting "]}</script>"#,
        false,
    ),
    (
        r#"<script type="application/json">{"@type":["Article"," DiscussionForumPosting "]}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@type":["Article"," DiscussionForumPosting "]}</script>"#,
        false,
    ),
    // case-sensitive type name
    (
        r#"<script type="application/ld+json">{"@graph":{"mainEntity":[{"child":{"@type":"DISCUSSIONFORUMPOSTING"}}]}}</script>"#,
        false,
    ),
    (
        r#"<script type="application/json">{"@graph":{"mainEntity":[{"child":{"@type":"DISCUSSIONFORUMPOSTING"}}]}}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@graph":{"mainEntity":[{"child":{"@type":"DISCUSSIONFORUMPOSTING"}}]}}</script>"#,
        false,
    ),
    // nested arrays
    (
        r#"<script type="application/ld+json">[{"@type":"Article"},[{"@type":"DiscussionForumPosting"}]]</script>"#,
        true,
    ),
    (
        r#"<script type="application/json">[{"@type":"Article"},[{"@type":"DiscussionForumPosting"}]]</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">[{"@type":"Article"},[{"@type":"DiscussionForumPosting"}]]</script>"#,
        false,
    ),
    // URL-prefixed type: not an exact match
    (
        r#"<script type="application/ld+json">{"@type":"https://schema.org/DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="application/json">{"@type":"https://schema.org/DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@type":"https://schema.org/DiscussionForumPosting"}</script>"#,
        false,
    ),
    // marker on an unrelated key
    (
        r#"<script type="application/ld+json">{"unrelated":"DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="application/json">{"unrelated":"DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"unrelated":"DiscussionForumPosting"}</script>"#,
        false,
    ),
    (
        r#"<script type="application/ld+json">{"@type":5}</script>"#,
        false,
    ),
    (
        r#"<script type="application/json">{"@type":5}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@type":5}</script>"#,
        false,
    ),
    // invalid JSON (trailing comma) still carries the marker
    (
        r#"<script type="application/ld+json">{"@type":"DiscussionForumPosting",}</script>"#,
        true,
    ),
    (
        r#"<script type="application/json">{"@type":"DiscussionForumPosting",}</script>"#,
        false,
    ),
    (
        r#"<script type="APPLICATION/LD+JSON">{"@type":"DiscussionForumPosting",}</script>"#,
        false,
    ),
    // raw newline inside the JSON string
    (
        "<script type=\"application/ld+json\">{\"@type\":\"DiscussionForumPosting\",\"text\":\"raw\nnewline\"}</script>",
        true,
    ),
    (
        "<script type=\"application/json\">{\"@type\":\"DiscussionForumPosting\",\"text\":\"raw\nnewline\"}</script>",
        false,
    ),
    (
        "<script type=\"APPLICATION/LD+JSON\">{\"@type\":\"DiscussionForumPosting\",\"text\":\"raw\nnewline\"}</script>",
        false,
    ),
];

    #[test]
    fn forum_threads_are_detected_like_in_python() {
        for (html, expected) in FORUM_SAMPLES {
            assert_eq!(is_forum_thread(&Tree::parse(html)), *expected, "{html}");
        }
    }
}
