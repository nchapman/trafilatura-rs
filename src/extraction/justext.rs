//! Paragraph classifier derived from jusText, ported from `justext_lite.py`
//! in Python trafilatura 2.4.0.
//!
//! Copyright (c) 2011, Jan Pomikalek <jan.pomikalek@gmail.com>
//! Copyright (c) 2013, Michal Belica
//!
//! All rights reserved.
//!
//! Redistribution and use in source and binary forms, with or without
//! modification, are permitted provided that the following conditions are met:
//!
//! * Redistributions of source code must retain the above copyright notice,
//!   this list of conditions and the following disclaimer.
//! * Redistributions in binary form must reproduce the above copyright notice,
//!   this list of conditions and the following disclaimer in the documentation
//!   and/or other materials provided with the distribution.
//!
//! THIS SOFTWARE IS PROVIDED BY THE REGENTS AND CONTRIBUTORS ''AS IS'' AND ANY
//! EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
//! WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
//! DISCLAIMED. IN NO EVENT SHALL THE REGENTS OR CONTRIBUTORS BE LIABLE FOR ANY
//! DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
//! (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
//! SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
//! CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
//! LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
//! OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH
//! DAMAGE.

use std::sync::LazyLock;

use regex::Regex;
use tendril::StrTendril;

use super::processing::{HEADINGS, MARKED};
use super::text::{decode_mark, strip_end};
use crate::etree::{Id, Tag, TagSet, Tree};
use crate::xpaths;

const PARAGRAPH_TAGS: TagSet = HEADINGS.union(TagSet::of(&[
    Tag::Body,
    Tag::Blockquote,
    Tag::Caption,
    Tag::Center,
    Tag::Col,
    Tag::Colgroup,
    Tag::Dd,
    Tag::Div,
    Tag::Dl,
    Tag::Dt,
    Tag::Fieldset,
    Tag::Form,
    Tag::Legend,
    Tag::Optgroup,
    Tag::Option,
    Tag::P,
    Tag::Pre,
    Tag::Select,
    Tag::Table,
    Tag::Td,
    Tag::Tfoot,
    Tag::Th,
    Tag::Thead,
    Tag::Tr,
    Tag::Ol,
    Tag::Ul,
    Tag::Li,
    Tag::Address,
    Tag::Article,
    Tag::Aside,
    Tag::Details,
    Tag::Dialog,
    Tag::Dir,
    Tag::Figcaption,
    Tag::Figure,
    Tag::Footer,
    Tag::Header,
    Tag::Hgroup,
    Tag::Hr,
    Tag::Main,
    Tag::Menu,
    Tag::Nav,
    Tag::Section,
    Tag::Summary,
]));

const SKIPPED: TagSet = TagSet::of(&[
    Tag::Head,
    Tag::Marquee,
    Tag::Textarea,
    Tag::Iframe,
    Tag::Noembed,
    Tag::Noframes,
    Tag::Dialog,
]);

/// Inline markup carried into the output.
const INLINE: TagSet = MARKED.union(TagSet::of(&[
    Tag::A,
    Tag::Code,
    Tag::Del,
    Tag::S,
    Tag::Strike,
    Tag::Img,
]));
const LISTS: TagSet = TagSet::of(&[Tag::Ol, Tag::Ul, Tag::Dl]);

const LENGTH_LOW: usize = 50;
const LENGTH_HIGH: usize = 150;
const MAX_LINK_DENSITY: f64 = 0.25;

static HIDDEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)display\s*:\s*none").expect("valid regex"));
static KEEP_HIDDEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)faq|accordion|collaps").expect("valid regex"));

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Good,
    NearGood,
    Short,
    Bad,
}

#[derive(Clone)]
enum Node {
    Text(StrTendril),
    Open(Id),
    Close,
}

/// A run of text between block boundaries.
struct Block {
    /// Tag for the output: a heading, `Code`, `Quote`, `P`, or the list an
    /// item belongs to.
    kind: Tag,
    /// Tells adjacent lists apart.
    list: usize,
    nodes: Vec<Node>,
    class: Class,
}

/// Collapses runs of whitespace to a line break if they have one, or a space.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = None;
    for c in text.chars() {
        if c.is_whitespace() {
            let is_break = matches!(c, '\n' | '\r') || space == Some('\n');
            space = Some(if is_break { '\n' } else { ' ' });
        } else {
            out.extend(space.take());
            out.push(c);
        }
    }
    out.extend(space);
    out
}

