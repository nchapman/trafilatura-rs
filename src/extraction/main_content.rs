//! The main extractor, ported from `main_extractor.py` in Python trafilatura
//! 2.4.0.
//!
//! Handlers return the processed element, which is either a new one or the
//! source element itself. Consumed elements are renamed to `done`.

use std::collections::{HashMap, HashSet};

use tendril::StrTendril;

use super::processing::{
    concat, delete_by_link_density, handle_textnode, image_attributes, is_link_table, process_node,
    prune, prune_guarded, replace_attributes, separates_inline, Context, INLINE_CARRIED,
    INLINE_CONSUMING, INLINE_FORMATTABLE, ORIGIN,
};
use super::text::{
    element_text, ends_with_space, filled, has_visible, is_visible, joined_text, length,
    starts_with_space, strip_end, strip_start, trim, trim_plain, without_marks,
};
use super::Extracted;
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::settings::{DEDUPE_SCAN_CAP, MIN_DUPLICATE_LENGTH};
use crate::xpaths;

const CATALOG: TagSet = TagSet::of(&[
    Tag::Code,
    Tag::Del,
    Tag::Head,
    Tag::Lb,
    Tag::List,
    Tag::P,
    Tag::Quote,
]);
/// Tags allowed inside a blockquote paragraph.
const QUOTE_TAGS: TagSet = CATALOG.union(TagSet::of(&[Tag::Ref, Tag::Graphic]));
const CELLS: TagSet = TagSet::of(&[Tag::Td, Tag::Th]);
/// Blocks rebuilt as new elements, which leaves the source's tail behind.
const REBUILT: TagSet = TagSet::of(&[Tag::Code, Tag::Quote, Tag::List, Tag::Table]);
/// Attributes carried over to rebuilt elements.
const KEPT_ATTRIBUTES: [&str; 7] = ["rend", "role", "target", "src", "alt", "title", ORIGIN];
/// Marks a list recovered after a colon: its text only counts once the
/// fallbacks have been decided.
pub(crate) const DEFERRED: &str = "deferred";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Whether the element or a descendant has visible text.
fn has_text(tree: &Tree, id: Id) -> bool {
    tree.texts(id).any(|chunk| is_visible(chunk))
}

fn join_filled(first: Option<&StrTendril>, second: Option<&StrTendril>) -> Option<StrTendril> {
    match (
        first.filter(|t| filled(Some(t))),
        second.filter(|t| filled(Some(t))),
    ) {
        (Some(first), Some(second)) => Some(concat(&[first, " ", second])),
        (first, second) => first.or(second).cloned(),
    }
}

fn copy_rend(tree: &mut Tree, from: Id, to: Id) {
    let rend = tree.attr(from, "rend").filter(|rend| !rend.is_empty());
    if let Some(rend) = rend.map(str::to_string) {
        tree.set_attr(to, "rend", &rend);
    }
}

fn copy_attributes(tree: &mut Tree, from: Id, to: Id) {
    for name in KEPT_ATTRIBUTES {
        if let Some(value) = tree.attr(from, name).map(str::to_string) {
            tree.set_attr(to, name, &value);
        }
    }
}

fn mark_done(tree: &mut Tree, top: Id) {
    let elements: Vec<Id> = tree.iter(top, TagSet::ALL).collect();
    for id in elements {
        tree.set_tag(id, Tag::Done);
    }
}

/// Adds a copy of an element to `parent`, optionally with its inline children.
fn append_copy(tree: &mut Tree, source: Id, parent: Id, keep_children: bool) {
    let copy = tree.sub_element(parent, tree.tag(source));
    let (text, tail) = (tree.text(source).cloned(), tree.tail(source).cloned());
    tree.set_text(copy, text);
    tree.set_tail(copy, tail);
    copy_attributes(tree, source, copy);
    if !keep_children {
        return;
    }
    let mut next = tree.first_child(source);
    while let Some(child) = next {
        next = tree.next(child);
        let tag = tree.tag(child);
        if INLINE_CARRIED.contains(tag) || tag == Tag::Lb {
            append_copy(tree, child, copy, true);
            mark_done(tree, child);
        }
    }
}

