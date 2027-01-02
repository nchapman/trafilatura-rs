//! Parses HTML straight into a [`Tree`].
//!
//! Compared with going through [`Document`](crate::dom::Document), this keeps
//! attributes in source order and parses the content of `<noscript>`, as lxml
//! does, and avoids building the page twice.

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::sync::LazyLock;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};
use html5ever::tree_builder::{
    ElementFlags, NodeOrText, QuirksMode, TreeBuilder, TreeBuilderOpts, TreeSink,
};
use html5ever::{local_name, Attribute, QualName, TokenizerResult};
use regex::{Captures, Regex};
use tendril::StrTendril;

use super::{is_invalid_xml, Id, Tag, Tree};
use crate::dom::MAX_TREE_DEPTH;

const DOCUMENT: Id = Id(0);
/// Stands for every comment and processing instruction; never attached.
const IGNORED: Id = Id(1);

/// Numeric character references; the semicolon is optional.
static NUMERIC_REFERENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("&#(?:([0-9]+)|[xX]([0-9a-fA-F]+));?").expect("valid regex"));

fn refers_to_invalid_xml(reference: &Captures) -> bool {
    let code = match (reference.get(1), reference.get(2)) {
        (Some(decimal), _) => decimal.as_str().parse().ok(),
        (None, Some(hex)) => u32::from_str_radix(hex.as_str(), 16).ok(),
        (None, None) => None,
    };
    code.and_then(char::from_u32).is_some_and(is_invalid_xml)
}

/// Removes characters that XML cannot hold, and references to them, from the
/// source like Python's `repair_faulty_html`.
fn remove_invalid_xml(html: &str) -> Cow<'_, str> {
    // no early exit: this form is vectorized
    let control = html.bytes().fold(false, |found, b| {
        found | (b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r')
    });
    let html = if control || html.contains('\u{fffe}') || html.contains('\u{ffff}') {
        Cow::Owned(html.chars().filter(|&c| !is_invalid_xml(c)).collect())
    } else {
        Cow::Borrowed(html)
    };
    if !NUMERIC_REFERENCE
        .captures_iter(&html)
        .any(|reference| refers_to_invalid_xml(&reference))
    {
        return html;
    }
    let repaired = NUMERIC_REFERENCE.replace_all(&html, |reference: &Captures| {
        if refers_to_invalid_xml(reference) {
            String::new()
        } else {
            reference[0].to_string()
        }
    });
    Cow::Owned(repaired.into_owned())
}

impl Tree {
    pub(crate) fn parse(html: &str) -> Tree {
        Tree::parse_with(html, false)
    }

    fn parse_with(html: &str, scripting_enabled: bool) -> Tree {
        let opts = TreeBuilderOpts {
            scripting_enabled,
            ..Default::default()
        };
        let html = remove_invalid_xml(html);
        let builder = HeadKeeper {
            builder: TreeBuilder::new(Sink::new(html.len()), opts),
            is_active: !scripting_enabled,
            in_noscript: Cell::new(false),
            in_style: Cell::new(false),
        };
        let tokenizer = Tokenizer::new(builder, Default::default());
        let input = BufferQueue::default();
        input.push_back(StrTendril::from(&*html));
        // stops at scripts, which are not run
        while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
        tokenizer.end();
        tokenizer.sink.builder.sink.finish()
    }

    /// Moves elements nested deeper than `MAX_TREE_DEPTH` up to that depth, so
    /// recursion over the tree is safe.
    pub(super) fn cap_depth(&mut self) {
        let (mut node, mut depth) = (self.root, 0);
        loop {
            if depth == MAX_TREE_DEPTH {
                self.move_children_after(node);
            }
            if let Some(first) = self.first_child(node) {
                node = first;
                depth += 1;
                continue;
            }
            while self.next(node).is_none() {
                let Some(parent) = self.parent(node) else {
                    return;
                };
                node = parent;
                depth -= 1;
            }
            node = self.next(node).expect("loop ended on a sibling");
        }
    }

    fn move_children_after(&mut self, id: Id) {
        let Some(last) = self.last_child(id) else {
            return;
        };
        let parent = self
            .parent(id)
            .expect("the root is not at the maximum depth");
        let tail = self.get_mut(id).tail.take();
        super::push_opt(&mut self.get_mut(last).tail, tail);
        let following = self.next(id);
        while let Some(child) = self.first_child(id) {
            match following {
                Some(following) => self.insert_before(following, child),
                None => self.append(parent, child),
            }
        }
    }
}

/// Keeps the head open when a `<noscript>` in it has content for the body.
///
/// Tracking pixels are often placed there. They end the head by the HTML
/// standard, so that the metadata after them would be in the body, but not in
/// lxml. They are of no use here and left out.
struct HeadKeeper {
    builder: TreeBuilder<Id, Sink>,
    is_active: bool,
    in_noscript: Cell<bool>,
    /// Whether a `<style>` in the `<noscript>` is open.
    in_style: Cell<bool>,
}