fn classify(text: &str, link_chars: usize, in_select: bool) -> Class {
    let length = text.chars().count();
    if link_chars as f64 / length as f64 > MAX_LINK_DENSITY || in_select || text.contains('\u{a9}')
    {
        Class::Bad
    } else if length < LENGTH_LOW {
        if link_chars > 0 {
            Class::Bad
        } else {
            Class::Short
        }
    } else if length > LENGTH_HIGH {
        Class::Good
    } else {
        Class::NearGood
    }
}

/// Nearest class that is not skipped, before and after each block.
fn nearest(classes: &[Class], skipped: &[Class]) -> (Vec<Class>, Vec<Class>) {
    let scan = |classes: &mut dyn Iterator<Item = &Class>| {
        let mut last = Class::Bad;
        classes
            .map(|&class| {
                let before = last;
                if !skipped.contains(&class) {
                    last = class;
                }
                before
            })
            .collect::<Vec<Class>>()
    };
    let before = scan(&mut classes.iter());
    let mut after = scan(&mut classes.iter().rev());
    after.reverse();
    (before, after)
}

/// Short and near-good blocks follow their neighbours.
fn revise(classes: &mut [Class]) {
    let (before, after) = nearest(classes, &[Class::Short, Class::NearGood]);
    let (before_any, after_any) = nearest(classes, &[Class::Short]);
    for (i, class) in classes.iter_mut().enumerate() {
        if *class != Class::Short {
            continue;
        }
        *class = if before[i] == after[i] {
            before[i]
        } else {
            let near = if before[i] == Class::Bad {
                before_any[i]
            } else {
                after_any[i]
            };
            if near == Class::NearGood {
                Class::Good
            } else {
                Class::Bad
            }
        };
    }
    let (before, after) = nearest(classes, &[Class::NearGood]);
    for (i, class) in classes.iter_mut().enumerate() {
        if *class == Class::NearGood {
            let is_isolated = before[i] == Class::Bad && after[i] == Class::Bad;
            *class = if is_isolated { Class::Bad } else { Class::Good };
        }
    }
}

/// Subtrees left out of the text.
fn is_skipped(tree: &Tree, id: Id) -> bool {
    let tag = tree.tag(id);
    if xpaths::basic_clean(tree, id) || SKIPPED.contains(tag) {
        return true;
    }
    if tag == Tag::Noscript {
        let text = tree.text(id).map_or("", |text| &**text);
        return !tree.has_children(id) && text.trim_start().starts_with('<');
    }
    if matches!(tag, Tag::Html | Tag::Body) {
        return false;
    }
    let attribute = |name| tree.attr(id, name).unwrap_or("");
    let role = attribute("role");
    if role.eq_ignore_ascii_case("dialog") || role.eq_ignore_ascii_case("alertdialog") {
        return true;
    }
    let style = attribute("style");
    !style.is_empty()
        && HIDDEN.is_match(style)
        && !KEEP_HIDDEN.is_match(attribute("class"))
        && !KEEP_HIDDEN.is_match(attribute("id"))
}

fn block_kind(stack: &[Tag]) -> Tag {
    if let Some(&heading) = stack.last().filter(|&&tag| HEADINGS.contains(tag)) {
        return heading;
    }
    if stack.contains(&Tag::Pre) {
        return Tag::Code;
    }
    if stack
        .iter()
        .any(|tag| matches!(tag, Tag::Li | Tag::Dd | Tag::Dt))
    {
        let list = stack.iter().find(|tag| matches!(tag, Tag::Ol | Tag::Ul));
        return list.copied().unwrap_or(Tag::Ul);
    }
    if stack.contains(&Tag::Blockquote) {
        return Tag::Quote;
    }
    Tag::P
}

/// Splits a page into blocks.
struct Segmenter<'a> {
    tree: &'a Tree,
    blocks: Vec<Block>,
    nodes: Vec<Node>,
    /// Inline elements open now and at the start of the current block.
    inline: Vec<Id>,
    opened: Vec<Id>,
    /// Open block elements.
    stack: Vec<Tag>,
    lists: Vec<usize>,
    list_count: usize,
    link_chars: usize,
    in_link: bool,
}

