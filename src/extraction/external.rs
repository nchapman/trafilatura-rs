//! Comparison with generic extractors, ported from `external.py` in Python
//! trafilatura 2.4.0.

use std::collections::HashSet;

use super::processing::{
    clean, convert_tags, image_attributes, prune, replace_attributes, Context,
};
use super::text::{length, trim_plain, trimmed_length, without_marks};
use super::{justext, readability, Extracted};
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::xpaths;

/// Tags that show that an extraction was not cleaned.
const UNCLEAN: TagSet = TagSet::of(&[
    Tag::Aside,
    Tag::Audio,
    Tag::Button,
    Tag::Fencedframe,
    Tag::Fieldset,
    Tag::Figure,
    Tag::Footer,
    Tag::Iframe,
    Tag::Input,
    Tag::Label,
    Tag::Link,
    Tag::Nav,
    Tag::Noindex,
    Tag::Noscript,
    Tag::Object,
    Tag::Option,
    Tag::Select,
    Tag::Source,
    Tag::Svg,
    Tag::Time,
]);

/// Tags of the output.
const VALID: TagSet = TagSet::of(&[
    Tag::Body,
    Tag::Cell,
    Tag::Code,
    Tag::Del,
    Tag::Div,
    Tag::Graphic,
    Tag::Head,
    Tag::Item,
    Tag::Lb,
    Tag::List,
    Tag::P,
    Tag::Quote,
    Tag::Ref,
    Tag::Row,
    Tag::Table,
]);

/// The paragraph classifier only replaces text up to this much longer.
const JUSTEXT_OVERRIDE_RATIO: usize = 3;

/// Converts HTML to the tags of the output.
fn convert_markup(tree: &mut Tree, ctx: &Context) {
    let root = tree.root();
    let mut stripped = TagSet::of(&[Tag::Span]);
    if !ctx.opts.include_links {
        stripped = stripped.union(TagSet::of(&[Tag::A]));
    }
    tree.strip_tags(root, stripped);
    convert_tags(tree, ctx);
    let images: Vec<Id> = tree.iter(root, TagSet::of(&[Tag::Graphic])).collect();
    for image in images {
        match image_attributes(tree, image, ctx) {
            Some(attributes) => replace_attributes(tree, image, &attributes),
            None => tree.delete(image, true),
        }
    }
    // the first row of a table with header cells is its head
    let mut seen = HashSet::new();
    let rows: Vec<Id> = tree.iter(root, TagSet::of(&[Tag::Tr])).collect();
    for row in rows {
        let headers: Vec<Id> = tree
            .children(row)
            .filter(|&cell| tree.tag(cell) == Tag::Th)
            .collect();
        if !headers.is_empty() && seen.insert(tree.parent(row)) {
            for cell in headers {
                tree.set_attr(cell, "role", "head");
            }
        }
    }
    let table_parts: Vec<Id> = tree
        .iter(root, TagSet::of(&[Tag::Td, Tag::Th, Tag::Tr]))
        .collect();
    for id in table_parts {
        let is_row = tree.tag(id) == Tag::Tr;
        tree.set_tag(id, if is_row { Tag::Row } else { Tag::Cell });
    }
    tree.strip_tags(root, TagSet::ALL.without(VALID));
}

/// Extraction with the paragraph classifier.
pub(crate) fn justext_rescue(tree: &Tree, ctx: &Context) -> Extracted {
    let mut result = justext::extract(tree);
    convert_markup(&mut result, ctx);
    let body = result.root();
    let blocks: Vec<Id> = result
        .children(body)
        .flat_map(|id| match result.tag(id) {
            Tag::List => result.children(id).collect(),
            _ => vec![id],
        })
        .collect();
    let mut text = String::new();
    for block in blocks {
        if result.tag(block) != Tag::Code {
            justext::tidy_spacing(&mut result, block);
        }
        text.push_str(&result.text_content(block));
        text.push(' ');
    }
    Extracted {
        text: trim_plain(&text),
        tree: result,
        body,
    }
}