/// Adds a processed block with the tail of its source, or only that tail if
/// the block was dropped.
fn append_block(tree: &mut Tree, parent: Id, processed: Option<Id>, source: Id) {
    let tail = tree.tail(source).cloned();
    if let Some(processed) = processed {
        tree.set_tail(processed, tail);
        tree.append(parent, processed);
        return;
    }
    let Some(tail) = tail else {
        return;
    };
    if !is_visible(&tail) {
        // keep formatting balanced
        if !filled(Some(&tail)) {
            tree.append_text(parent, Some(tail));
        }
        return;
    }
    let last = tree.last_child(parent);
    let before = match last {
        Some(last) => tree.tail(last),
        None => tree.text(parent),
    };
    let follows_text = last.is_some() || filled(before);
    let is_spaced =
        before.is_some_and(|before| ends_with_space(before)) || starts_with_space(&tail);
    // a dropped block still separates the text around it, an image does not
    if tree.tag(source) != Tag::Graphic && follows_text && !is_spaced {
        tree.append_text(parent, Some(" ".into()));
    }
    tree.append_text(parent, Some(tail));
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

fn handle_title(tree: &mut Tree, id: Id, ctx: &Context) -> Option<Id> {
    if !tree.has_children(id) {
        return (process_node(tree, id, ctx) && has_text(tree, id)).then_some(id);
    }
    let title = tree.deep_copy(id);
    tree.strip_elements(title, TagSet::of(&[Tag::Done]), true);
    let children: Vec<Id> = tree.children(id).collect();
    for child in children {
        mark_done(tree, child);
    }
    let images: Vec<Id> = tree.iter(title, TagSet::of(&[Tag::Graphic])).collect();
    for image in images {
        if let Some(attributes) = image_attributes(tree, image, ctx) {
            replace_attributes(tree, image, &attributes);
        }
    }
    has_text(tree, title).then_some(title)
}

/// Inline elements found outside of paragraphs.
fn handle_inline(tree: &mut Tree, id: Id, ctx: &Context) -> Option<Id> {
    const WRAPPERS: TagSet = TagSet::of(&[
        Tag::Cell,
        Tag::Head,
        Tag::Item,
        Tag::P,
        Tag::Quote,
        Tag::Ref,
        Tag::Td,
    ]);
    if !process_node(tree, id, ctx) {
        return None;
    }
    if tree
        .parent(id)
        .is_some_and(|parent| WRAPPERS.contains(tree.tag(parent)))
    {
        return Some(id);
    }
    let wrapper = tree.element(Tag::P);
    tree.append(wrapper, id);
    Some(wrapper)
}

/// Rebuilds the content of a list item or quote.
fn process_nested(tree: &mut Tree, source: Id, target: Id, ctx: &Context) {
    let text = tree.text(source).cloned();
    tree.set_text(target, text);
    let mut elements = tree.walk_descendants(source, TagSet::ALL);
    while let Some(id) = elements.next(tree) {
        let tag = tree.tag(id);
        if tag == Tag::List {
            let list = handle_list(tree, id, ctx);
            append_block(tree, target, list, id);
        } else if tag == Tag::P && tree.has_children(id) {
            let paragraph = handle_paragraph(tree, id, QUOTE_TAGS, ctx);
            append_block(tree, target, paragraph, id);
        } else if tag == Tag::Graphic {
            let image = handle_image(tree, id, ctx);
            append_block(tree, target, image, id);
        } else if INLINE_CARRIED.contains(tag) {
            append_copy(tree, id, target, true);
        } else {
            if let (Some(last), true) = (tree.last_child(id), has_visible(tree.tail(id))) {
                // the children are added after this element, and the tail follows them
                let before = tree.tail(last).cloned().unwrap_or_default();
                let tail = tree.tail(id).cloned().unwrap_or_default();
                tree.set_tail(last, Some(concat(&[&before, &tail])));
                tree.set_tail(id, None);
            }
            if handle_textnode(tree, id, ctx, false, false) {
                append_copy(tree, id, target, false);
            } else if let Some(marks) = tree.tail(id).filter(|tail| !has_visible(Some(tail))) {
                let marks = marks.clone();
                tree.append_text(target, Some(marks).filter(|marks| !filled(Some(marks))));
            }
        }
        tree.set_tag(id, Tag::Done);
    }
}

fn handle_list(tree: &mut Tree, list: Id, ctx: &Context) -> Option<Id> {
    let processed = tree.element(Tag::List);
    if has_visible(tree.text(list)) {
        let item = tree.sub_element(processed, Tag::Item);
        let text = tree.text(list).cloned();
        tree.set_text(item, text);
    }
    let mut items = tree.walk_descendants(list, TagSet::of(&[Tag::Item]));
    while let Some(source) = items.next(tree) {
        // the first item of a nested list was looked up before that was handled
        if tree.tag(source) == Tag::Done {
            continue;
        }
        let item = tree.element(Tag::Item);
        if !tree.has_children(source) {
            if process_node(tree, source, ctx) {
                let text = join_filled(tree.text(source), tree.tail(source));
                tree.set_text(item, text);
            }
        } else {
            process_nested(tree, source, item, ctx);
            if let (Some(last), true) = (tree.last_child(item), has_visible(tree.tail(source))) {
                let tail = tree.tail(source).cloned().unwrap_or_default();
                let joined = match tree.tail(last) {
                    Some(before) if is_visible(before) => concat(&[before, " ", &tail]),
                    Some(before) if !filled(Some(before)) => concat(&[before, &tail]),
                    _ => tail,
                };
                tree.set_tail(last, Some(joined));
            }
        }
        if has_text(tree, item) || tree.find(item, Tag::Graphic).is_some() {
            copy_rend(tree, source, item);
            tree.append(processed, item);
        }
        tree.set_tag(source, Tag::Done);
    }
    tree.set_tag(list, Tag::Done);
    if !has_text(tree, processed) {
        return None;
    }
    copy_rend(tree, list, processed);
    Some(processed)
}

fn is_code_block(tree: &Tree, id: Id) -> bool {
    if tree.tag(id) == Tag::Code || tree.attr(id, "lang").is_some_and(|lang| !lang.is_empty()) {
        return true;
    }
    // GitHub, Pygments, and Python-Markdown
    let parent_class = tree
        .parent(id)
        .and_then(|parent| tree.attr(parent, "class"))
        .unwrap_or("");
    if parent_class.contains("highlight") || parent_class.contains("codehilite") {
        return true;
    }
    // highlight.js
    let only_child = tree
        .first_child(id)
        .filter(|&child| tree.next(child).is_none());
    let is_blank = |text: Option<&StrTendril>| {
        text.is_none_or(|text| text.chars().all(char::is_whitespace) || !filled(Some(text)))
    };
    only_child.is_some_and(|child| {
        tree.tag(child) == Tag::Code && is_blank(tree.text(id)) && is_blank(tree.tail(child))
    })
}

/// Explicit language of a code block: a `language-*` class, else `lang`.
fn code_language(tree: &Tree, id: Id) -> Option<String> {
    let candidates = || std::iter::once(id).chain(tree.find(id, Tag::Code));
    let from_class = candidates().flat_map(|id| {
        let classes = tree.attr(id, "class").unwrap_or("");
        classes
            .split_whitespace()
            .filter_map(|class| class.strip_prefix("language-"))
    });
    let from_lang = candidates().map(|id| tree.attr(id, "lang").unwrap_or(""));
    let is_valid = |hint: &&str| {
        !hint.is_empty()
            && hint
                .chars()
                .all(|c| c.is_alphanumeric() || "_+#.-".contains(c))
    };
    from_class
        .chain(from_lang)
        .find(is_valid)
        .map(str::to_string)
}

fn handle_code_block(tree: &mut Tree, id: Id) -> Id {
    let language = code_language(tree, id);
    let is_block = tree.tag(id) != Tag::Code || tree.attr(id, ORIGIN).is_some();
    let block = tree.deep_copy(id);
    mark_done(tree, id);
    tree.set_tag(block, Tag::Code);
    let codes: Vec<Id> = tree.iter(block, TagSet::of(&[Tag::Code])).collect();
    for code in codes {
        tree.clear_attrs(code);
        if let Some(language) = &language {
            tree.set_attr(code, "rend", language);
        }
    }
    if is_block {
        tree.set_attr(block, ORIGIN, "pre");
    }
    block
}

fn handle_quote(tree: &mut Tree, id: Id, ctx: &Context) -> Option<Id> {
    if is_code_block(tree, id) {
        return Some(handle_code_block(tree, id));
    }
    let quote = tree.element(tree.tag(id));
    copy_rend(tree, id, quote);
    process_nested(tree, id, quote, ctx);
    if !has_text(tree, quote) {
        return None;
    }
    tree.strip_tags(quote, TagSet::of(&[Tag::Quote]));
    Some(quote)
}

fn handle_other(tree: &mut Tree, id: Id, potential: TagSet, ctx: &Context) -> Option<Id> {
    if tree.tag(id) != Tag::Div {
        return None;
    }
    if tree
        .attr(id, "class")
        .is_some_and(|class| class.contains("w3-code"))
    {
        return Some(handle_code_block(tree, id));
    }
    if !potential.contains(Tag::Div) || (tree.has_children(id) && !has_visible(tree.text(id))) {
        return None;
    }
    if !handle_textnode(tree, id, ctx, false, true) || !has_visible(tree.text(id)) {
        return None;
    }
    tree.clear_attrs(id);
    tree.set_tag(id, Tag::P);
    Some(id)
}

/// Whether an inline element has to keep its children.
fn wraps_inline(tree: &Tree, id: Id) -> bool {
    tree.has_children(id)
        && (tree.tag(id) == Tag::Ref
            || tree
                .children(id)
                .any(|child| INLINE_CARRIED.contains(tree.tag(child))))
}

fn flatten_inline(tree: &mut Tree, id: Id) {
    let children: Vec<Id> = tree.children(id).collect();
    for &child in &children {
        if tree.tag(child) == Tag::Lb && filled(tree.tail(child)) {
            let tail = tree.tail(child).cloned().unwrap_or_default();
            tree.set_tail(child, Some(concat(&[" ", &strip_start(&tail)])));
        } else if has_visible(tree.text(child)) {
            let text = tree.text(child).cloned().unwrap_or_default();
            tree.set_text(child, Some(concat(&[" ", &text])));
        }
    }
    for child in children {
        tree.unwrap(child);
    }
}

fn handle_paragraph(tree: &mut Tree, id: Id, potential: TagSet, ctx: &Context) -> Option<Id> {
    if !tree.has_children(id) {
        return process_node(tree, id, ctx).then_some(id);
    }
    let paragraph = tree.element(tree.tag(id));
    let expected = potential.union(TagSet::of(&[Tag::Done]));
    tree.strip_tags(id, TagSet::ALL.without(expected));

    let mut elements = tree.walk(id, TagSet::ALL);
    while let Some(child) = elements.next(tree) {
        if handle_textnode(tree, child, ctx, false, true) {
            let tag = tree.tag(child);
            if tag == Tag::P {
                let text = join_filled(tree.text(paragraph), tree.text(child));
                tree.set_text(paragraph, text);
                tree.set_tag(child, Tag::Done);
                continue;
            }
            if INLINE_CONSUMING.contains(tag) && wraps_inline(tree, child) {
                append_copy(tree, child, paragraph, true);
                tree.set_tag(child, Tag::Done);
                continue;
            }
            let image = (tag == Tag::Graphic)
                .then(|| handle_image(tree, child, ctx))
                .flatten();
            if let Some(image) = image {
                tree.append(paragraph, image);
            } else {
                let copy = tree.sub_element(paragraph, tag);
                if INLINE_CONSUMING.contains(tag) {
                    flatten_inline(tree, child);
                    copy_attributes(tree, child, copy);
                }
                let (text, tail) = (tree.text(child).cloned(), tree.tail(child).cloned());
                tree.set_text(copy, text);
                tree.set_tail(copy, tail);
            }
        } else if tree.tag(child) != Tag::Done && !filled(tree.tail(child)) {
            // nothing but the end of some formatting
            let marks = tree.tail(child).cloned();
            tree.append_text(paragraph, marks);
        }
        tree.set_tag(child, Tag::Done);
    }

    if let Some(last) = tree.last_child(paragraph) {
        if tree.tag(last) == Tag::Lb && !filled(tree.tail(last)) {
            tree.delete(last, true);
        }
        return Some(paragraph);
    }
    has_visible(tree.text(paragraph)).then_some(paragraph)
}

fn handle_image(tree: &mut Tree, id: Id, ctx: &Context) -> Option<Id> {
    let attributes = image_attributes(tree, id, ctx)?;
    let image = tree.element(tree.tag(id));
    replace_attributes(tree, image, &attributes);
    let tail = tree.tail(id).cloned();
    tree.set_tail(image, tail);
    Some(image)
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

const MAX_SPAN: usize = 100;

fn new_cell(tree: &mut Tree, is_header: bool) -> Id {
    let cell = tree.element(Tag::Cell);
    if is_header {
        tree.set_attr(cell, "role", "head");
    }
    cell
}

fn span(tree: &Tree, cell: Id, name: &str) -> usize {
    let value = tree.attr(cell, name).unwrap_or("1");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return 1;
    }
    value.parse().unwrap_or(MAX_SPAN).min(MAX_SPAN)
}

/// Output table under construction.
struct TableBuilder {
    table: Id,
    width: usize,
    /// Rows still covered by a cell from above, by column.
    spanned: HashMap<usize, usize>,
}

impl TableBuilder {
    /// Adds empty cells for columns occupied from above.
    fn fill_spanned(&mut self, tree: &mut Tree, row: Id) {
        let mut column = tree.child_count(row);
        while let Some(left) = self.spanned.get_mut(&column) {
            *left -= 1;
            if *left == 0 {
                self.spanned.remove(&column);
            }
            let cell = new_cell(tree, false);
            tree.append(row, cell);
            column += 1;
        }
    }

    fn finish_row(&mut self, tree: &mut Tree, row: Id) {
        self.fill_spanned(tree, row);
        for _ in tree.child_count(row)..self.width {
            let cell = new_cell(tree, false);
            tree.append(row, cell);
        }
        let has_content = tree
            .children(row)
            .any(|cell| filled(tree.text(cell)) || tree.has_children(cell));
        if has_content {
            tree.append(self.table, row);
        }
    }
}

fn fill_cell(
    tree: &mut Tree,
    target: Id,
    cell: Id,
    nested: &HashSet<Id>,
    potential: TagSet,
    ctx: &Context,
) {
    if !tree.has_children(cell) {
        if process_node(tree, cell, ctx) {
            let (text, tail) = (tree.text(cell).cloned(), tree.tail(cell).cloned());
            tree.set_text(target, text);
            tree.set_tail(target, tail);
        }
        return;
    }
    let (text, tail) = (tree.text(cell).cloned(), tree.tail(cell).cloned());
    tree.set_text(target, text);
    tree.set_tail(target, tail);
    tree.set_tag(cell, Tag::Done);
    let mut elements = tree.walk_descendants(cell, TagSet::ALL);
    while let Some(child) = elements.next(tree) {
        let tag = tree.tag(child);
        if tag == Tag::Done {
            continue;
        }
        if nested.contains(&child) {
            // nested tables are extracted on their own, the text behind them stays here
            let is_outermost = tag == Tag::Table
                && tree
                    .ancestors(child)
                    .find(|&a| tree.tag(a) == Tag::Table)
                    .is_none_or(|table| !nested.contains(&table));
            if is_outermost {
                append_block(tree, target, None, child);
                tree.set_tail(child, None);
            }
            continue;
        }
        if separates_inline(tree, child) && !has_visible(tree.tail(child)) {
            let marks = tree.tail(child).filter(|tail| !filled(Some(tail))).cloned();
            let line_break = tree.sub_element(target, Tag::Lb);
            tree.set_tail(line_break, marks);
            tree.set_tag(child, Tag::Done);
            continue;
        }
        let processed = if CELLS.contains(tag) {
            tree.set_tag(child, Tag::Cell);
            handle_textnode(tree, child, ctx, true, true).then_some(child)
        } else if INLINE_CONSUMING.contains(tag) {
            let keep = handle_textnode(tree, child, ctx, true, true) || tree.has_children(child);
            keep.then_some(child)
        } else if tag == Tag::List {
            // lists in cells are mostly noise
            let list = handle_list(tree, child, ctx).filter(|_| ctx.recall());
            append_block(tree, target, list, child);
            continue;
        } else {
            handle_element(tree, child, potential, ctx)
        };
        if let Some(processed) = processed {
            append_copy(tree, processed, target, true);
        }
        tree.set_tag(child, Tag::Done);
    }
}

fn handle_table(tree: &mut Tree, table: Id, potential: TagSet, ctx: &Context) -> Option<Id> {
    let potential = potential.union(TagSet::of(&[Tag::Div]));
    tree.strip_tags(table, TagSet::of(&[Tag::Thead, Tag::Tbody, Tag::Tfoot]));
    let nested: HashSet<Id> = tree
        .descendants(table, TagSet::of(&[Tag::Table]))
        .flat_map(|inner| tree.iter(inner, TagSet::ALL))
        .collect();

    // cells outside of a row join the current one
    let mut rows: Vec<Vec<Id>> = vec![Vec::new()];
    let mut captions: Vec<String> = Vec::new();
    let mut width = 0;
    let children: Vec<Id> = tree.children(table).collect();
    for child in children {
        match tree.tag(child) {
            Tag::Tr => {
                let cells: Vec<Id> = tree
                    .children(child)
                    .filter(|&cell| CELLS.contains(tree.tag(cell)))
                    .collect();
                width = width.max(cells.iter().map(|&cell| span(tree, cell, "colspan")).sum());
                rows.push(cells);
            }
            Tag::Td | Tag::Th => {
                rows.last_mut().expect("starts with a row").push(child);
                continue;
            }
            Tag::Caption => {
                captions.push(joined_text(tree, child));
                let parts: Vec<Id> = tree.descendants(child, TagSet::ALL).collect();
                for part in parts {
                    if tree.tag(part) == Tag::Graphic {
                        tree.set_tail(part, None);
                    } else {
                        tree.set_tag(part, Tag::Done);
                    }
                }
            }
            Tag::Table => continue,
            _ => {}
        }
        tree.set_tag(child, Tag::Done);
    }

    let mut builder = TableBuilder {
        table: tree.element(Tag::Table),
        width: width.min(MAX_SPAN),
        spanned: HashMap::new(),
    };
    for caption in captions.iter().filter(|caption| !caption.is_empty()) {
        let row = tree.element(Tag::Row);
        let cell = new_cell(tree, true);
        tree.set_text(cell, Some(caption.as_str().into()));
        tree.append(row, cell);
        builder.finish_row(tree, row);
    }

    let mut has_header = false;
    for cells in rows {
        let row = tree.element(Tag::Row);
        let mut is_header_row = false;
        for cell in cells {
            let is_header = tree.tag(cell) == Tag::Th && !has_header;
            is_header_row |= is_header;
            builder.fill_spanned(tree, row);
            let column = tree.child_count(row);
            let (colspan, rowspan) = (span(tree, cell, "colspan"), span(tree, cell, "rowspan"));
            if rowspan > 1 {
                for covered in column..column + colspan {
                    builder.spanned.insert(covered, rowspan - 1);
                }
            }
            let target = new_cell(tree, is_header);
            fill_cell(tree, target, cell, &nested, potential, ctx);
            tree.append(row, target);
            for _ in 1..colspan {
                let padding = new_cell(tree, is_header);
                tree.append(row, padding);
            }
            tree.set_tag(cell, Tag::Done);
        }
        builder.finish_row(tree, row);
        has_header |= is_header_row;
    }
    tree.has_children(builder.table).then_some(builder.table)
}

/// Processes an element according to its tag.
fn handle_element(tree: &mut Tree, id: Id, potential: TagSet, ctx: &Context) -> Option<Id> {
    match tree.tag(id) {
        Tag::List => handle_list(tree, id, ctx),
        Tag::Code | Tag::Quote => handle_quote(tree, id, ctx),
        Tag::Head => handle_title(tree, id, ctx),
        Tag::P => handle_paragraph(tree, id, potential, ctx),
        Tag::Lb => {
            if !has_visible(tree.tail(id)) || !process_node(tree, id, ctx) {
                return None;
            }
            let paragraph = tree.element(Tag::P);
            let text = tree.tail(id).cloned();
            tree.set_text(paragraph, text);
            Some(paragraph)
        }
        Tag::Ref | Tag::Del => handle_inline(tree, id, ctx),
        Tag::Table if potential.contains(Tag::Table) => handle_table(tree, id, potential, ctx),
        Tag::Graphic if potential.contains(Tag::Graphic) => handle_image(tree, id, ctx),
        _ => handle_other(tree, id, potential, ctx),
    }
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

/// Removes unwanted sections below `top`.
fn prune_sections(tree: &mut Tree, top: Id, potential: TagSet, ctx: &Context, keep_teasers: bool) {
    let precision = ctx.precision();
    prune_guarded(tree, top, &xpaths::OVERALL_DISCARD);
    if !potential.contains(Tag::Graphic) {
        prune(tree, top, &[xpaths::image_caption]);
    }
    if !ctx.recall() {
        if !keep_teasers {
            prune(tree, top, &[xpaths::teaser]);
        }
        if precision {
            prune(tree, top, &xpaths::PRECISION_DISCARD);
        }
    }
    for _ in 0..2 {
        delete_by_link_density(tree, top, Tag::Div, true, precision);
        delete_by_link_density(tree, top, Tag::List, false, precision);
        delete_by_link_density(tree, top, Tag::P, false, precision);
    }
    if potential.contains(Tag::Table) || precision {
        let tables: Vec<Id> = tree
            .iter(top, TagSet::of(&[Tag::Table]))
            .filter(|&table| is_link_table(tree, table))
            .collect();
        for table in tables {
            tree.delete(table, false);
        }
    }
    if precision {
        while let Some(last) = tree.last_child(top).filter(|&id| tree.tag(id) == Tag::Head) {
            tree.delete(last, false);
        }
        delete_by_link_density(tree, top, Tag::Head, false, true);
        delete_by_link_density(tree, top, Tag::Quote, false, true);
    }
    let mut stripped = TagSet::of(&[Tag::Span]);
    if !potential.contains(Tag::Ref) {
        stripped = stripped.union(TagSet::of(&[Tag::Ref]));
    }
    tree.strip_tags(top, stripped);
}

/// Whether the paragraphs of the page have enough text. Counts the whole page
/// even if the current frame was removed from it.
fn has_enough_paragraph_text(tree: &Tree, minimum: usize) -> bool {
    let mut total = 0;
    tree.iter(tree.root(), TagSet::of(&[Tag::P]))
        .filter(|&p| !tree.ancestors(p).any(|a| tree.tag(a) == Tag::P))
        .flat_map(|p| tree.texts(p))
        .any(|chunk| {
            total += length(chunk);
            total >= minimum && filled(Some(chunk))
        })
}

/// Extracts the first content frame of the page that yields enough.
fn extract_frames(tree: &mut Tree, ctx: &Context) -> (Id, TagSet) {
    let mut potential = CATALOG;
    if !ctx.opts.exclude_tables {
        potential = potential.union(TagSet::of(&[Tag::Table, Tag::Td, Tag::Th, Tag::Tr]));
    }
    if ctx.opts.include_images {
        potential = potential.union(TagSet::of(&[Tag::Graphic]));
    }
    if ctx.opts.include_links {
        potential = potential.union(TagSet::of(&[Tag::Ref]));
    }
    let body = tree.element(Tag::Body);
    for rule in xpaths::BODY {
        let Some(frame) = xpaths::select(tree, tree.root(), rule).next() else {
            continue;
        };
        prune_sections(tree, frame, potential, ctx, false);
        if !tree.has_children(frame) {
            continue;
        }
        let factor = if ctx.precision() { 1 } else { 3 };
        if !has_enough_paragraph_text(tree, ctx.min_extracted_size() * factor) {
            potential = potential.union(TagSet::of(&[Tag::Div]));
        }
        if extract_frame(tree, frame, body, potential, ctx) {
            break;
        }
    }
    (body, potential)
}

/// Adds the content of a frame to `body`. True if it is good enough.
fn extract_frame(tree: &mut Tree, frame: Id, body: Id, potential: TagSet, ctx: &Context) -> bool {
    let mut elements: Vec<Id> = tree.descendants(frame, TagSet::ALL).collect();
    // a single run of text is processed as a whole
    let only_breaks = elements.iter().all(|&id| tree.tag(id) == Tag::Lb);
    let is_text_run = tree.tag(frame) == Tag::Div
        && potential.contains(Tag::Div)
        && elements
            .iter()
            .all(|&id| INLINE_FORMATTABLE.contains(tree.tag(id)) || tree.tag(id) == Tag::Lb);
    let whole_frame = only_breaks || is_text_run;
    if whole_frame {
        elements = vec![frame];
    }
    // text before the first child, kept if the frame is accepted
    let lead = (!whole_frame && has_visible(tree.text(frame)))
        .then(|| {
            let lead = tree.element(Tag::P);
            let text = tree.text(frame).cloned();
            tree.set_text(lead, text);
            process_node(tree, lead, ctx).then_some(lead)
        })
        .flatten();
    let previous = tree.last_child(body);

    for id in elements {
        // an ancestor was moved to the output as a whole
        if tree.top(id) == body {
            continue;
        }
        let (tag, tail) = (tree.tag(id), tree.tail(id).cloned());
        let processed = handle_element(tree, id, potential, ctx);
        if let Some(processed) = processed {
            tree.append(body, processed);
            if tree.top(id) != body {
                tree.set_tag(id, Tag::Done);
            }
        }
        // text behind a rebuilt block is a paragraph of its own
        let carried = processed.is_some_and(|id| filled(tree.tail(id)));
        if REBUILT.contains(tag) && has_visible(tail.as_ref()) && !carried {
            let paragraph = tree.element(Tag::P);
            tree.set_text(paragraph, tail);
            if process_node(tree, paragraph, ctx) {
                tree.append(body, paragraph);
            }
        }
    }
    while let Some(last) = tree
        .last_child(body)
        .filter(|&id| matches!(tree.tag(id), Tag::Head | Tag::Ref))
    {
        tree.delete(last, false);
    }
    let blocks = tree
        .children(body)
        .filter(|&id| tree.tag(id) != Tag::Graphic);
    if blocks.count() <= 1 {
        return false;
    }
    if let Some(lead) = lead {
        match previous.filter(|&id| tree.parent(id) == Some(body)) {
            Some(previous) => tree.insert_after(previous, lead),
            None => tree.insert_first(body, lead),
        }
    }
    true
}

fn is_list_after_colon(tree: &Tree, id: Id) -> bool {
    tree.prev(id).is_some_and(|prev| {
        // only the whitespace of XML counts, unlike that of Unicode
        let text = without_marks(&tree.text_content(prev)).into_owned();
        tree.tag(prev) == Tag::P
            && text
                .trim_end_matches([' ', '\t', '\r', '\n'])
                .ends_with(':')
    })
}

/// Looks for text the main pass did not consider, anywhere on the page.
fn recover_wild_text(
    tree: &mut Tree,
    body: Id,
    ctx: &Context,
    mut potential: TagSet,
    consumed: &HashSet<Id>,
) {
    let mut wanted = TagSet::of(&[Tag::Code, Tag::P, Tag::Quote, Tag::Table]);
    if ctx.recall() {
        potential = potential.union(TagSet::of(&[Tag::Div, Tag::Lb]));
        wanted = wanted.union(TagSet::of(&[Tag::Div, Tag::Lb, Tag::List]));
    }
    let root = tree.root();
    prune_sections(tree, root, potential, ctx, !ctx.opts.enable_fallback);
    let elements: Vec<Id> = tree
        .descendants(root, TagSet::ALL)
        .filter(|&id| match tree.tag(id) {
            tag if wanted.contains(tag) => true,
            Tag::Div => tree
                .attr(id, "class")
                .is_some_and(|class| class.contains("w3-code")),
            Tag::List => ctx.balanced() && is_list_after_colon(tree, id),
            _ => false,
        })
        .collect();

    // what the main pass took: whole elements, or parts of them if long enough
    let mut existing_elements: HashSet<String> = tree
        .children(body)
        .map(|id| element_text(tree, id))
        .collect();
    let mut existing = String::new();
    for text in tree.children(body).map(|id| element_text(tree, id)) {
        if !text.is_empty() {
            existing.push('\n');
            existing.push_str(&text);
        }
    }
    let mut existing_length = length(&existing);
    let mut handled: HashSet<Id> = HashSet::new();
    for id in elements {
        if consumed.contains(&id) || tree.ancestors(id).any(|a| handled.contains(&a)) {
            continue;
        }
        let Some(processed) = handle_element(tree, id, potential, ctx) else {
            continue;
        };
        if processed == id {
            handled.insert(id);
        }
        let text = element_text(tree, processed);
        if text.is_empty() && repeats_images(tree, processed, body) {
            continue;
        }
        let under_cap = existing_length <= DEDUPE_SCAN_CAP;
        // with the tail of its source, it is a part of a longer text
        let tail = tree.tail(processed).filter(|tail| is_visible(tail));
        let fragment = tail.map_or(String::new(), |tail| {
            trim_plain(&[text.as_str(), &**tail].concat())
        });
        if !text.is_empty() {
            let is_repeated = |text: &str| !text.is_empty() && existing.contains(text);
            if existing_elements.contains(&text)
                || (under_cap
                    && ((length(&text) > MIN_DUPLICATE_LENGTH && is_repeated(&text))
                        || is_repeated(&fragment)))
            {
                continue;
            }
        }
        if ctx.balanced() && tree.tag(processed) == Tag::List {
            tree.set_attr(processed, DEFERRED, "1");
        }
        tree.append(body, processed);
        if under_cap {
            let added = if fragment.is_empty() {
                &text
            } else {
                &fragment
            };
            existing.push('\n');
            existing.push_str(added);
            existing_length += 1 + length(added);
        }
        existing_elements.insert(text);
    }
}

/// Whether the element has images and all of them are in `body` already.
fn repeats_images(tree: &Tree, id: Id, body: Id) -> bool {
    const IMAGE: TagSet = TagSet::of(&[Tag::Graphic]);
    let sources = |top| {
        tree.iter(top, IMAGE)
            .map(|image| tree.attr(image, "src"))
            .collect::<HashSet<_>>()
    };
    let images = sources(id);
    !images.is_empty() && images.is_subset(&sources(body))
}

/// Lists waiting to be counted, see [`DEFERRED`].
pub(crate) fn deferred_lists(tree: &Tree, body: Id) -> Vec<Id> {
    tree.children(body)
        .filter(|&id| tree.tag(id) == Tag::List && tree.attr(id, DEFERRED).is_some())
        .collect()
}

/// Text length without the deferred lists, if the rest is long enough.
fn settle_deferred(tree: &mut Tree, body: Id, minimum: usize) -> String {
    let deferred = deferred_lists(tree, body);
    if !deferred.is_empty() {
        let counted = tree.deep_copy(body);
        for list in deferred_lists(tree, counted) {
            tree.delete(list, false);
        }
        let text = joined_text(tree, counted);
        if length(&text) >= minimum {
            return text;
        }
        for list in deferred {
            tree.remove_attr(list, DEFERRED);
        }
    }
    joined_text(tree, body)
}

/// Extracts the main content of a converted page.
pub(crate) fn extract_content(mut tree: Tree, ctx: &Context) -> Extracted {
    let mut backup = tree.clone();
    let (mut body, potential) = extract_frames(&mut tree, ctx);
    let mut text = joined_text(&tree, body);

    if length(&text) < ctx.min_extracted_size() || !tree.has_children(body) {
        // both trees share their ids
        let consumed: HashSet<Id> = backup
            .iter(backup.root(), TagSet::ALL)
            .filter(|&id| tree.tag(id) == Tag::Done)
            .collect();
        body = backup.import(&tree, body);
        tree = backup;
        recover_wild_text(&mut tree, body, ctx, potential, &consumed);
        text = settle_deferred(&mut tree, body, ctx.min_extracted_size());
    }
    remove_adjacent_repeats(&mut tree, body);
    tree.strip_elements(body, TagSet::of(&[Tag::Done]), true);
    tree.strip_tags(body, TagSet::of(&[Tag::Div]));
    // whitespace left behind by stripped blocks, except in code
    let breaks: Vec<Id> = tree
        .iter(body, TagSet::of(&[Tag::Lb]))
        .filter(|&id| {
            filled(tree.tail(id))
                && !has_visible(tree.tail(id))
                && !tree.ancestors(id).any(|a| tree.tag(a) == Tag::Code)
        })
        .collect();
    for id in breaks {
        let tail = tree.tail(id).map(|tail| strip_start(tail).into_owned());
        let marks = tail.filter(|marks| !marks.is_empty());
        tree.set_tail(id, marks.map(|marks| marks.as_str().into()));
    }
    Extracted { tree, body, text }
}

fn remove_adjacent_repeats(tree: &mut Tree, body: Id) {
    let blocks: Vec<Id> = tree.children(body).collect();
    let mut previous = String::new();
    for id in blocks {
        let current = element_text(tree, id);
        if current == previous && length(&current) > MIN_DUPLICATE_LENGTH {
            tree.delete(id, false);
        } else {
            previous = current;
        }
    }
}

/// Collapses whitespace except in code. Blocks are stripped, a space next to
/// inline elements stays.
fn tidy_comments(tree: &mut Tree, body: Id) {
    const SPACED: TagSet = TagSet::of(&[Tag::Head, Tag::Item, Tag::P, Tag::Quote, Tag::Ref]);
    let tidy = |text: Option<&StrTendril>, is_spaced: bool| {
        let text = text?;
        let content = trim(text);
        if !is_visible(&content) {
            return None;
        }
        let space = |is_needed: bool| if is_needed && is_spaced { " " } else { "" };
        let (before, after) = (starts_with_space(text), ends_with_space(text));
        Some(concat(&[space(before), &content, space(after)]))
    };
    let elements: Vec<Id> = tree.descendants(body, TagSet::ALL).collect();
    for &id in &elements {
        let tag = tree.tag(id);
        let parent = tree.parent(id).map_or(Tag::Body, |parent| tree.tag(parent));
        if tag == Tag::Code || parent == Tag::Code {
            continue;
        }
        let is_spaced = SPACED.contains(tag) || SPACED.contains(parent);
        let (text, tail) = (
            tidy(tree.text(id), is_spaced),
            tidy(tree.tail(id), is_spaced),
        );
        tree.set_text(id, text);
        tree.set_tail(id, tail);
    }
    for id in elements {
        if !matches!(tree.tag(id), Tag::P | Tag::Quote | Tag::Head) {
            continue;
        }
        let text = tree.text(id).map(|text| strip_start(text).into_owned());
        tree.set_text(id, text.map(|text| text.as_str().into()));
        let last = tree.last_child(id);
        let end = last.map_or(tree.text(id), |last| tree.tail(last));
        let end = end.map(|end| strip_end(end).as_ref().into());
        match last {
            Some(last) => tree.set_tail(last, end),
            None => tree.set_text(id, end),
        }
    }
}

/// Extracts the comments of a converted page and removes them from it.
pub(crate) fn extract_comments(tree: &mut Tree, ctx: &Context) -> Option<Extracted> {
    let body = tree.element(Tag::Body);
    for rule in xpaths::COMMENTS {
        let Some(section) = xpaths::select(tree, tree.root(), rule).next() else {
            continue;
        };
        prune(tree, section, &xpaths::COMMENTS_DISCARD);
        tree.strip_tags(section, TagSet::of(&[Tag::Ref, Tag::Span]));
        let loose: Vec<Id> = xpaths::select(tree, section, xpaths::comment_div_text).collect();
        for id in loose {
            tree.set_tag(id, Tag::P);
        }
        let elements: Vec<Id> = tree.descendants(section, TagSet::ALL).collect();
        for id in elements {
            let tag = tree.tag(id);
            if !CATALOG.contains(tag) || tree.top(id) == body {
                continue;
            }
            let processed = if tag == Tag::P && tree.has_children(id) {
                let tail = tree.tail(id).cloned();
                let paragraph = handle_paragraph(tree, id, CATALOG, ctx);
                if let Some(paragraph) = paragraph {
                    tree.set_tail(paragraph, tail);
                }
                paragraph
            } else {
                handle_textnode(tree, id, ctx, true, false).then_some(id)
            };
            if let Some(processed) = processed {
                tree.clear_attrs(processed);
                tree.append(body, processed);
            }
        }
        if tree.has_children(body) {
            tree.delete(section, false);
            break;
        }
    }
    if !tree.has_children(body) {
        return None;
    }
    let mut comments = Tree::new(Tag::Body);
    let top = comments.root();
    let blocks: Vec<Id> = tree.children(body).collect();
    for block in blocks {
        let copy = comments.import(tree, block);
        comments.append(top, copy);
    }
    tidy_comments(&mut comments, top);
    let text = joined_text(&comments, top);
    Some(Extracted {
        tree: comments,
        body: top,
        text,
    })
}