impl HeadKeeper {
    /// Whether the token is left out. Also notices the end of the element.
    fn is_misplaced(&self, token: &Token) -> bool {
        let tag = match token {
            Token::TagToken(tag) => tag,
            Token::CharacterTokens(_) => return !self.in_style.get(),
            _ => return false,
        };
        let is_start = tag.kind == TagKind::StartTag;
        match tag.name {
            local_name!("style") => self.in_style.set(is_start),
            local_name!("link") | local_name!("meta") if is_start => {}
            local_name!("body") if is_start => self.in_noscript.set(false),
            local_name!("noscript") | local_name!("head") if !is_start => {
                self.in_noscript.set(false);
            }
            _ => return true,
        }
        false
    }
}

impl TokenSink for HeadKeeper {
    type Handle = Id;

    fn process_token(&self, token: Token, line: u64) -> TokenSinkResult<Id> {
        if self.in_noscript.get() {
            if self.is_misplaced(&token) {
                return TokenSinkResult::Continue;
            }
            return self.builder.process_token(token, line);
        }
        let opens_noscript = self.is_active
            && matches!(&token, Token::TagToken(tag)
                if tag.name == local_name!("noscript") && tag.kind == TagKind::StartTag);
        let result = self.builder.process_token(token, line);
        if opens_noscript && self.builder.sink.is_last_in_head() {
            self.in_noscript.set(true);
        }
        result
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.builder
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

struct Sink {
    tree: RefCell<Tree>,
    /// Qualified names by element, needed by the parser only.
    names: RefCell<Vec<QualName>>,
}

impl Sink {
    fn new(html_len: usize) -> Sink {
        let mut tree = Tree::new(Tag::Other);
        // pages average about 150 bytes per element
        tree.nodes.reserve(html_len / 128);
        tree.element(Tag::Other);
        let unnamed = QualName::new(None, html5ever::ns!(), html5ever::local_name!(""));
        Sink {
            tree: RefCell::new(tree),
            names: RefCell::new(vec![unnamed.clone(), unnamed]),
        }
    }
}

impl Sink {
    /// Whether the element created last is a child of the head.
    fn is_last_in_head(&self) -> bool {
        let last = Id(self.names.borrow().len() as u32 - 1);
        let tree = self.tree.borrow();
        let parent = tree.parent(last);
        parent.is_some_and(|parent| tree.tag(parent) == Tag::Head)
    }
}

fn convert(attr: Attribute) -> (StrTendril, StrTendril) {
    (StrTendril::from(&*attr.name.local), attr.value)
}

impl TreeSink for Sink {
    type Handle = Id;
    type Output = Tree;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Tree {
        let mut tree = self.tree.into_inner();
        // the parser always creates <html>
        if let Some(html) = tree.first_child(DOCUMENT) {
            tree.detach(html);
            tree.root = html;
        }
        tree.cap_depth();
        tree
    }

    fn parse_error(&self, _: Cow<'static, str>) {}

    fn set_quirks_mode(&self, _: QuirksMode) {}

    fn get_document(&self) -> Id {
        DOCUMENT
    }

    fn same_node(&self, x: &Id, y: &Id) -> bool {
        x == y
    }

    fn elem_name<'a>(&'a self, target: &'a Id) -> Ref<'a, QualName> {
        Ref::map(self.names.borrow(), |names| &names[target.0 as usize])
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _: ElementFlags) -> Id {
        let mut tree = self.tree.borrow_mut();
        let id = tree.element(Tag::Other);
        tree.set_name(id, &name.local);
        tree.get_mut(id).attrs = attrs.into_iter().map(convert).collect();
        self.names.borrow_mut().push(name);
        id
    }

    fn create_comment(&self, _: StrTendril) -> Id {
        IGNORED
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Id {
        IGNORED
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn append(&self, parent: &Id, child: NodeOrText<Id>) {
        let mut tree = self.tree.borrow_mut();
        match child {
            NodeOrText::AppendNode(IGNORED) => {}
            NodeOrText::AppendNode(id) => tree.append(*parent, id),
            NodeOrText::AppendText(text) => tree.append_text(*parent, Some(text)),
        }
    }

    fn append_before_sibling(&self, sibling: &Id, child: NodeOrText<Id>) {
        match child {
            NodeOrText::AppendNode(IGNORED) => {}
            NodeOrText::AppendNode(id) => {
                self.remove_from_parent(&id);
                self.tree.borrow_mut().insert_before(*sibling, id);
            }
            NodeOrText::AppendText(text) => {
                let mut tree = self.tree.borrow_mut();
                if let Some(parent) = tree.parent(*sibling) {
                    let prev = tree.prev(*sibling);
                    tree.push_text_before(parent, prev, Some(text));
                }
            }
        }
    }

    fn append_based_on_parent_node(&self, element: &Id, prev: &Id, child: NodeOrText<Id>) {
        let has_parent = self.tree.borrow().parent(*element).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev, child);
        }
    }

    /// The text after the element is not part of it here, so it stays behind.
    fn remove_from_parent(&self, target: &Id) {
        let mut tree = self.tree.borrow_mut();
        tree.delete(*target, true);
        tree.set_tail(*target, None);
    }

    fn reparent_children(&self, node: &Id, new_parent: &Id) {
        let mut tree = self.tree.borrow_mut();
        let text = tree.get_mut(*node).text.take();
        tree.append_text(*new_parent, text);
        while let Some(child) = tree.first_child(*node) {
            tree.append(*new_parent, child);
        }
    }

    fn add_attrs_if_missing(&self, target: &Id, attrs: Vec<Attribute>) {
        let mut tree = self.tree.borrow_mut();
        for (name, value) in attrs.into_iter().map(convert) {
            if tree.attr(*target, &name).is_none() {
                tree.get_mut(*target).attrs.push((name, value));
            }
        }
    }

    /// Template content is kept as regular children, as in lxml.
    fn get_template_contents(&self, target: &Id) -> Id {
        *target
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::etree::TagSet;

    /// Everything but attribute order, which `Document` does not preserve.
    fn flatten(tree: &Tree) -> Vec<String> {
        tree.iter(tree.root(), TagSet::ALL)
            .map(|id| {
                let mut attrs: Vec<_> = tree.attrs(id).collect();
                attrs.sort_unstable();
                let depth = tree.ancestors(id).count();
                let (name, text, tail) = (
                    tree.name(id),
                    tree.text(id).map(|t| &**t),
                    tree.tail(id).map(|t| &**t),
                );
                format!("{depth} {name} {attrs:?} {text:?} {tail:?}")
            })
            .collect()
    }

    fn assert_matches_document(html: &str, label: &str) {
        let direct = flatten(&Tree::parse_with(html, true));
        let source = remove_invalid_xml(html);
        let converted = flatten(&Tree::from_document(&Document::parse(&source)));
        for (a, b) in direct.iter().zip(&converted) {
            assert_eq!(a, b, "{label}");
        }
        assert_eq!(direct.len(), converted.len(), "{label}");
    }

    #[test]
    fn misnested_markup_matches_document() {
        for html in [
            "",
            "text",
            "<p>1<b>2<p>3</b>4</p>5",
            "<table>x<tr>y<td>1</td>z</table>t",
            "<a>1<table><a>2</a></table>3</a>4",
            "<b>1<div>2</b>3<i>4</div>5</i>6",
            "a<!-- c -->b<template>t<p>u</p></template>v",
            "<html lang=de><body class=x>1<html id=y><body class=z id=w>2",
        ] {
            assert_matches_document(html, html);
        }
        let depth = MAX_TREE_DEPTH + 50;
        let deep = format!(
            "{}a{}",
            "<div>".repeat(depth),
            "b</div>c<i>d</i>".repeat(depth)
        );
        assert_matches_document(&deep, "deep");
    }

    #[test]
    fn attributes_keep_their_source_order() {
        let tree = Tree::parse("<p title=a id=b class=c>");
        let p = tree
            .iter(tree.root(), TagSet::of(&[Tag::P]))
            .next()
            .unwrap();
        let names: Vec<_> = tree.attrs(p).map(|(name, _)| name).collect();
        assert_eq!(names, ["title", "id", "class"]);
    }

    #[test]
    fn invalid_xml_characters_are_removed_from_the_source() {
        let html =
            "<p title='a&#1;b'>a\u{1}b&#x1F;c&#65535d&#0;&#11&#12;e&#10;f&#111;&#x1f4a9;\u{ffff}";
        let tree = Tree::parse(html);
        let p = tree
            .iter(tree.root(), TagSet::of(&[Tag::P]))
            .next()
            .unwrap();
        assert_eq!(tree.text_content(p), "abcde\nfo\u{1f4a9}");
        assert_eq!(tree.attr(p, "title"), Some("ab"));
    }

    #[test]
    fn noscript_content_is_parsed() {
        let tree = Tree::parse("<body><noscript><img src=x></noscript>");
        let images = tree.iter(tree.root(), TagSet::of(&[Tag::Img])).count();
        assert_eq!(images, 1);
    }

    #[test]
    fn noscript_does_not_end_the_head() {
        for content in [
            "<img src=x>",
            "<div>text<iframe></iframe></div>",
            "text<style>a{}</style><link rel=x>",
            "<br></br>",
            "<style>a{}</style>text",
        ] {
            let html = format!("<head><noscript>{content}</noscript><meta name=a></head><p>b");
            let tree = Tree::parse(&html);
            let meta = tree.find(tree.root(), Tag::Meta).unwrap();
            let parent = tree.parent(meta).unwrap();
            assert_eq!(tree.tag(parent), Tag::Head, "{content}");
        }
        // never closed
        let tree = Tree::parse("<head><noscript><img></head><body><p>text");
        assert!(tree.find(tree.root(), Tag::P).is_some());
    }
}