impl Segmenter<'_> {
    fn close_block(&mut self) {
        if !self.nodes.is_empty() {
            let nodes = std::mem::take(&mut self.nodes);
            let text: String = nodes
                .iter()
                .filter_map(|node| match node {
                    Node::Text(text) => Some(&**text),
                    _ => None,
                })
                .collect();
            let kind = block_kind(&self.stack);
            let text = if kind == Tag::Code {
                text.trim_start_matches(['\r', '\n']).trim_end().to_string()
            } else {
                normalize(text.trim())
            };
            if !text.is_empty() {
                let class = classify(&text, self.link_chars, self.stack.contains(&Tag::Select));
                let nodes = if kind == Tag::Code {
                    vec![Node::Text(text.as_str().into())]
                } else {
                    let opened = self.opened.iter().map(|&id| Node::Open(id));
                    opened.chain(nodes).collect()
                };
                self.blocks.push(Block {
                    kind,
                    list: self.lists.first().copied().unwrap_or(0),
                    nodes,
                    class,
                });
            }
            self.link_chars = 0;
        }
        self.opened.clone_from(&self.inline);
    }

    fn text(&mut self, text: Option<&StrTendril>) {
        let Some(text) = text.filter(|text| !text.is_empty()) else {
            return;
        };
        if text.chars().all(char::is_whitespace) && !self.stack.contains(&Tag::Pre) {
            self.nodes.push(Node::Text(" ".into()));
            return;
        }
        self.nodes.push(Node::Text(text.clone()));
        if self.in_link {
            self.link_chars += normalize(text).chars().count();
        }
    }

    fn visit(&mut self, id: Id) {
        let tag = self.tree.tag(id);
        let is_paragraph = PARAGRAPH_TAGS.contains(tag);
        let is_inline = INLINE.contains(tag);
        if is_paragraph {
            self.close_block();
            self.stack.push(tag);
            if LISTS.contains(tag) {
                self.list_count += 1;
                self.lists.push(self.list_count);
            }
        } else if tag == Tag::Br {
            let is_code = self.stack.contains(&Tag::Pre);
            self.nodes
                .push(Node::Text(if is_code { "\n" } else { " " }.into()));
        } else if is_inline {
            self.nodes.push(Node::Open(id));
            self.inline.push(id);
            self.in_link |= tag == Tag::A;
        }
        self.text(self.tree.text(id));
        for child in self.tree.children(id) {
            if is_skipped(self.tree, child) {
                self.nodes.push(Node::Text(" ".into()));
            } else {
                self.visit(child);
            }
            self.text(self.tree.tail(child));
        }
        if is_paragraph {
            self.close_block();
            self.stack.pop();
            if LISTS.contains(tag) {
                self.lists.pop();
            }
        } else if is_inline {
            self.nodes.push(Node::Close);
            self.inline.pop();
            self.in_link &= tag != Tag::A;
        }
    }
}

/// Appends a block to `parent`, with its inline markup.
fn build_block(tree: &Tree, block: &Block, tag: Tag, result: &mut Tree, parent: Id) -> Id {
    let element = result.sub_element(parent, tag);
    let mut stack = vec![element];
    for node in &block.nodes {
        let current = stack[stack.len() - 1];
        match node {
            Node::Text(text) => result.append_text(current, Some(text.clone())),
            Node::Close => {
                stack.pop();
            }
            Node::Open(source) => {
                let tag = tree.tag(*source);
                let inline = result.sub_element(current, tag);
                for (name, value) in tree.attrs(*source).filter(|(_, v)| !v.is_empty()) {
                    let is_kept = match tag {
                        Tag::A => name == "href",
                        Tag::Img => {
                            matches!(name, "src" | "alt" | "title" | "width" | "height")
                                || name.starts_with("data-src")
                        }
                        _ => false,
                    };
                    if is_kept {
                        result.set_attr(inline, name, value);
                    }
                }
                stack.push(inline);
            }
        }
    }
    element
}

/// Blocks of a page classified as content, in a new tree. Items of a list are
/// grouped, inline markup is still that of the page.
pub(crate) fn extract(tree: &Tree) -> Tree {
    let mut segmenter = Segmenter {
        tree,
        blocks: Vec::new(),
        nodes: Vec::new(),
        inline: Vec::new(),
        opened: Vec::new(),
        stack: Vec::new(),
        lists: Vec::new(),
        list_count: 0,
        link_chars: 0,
        in_link: false,
    };
    segmenter.visit(tree.root());
    segmenter.close_block();
    let blocks = segmenter.blocks;
    let mut classes: Vec<Class> = blocks.iter().map(|block| block.class).collect();
    revise(&mut classes);

    let mut result = Tree::new(Tag::Body);
    let body = result.root();
    let mut current_list: Option<(Id, usize)> = None;
    for (block, class) in blocks.iter().zip(classes) {
        if class != Class::Good {
            continue;
        }
        if matches!(block.kind, Tag::Ol | Tag::Ul) {
            let list = match current_list {
                Some((list, number)) if number == block.list => list,
                _ => {
                    let list = result.sub_element(body, Tag::List);
                    result.set_attr(list, "rend", block.kind.name());
                    list
                }
            };
            current_list = Some((list, block.list));
            build_block(tree, block, Tag::Item, &mut result, list);
            continue;
        }
        current_list = None;
        if HEADINGS.contains(block.kind) {
            let head = build_block(tree, block, Tag::Head, &mut result, body);
            result.set_attr(head, "rend", block.kind.name());
        } else {
            let element = build_block(tree, block, block.kind, &mut result, body);
            if block.kind == Tag::Code {
                result.set_attr(element, super::processing::ORIGIN, "pre");
            }
        }
    }
    result
}