/// Whether the generic extraction should replace our own.
fn prefer_generic(own: &Extracted, own_length: usize, generic: &Tree, ctx: &Context) -> bool {
    let root = generic.root();
    let generic_length = trimmed_length(generic, root);
    if generic_length == 0 || generic_length == own_length || own_length > 2 * generic_length {
        return false;
    }
    if own_length == 0 {
        return true;
    }
    let is_json = || {
        let mut texts = generic.texts(root).filter(|text| !text.trim().is_empty());
        texts
            .next()
            .is_some_and(|text| text.trim_start().starts_with('{'))
    };
    let is_longer = generic_length > 2 * own_length
        || (ctx.recall() && generic_length as f64 > 1.5 * own_length as f64);
    if is_longer && !is_json() {
        return true;
    }
    let (tree, body) = (&own.tree, own.body);
    let count = |tag| tree.descendants(body, TagSet::of(&[tag])).count();
    if generic_length > 2 * ctx.min_extracted_size() {
        let has_paragraph_text = tree
            .descendants(body, TagSet::of(&[Tag::P]))
            .any(|p| tree.texts(p).any(|text| !without_marks(text).is_empty()));
        if !has_paragraph_text || count(Tag::Table) > count(Tag::P) {
            return true;
        }
    }
    ctx.recall()
        && count(Tag::Head) == 0
        && [Tag::H2, Tag::H3, Tag::H4]
            .iter()
            .any(|&tag| generic.find(root, tag).is_some())
        && generic_length > own_length
}

/// Chooses between our own extraction and those of generic algorithms.
pub(crate) fn compare(tree: &Tree, own: Extracted, ctx: &Context) -> Extracted {
    let mut best = own;
    let mut best_length = length(&best.text);
    if ctx.recall() && best_length > ctx.min_extracted_size() * 10 {
        return best;
    }

    let run_readability = || {
        let mut page = tree.clone();
        if ctx.precision() {
            let root = page.root();
            prune(&mut page, root, &xpaths::OVERALL_DISCARD);
        }
        readability::extract(page)
    };
    // a candidate given by the user goes first
    let given = ctx
        .opts
        .fallback_candidates
        .as_ref()
        .and_then(|candidates| candidates.readability_html.as_deref());
    let mut generic = given
        .map(Tree::parse)
        .filter(|candidate| prefer_generic(&best, best_length, candidate, ctx));
    if generic.is_none() {
        generic = run_readability()
            .filter(|candidate| prefer_generic(&best, best_length, candidate, ctx));
    }

    let (is_unclean, has_images) = {
        let (tree, body) = match &generic {
            Some(generic) => (generic, generic.root()),
            None => (&best.tree, best.body),
        };
        best_length = match &generic {
            Some(_) => trimmed_length(tree, body),
            None => best_length,
        };
        (
            tree.descendants(body, UNCLEAN).next().is_some(),
            tree.find(body, Tag::Graphic).is_some(),
        )
    };
    if is_unclean || best_length < ctx.min_extracted_size() {
        let mut page = tree.clone();
        clean(&mut page, ctx);
        let candidate = justext_rescue(&page, ctx);
        let candidate_length = length(&candidate.text);
        let is_cleaner = is_unclean
            && best_length <= JUSTEXT_OVERRIDE_RATIO * candidate_length
            && !(ctx.opts.include_images && has_images);
        if candidate_length > 0 && (candidate_length > best_length || is_cleaner) {
            return candidate;
        }
    }
    if let Some(mut generic) = generic {
        clean(&mut generic, ctx);
        convert_markup(&mut generic, ctx);
        let body = generic.root();
        best = Extracted {
            text: trim_plain(&super::text::joined_text(&generic, body)),
            tree: generic,
            body,
        };
    }
    best
}