/// Collapses whitespace across the elements of a block.
pub(crate) fn tidy_spacing(tree: &mut Tree, block: Id) {
    enum Slot {
        Text(Id),
        Tail(Id),
    }
    fn slots(tree: &Tree, id: Id, out: &mut Vec<Slot>) {
        out.push(Slot::Text(id));
        for child in tree.children(id) {
            slots(tree, child, out);
            out.push(Slot::Tail(child));
        }
    }
    let mut all = Vec::new();
    slots(tree, block, &mut all);
    let get = |tree: &Tree, slot: &Slot| match *slot {
        Slot::Text(id) => tree.text(id).cloned(),
        Slot::Tail(id) => tree.tail(id).cloned(),
    };
    let set = |tree: &mut Tree, slot: &Slot, value: &str| {
        let value = (!value.is_empty()).then(|| value.into());
        match *slot {
            Slot::Text(id) => tree.set_text(id, value),
            Slot::Tail(id) => tree.set_tail(id, value),
        }
    };
    let (mut after_space, mut last) = (true, None);
    for (i, slot) in all.iter().enumerate() {
        let Some(value) = get(tree, slot).filter(|value| !value.is_empty()) else {
            continue;
        };
        let mut tidy = String::with_capacity(value.len());
        let mut chars = value.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_whitespace() {
                let mut is_break = matches!(c, '\n' | '\r');
                while let Some(c) = chars.next_if(|c| c.is_whitespace()) {
                    is_break |= matches!(c, '\n' | '\r');
                }
                if !after_space {
                    tidy.push(if is_break { '\n' } else { ' ' });
                }
                after_space = true;
            } else {
                after_space &= decode_mark(c).is_some();
                tidy.push(c);
            }
        }
        set(tree, slot, &tidy);
        if !tidy.is_empty() {
            last = Some(i);
        }
    }
    // trailing space may be followed by marks in further slots
    for slot in all[..last.map_or(0, |last| last + 1)].iter().rev() {
        let Some(value) = get(tree, slot) else {
            continue;
        };
        set(tree, slot, &strip_end(&value));
        if super::text::filled(Some(&value)) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extracted(html: &str) -> Vec<(String, String)> {
        let result = extract(&Tree::parse(html));
        result
            .children(result.root())
            .map(|id| {
                let text = result.text_content(id);
                (result.name(id).to_string(), normalize(text.trim()))
            })
            .collect()
    }

    #[test]
    fn short_blocks_follow_their_neighbours() {
        let long = "word ".repeat(40);
        let html =
            format!("<p>menu</p><h2>Title</h2><p>{long}</p><p>between</p><p>{long}</p><p>end</p>");
        let tags: Vec<_> = extracted(&html).into_iter().map(|(tag, _)| tag).collect();
        assert_eq!(tags, ["p", "p", "p"]);
    }

    #[test]
    fn links_copyright_and_hidden_text_are_dropped() {
        let long = "word ".repeat(40);
        let html = format!(
            "<p><a href=x>{long}</a></p><p>© {long}</p><div style='display: none'>{long}</div>\
             <div role=dialog>{long}</div><p>good {long}</p>"
        );
        let blocks = extracted(&html);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].1.starts_with("good"));
    }

    #[test]
    fn items_are_grouped_by_list() {
        let item = format!("<li>{}</li>", "word ".repeat(40));
        let html = format!("<ul>{item}{item}</ul><ol>{item}</ol>");
        let tree = extract(&Tree::parse(&html));
        let lists: Vec<_> = tree
            .children(tree.root())
            .map(|list| (tree.attr(list, "rend"), tree.child_count(list)))
            .collect();
        assert_eq!(lists, [(Some("ul"), 2), (Some("ol"), 1)]);
    }
}
