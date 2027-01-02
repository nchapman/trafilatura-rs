//! Serialization of extracted trees: plain text like `xmltotxt` in Python
//! trafilatura 2.4.0, and HTML.

use std::borrow::Cow;

use tendril::StrTendril;

use super::processing::{
    separates_inline, INLINE_CARRIED, INLINE_CONSUMING, INLINE_FORMATTABLE, ORIGIN,
};
use super::text::{
    decode_mark, filled, has_visible, is_visible, remove_control_characters, unescape_complete,
    without_marks, Mark,
};
use crate::etree::{Id, Tag, TagSet, Tree};

const NEWLINE_TAGS: TagSet = TagSet::of(&[
    Tag::Graphic,
    Tag::Head,
    Tag::Lb,
    Tag::List,
    Tag::P,
    Tag::Quote,
    Tag::Row,
    Tag::Table,
]);
const SPECIAL_FORMATTING: TagSet = TagSet::of(&[
    Tag::Code,
    Tag::Del,
    Tag::Head,
    Tag::Ref,
    Tag::Item,
    Tag::Cell,
]);

// ---------------------------------------------------------------------------
// Plain text
// ---------------------------------------------------------------------------

/// Text of an extracted body. Links and images are written in Markdown.
pub(crate) fn to_text(tree: &Tree, body: Id) -> String {
    let mut writer = TextWriter {
        tree,
        out: String::new(),
        last: None,
    };
    writer.element(body, false, false);
    clean_lines(&writer.out)
}

/// Removes empty lines and unprintable characters.
fn clean_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in super::text::split_lines(text) {
        let line = if line.contains('&') {
            Cow::Owned(
                line.replace("&#13;", "\r")
                    .replace("&#10;", "\n")
                    .replace("&nbsp;", "\u{a0}"),
            )
        } else {
            Cow::Borrowed(line)
        };
        let line = remove_control_characters(&line);
        let has_joiner = || line.contains(['\u{200c}', '\u{200d}']);
        if line.is_empty() || (has_joiner() && !is_visible(&line)) {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out.trim().to_string()
}

fn plain(text: Option<&StrTendril>) -> Cow<'_, str> {
    let Some(text) = text else {
        return Cow::Borrowed("");
    };
    match without_marks(text) {
        Cow::Borrowed(text) => unescape_complete(text),
        Cow::Owned(text) => Cow::Owned(unescape_complete(&text).into_owned()),
    }
}

fn escape_cell(text: &str, in_cell: bool) -> Cow<'_, str> {
    if in_cell && text.contains(['|', '\n']) {
        Cow::Owned(text.replace('|', "\\|").replace('\n', " "))
    } else {
        Cow::Borrowed(text)
    }
}

/// Escapes square brackets outside of code spans.
fn escape_brackets(text: &str) -> Cow<'_, str> {
    if !text.contains(['[', ']']) {
        return Cow::Borrowed(text);
    }
    let run_length = |at: usize| text[at..].bytes().take_while(|&b| b == b'`').count();
    let mut out = String::with_capacity(text.len() + 2);
    let (mut position, mut previous) = (0, None);
    while let Some(c) = text[position..].chars().next() {
        let mut end = position + c.len_utf8();
        if c == '`' {
            let length = run_length(position);
            end = position + length;
            if previous != Some('\\') {
                let mut search = end;
                while let Some(found) = text[search..].find('`') {
                    let start = search + found;
                    let closing = run_length(start);
                    search = start + closing;
                    if closing == length {
                        end = search;
                        break;
                    }
                }
            }
        } else if matches!(c, '[' | ']') && previous != Some('\\') {
            out.push('\\');
        }
        out.push_str(&text[position..end]);
        previous = text[..end].chars().next_back();
        position = end;
    }
    Cow::Owned(out)
}

fn markdown_link(text: &str, url: Option<&str>) -> String {
    let text = escape_brackets(text);
    match url {
        None => format!("[{text}]"),
        Some(url) if url.contains([' ', '<', '>', '(', ')']) => {
            let url = url
                .replace('\\', "\\\\")
                .replace('<', "\\<")
                .replace('>', "\\>");
            format!("[{text}](<{url}>)")
        }
        Some(url) => format!("[{text}]({url})"),
    }
}

struct TextWriter<'a> {
    tree: &'a Tree,
    out: String,
    /// Last character written, `None` right after an empty piece.
    last: Option<char>,
}

impl TextWriter<'_> {
    fn push(&mut self, text: &str) {
        self.out.push_str(text);
        self.last = text.chars().next_back();
    }

    fn after_separator(&self) -> bool {
        matches!(self.last, None | Some(' ' | '\n' | '|'))
    }

    fn push_spaced(&mut self, text: &str) {
        let text = match text.strip_prefix(' ') {
            Some(rest) if self.after_separator() => rest,
            _ => text,
        };
        if !text.is_empty() {
            self.push(text);
        }
    }

    fn image(&self, id: Id) -> String {
        let attribute = |name| unescape_complete(self.tree.attr(id, name).unwrap_or(""));
        let alt = format!("{} {}", attribute("title"), attribute("alt"));
        let src = self.tree.attr(id, "src").unwrap_or("");
        format!("!{}", markdown_link(alt.trim(), Some(src)))
    }

    fn consumes_children(&self, id: Id) -> bool {
        INLINE_CONSUMING.contains(self.tree.tag(id)) && self.tree.has_children(id)
    }

    fn inline_text(&self, id: Id) -> String {
        let tree = self.tree;
        let mut text = plain(tree.text(id)).into_owned();
        for child in tree.children(id) {
            match tree.tag(child) {
                Tag::Graphic => text.push_str(&self.image(child)),
                Tag::Lb => text.push('\n'),
                tag if INLINE_FORMATTABLE.contains(tag) => text.push_str(&self.own_text(child)),
                _ => text.push_str(&plain(tree.text(child))),
            }
            text.push_str(&plain(tree.tail(child)));
        }
        text
    }

    /// Text an element is written with, besides children and tail.
    fn own_text(&self, id: Id) -> Cow<'_, str> {
        let tree = self.tree;
        let text = if self.consumes_children(id) {
            Cow::Owned(self.inline_text(id))
        } else {
            plain(tree.text(id))
        };
        match tree.tag(id) {
            Tag::Ref => {
                let label = text.trim();
                if label.is_empty() {
                    return text;
                }
                let target = tree.attr(id, "target").filter(|target| !target.is_empty());
                let link = markdown_link(label, target);
                Cow::Owned(text.replacen(label, &link, 1))
            }
            Tag::Cell => {
                let text = text.trim();
                let separator = if !text.is_empty() && tree.has_children(id) {
                    " "
                } else {
                    ""
                };
                Cow::Owned(format!("{text}{separator}"))
            }
            _ => text,
        }
    }

    fn list_marker(&self, item: Id) -> String {
        let tree = self.tree;
        let indent = match tree.ancestors(item).find(|&a| tree.tag(a) == Tag::Item) {
            Some(outer) => self.list_marker(outer).len(),
            None => {
                let lists = tree.ancestors(item).filter(|&a| tree.tag(a) == Tag::List);
                2 * lists.count().saturating_sub(1)
            }
        };
        let in_description_list = tree
            .parent(item)
            .is_some_and(|list| tree.attr(list, "rend") == Some("dl"));
        let is_definition = in_description_list
            && tree
                .attr(item, "rend")
                .is_some_and(|rend| rend.starts_with("dd-"));
        let marker = if is_definition { "  " } else { "- " };
        format!("{}{marker}", " ".repeat(indent))
    }

    /// Whether an item has content of its own before any nested list.
    fn needs_marker(&self, item: Id) -> bool {
        let tree = self.tree;
        if has_visible(tree.text(item)) {
            return true;
        }
        tree.children(item)
            .take_while(|&child| tree.tag(child) != Tag::List)
            .any(|child| {
                tree.texts(child).any(|text| is_visible(text))
                    || has_visible(tree.tail(child))
                    || tree.find(child, Tag::Graphic).is_some()
                    || tree.tag(child) == Tag::Graphic
            })
    }

    /// Whether nothing in the enclosing item is written before the element.
    fn opens_item(&self, mut id: Id) -> bool {
        let tree = self.tree;
        while tree.tag(id) != Tag::Item {
            match tree.parent(id) {
                Some(parent) if tree.prev(id).is_none() && !has_visible(tree.text(parent)) => {
                    id = parent;
                }
                _ => return false,
            }
        }
        true
    }

    /// Whether the element is the last content of its enclosing item or cell.
    fn closes(&self, id: Id, container: Tag) -> bool {
        let tree = self.tree;
        if tree.tag(id) == container {
            return !tree.has_children(id);
        }
        tree.next(id)
            .is_none_or(|next| container == Tag::Item && tree.tag(next) == Tag::Item)
    }

    fn element(&mut self, id: Id, in_cell: bool, in_item: bool) {
        let tree = self.tree;
        let tag = tree.tag(id);
        let in_cell = in_cell || tag == Tag::Cell;
        let in_item = in_item || tag == Tag::Item;
        if tag == Tag::Cell && tree.prev(id).is_none() {
            self.push("| ");
        }
        let is_line = NEWLINE_TAGS.contains(tag);
        let first = tree.first_child(id);
        let text_filled = filled(tree.text(id));
        if is_line && !in_cell && !in_item && !self.after_separator() {
            self.push("\n");
        } else if matches!(tag, Tag::Head | Tag::P | Tag::Quote | Tag::Table)
            && !self.after_separator()
            && !self.last.is_some_and(char::is_whitespace)
            && (text_filled || first.is_none_or(|first| tree.tag(first) != Tag::Lb))
        {
            self.push(" ");
        }

        let consumes_children = self.consumes_children(id);
        let is_inline = text_filled || consumes_children;
        if tag == Tag::Item && !in_cell && self.needs_marker(id) {
            self.push(&self.list_marker(id));
        }
        if is_inline && (tag != Tag::Item || has_visible(tree.text(id))) {
            let text = self.own_text(id).into_owned();
            self.push(&escape_cell(&text, in_cell));
        }
        if tag == Tag::List && in_item && !matches!(self.last, None | Some('\n')) {
            self.push("\n");
        }
        if !consumes_children {
            for child in tree.children(id) {
                self.element(child, in_cell, in_item);
            }
        }

        if !is_inline {
            if tag == Tag::Graphic {
                let image = self.image(id);
                self.push(&escape_cell(&image, in_cell));
                if filled(tree.tail(id)) {
                    let tail = format!(" {}", plain(tree.tail(id)).trim());
                    self.push(&escape_cell(&tail, in_cell));
                }
            } else if tag == Tag::Row {
                let cells = || {
                    tree.children(id)
                        .filter(|&cell| tree.tag(cell) == Tag::Cell)
                };
                if cells().any(|cell| tree.attr(cell, "role") == Some("head")) {
                    self.push(&format!("\n|{}\n", "---|".repeat(cells().count())));
                }
            } else if is_line {
                if !in_cell && !(tag == Tag::Lb && in_item && self.opens_item(id)) {
                    self.push("\n");
                }
            } else if !matches!(tag, Tag::Cell | Tag::Item) {
                if in_cell || has_visible(tree.tail(id)) {
                    self.tail(id, in_cell, in_item);
                }
                return;
            }
        }

        let last_in_item = in_item && self.closes(id, Tag::Item);
        let last_in_cell = in_cell && self.closes(id, Tag::Cell);
        if is_line && !in_cell && !in_item {
            self.push("\n");
        } else if tag == Tag::Cell {
            self.push(" | ");
        } else if (matches!(tag, Tag::Head | Tag::Item) && in_cell && !last_in_cell)
            || (!SPECIAL_FORMATTING.contains(tag) && !last_in_item && !last_in_cell)
        {
            self.push_spaced(" ");
        }
        if tag != Tag::Graphic {
            self.tail(id, in_cell, in_item);
        }
        if last_in_item && !in_cell {
            self.push("\n");
        }
    }

    fn tail(&mut self, id: Id, in_cell: bool, in_item: bool) {
        let tree = self.tree;
        let (tag, tail) = (tree.tag(id), plain(tree.tail(id)));
        if tail.is_empty() {
            return;
        }
        if in_cell || in_item || tag == Tag::List {
            let content = tail.trim();
            let mut text = String::with_capacity(tail.len() + 2);
            // blocks lost their separators during the extraction
            let is_separated =
                tail.starts_with(char::is_whitespace) || !INLINE_FORMATTABLE.contains(tag);
            if !content.is_empty() && is_separated {
                text.push(' ');
            }
            text.push_str(content);
            let before_inline = tree
                .next(id)
                .is_some_and(|next| INLINE_CARRIED.contains(tree.tag(next)));
            if before_inline && tail.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            self.push_spaced(&escape_cell(&text, in_cell));
        } else if NEWLINE_TAGS.contains(tag) {
            self.push(tail.trim_start());
        } else {
            self.push(&tail);
        }
    }
}

// ---------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------

/// Removes elements without text, except images, cells that keep a table in
/// shape, and line breaks between inline content.
fn remove_empty_elements(tree: &mut Tree, body: Id) {
    let elements: Vec<Id> = tree.descendants(body, TagSet::ALL).collect();
    for &id in elements.iter().rev() {
        let Some(parent) = tree.parent(id) else {
            continue;
        };
        let (tag, parent_tag) = (tree.tag(id), tree.tag(parent));
        if tree.has_children(id)
            || has_visible(tree.text(id))
            || has_visible(tree.tail(id))
            || tag == Tag::Graphic
            || parent_tag == Tag::Code
            || separates_inline(tree, id)
            || (tag == Tag::Cell && tree.texts(parent).any(|text| is_visible(text)))
        {
            continue;
        }
        // what is left may close some formatting
        let keep_tail = !filled(tree.tail(id));
        tree.delete(id, keep_tail);
    }
}

/// HTML of an extracted body, without the body element itself.
pub(crate) fn to_html(tree: &mut Tree, body: Id) -> String {
    remove_empty_elements(tree, body);
    let mut writer = HtmlWriter {
        tree,
        out: String::new(),
        active: Vec::new(),
        open: Vec::new(),
        base: 0,
    };
    writer.content(body);
    writer.close_to(0);
    writer.out
}

fn escape_into(out: &mut String, text: &str, in_attribute: bool) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '<' if !in_attribute => out.push_str("&lt;"),
            '>' if !in_attribute => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

struct HtmlWriter<'a> {
    tree: &'a Tree,
    out: String,
    /// Formatting in effect according to the marks read so far.
    active: Vec<Tag>,
    /// Formatting tags written and not closed yet.
    open: Vec<Tag>,
    /// How many of them were opened outside of the current element.
    base: usize,
}

impl HtmlWriter<'_> {
    fn close_to(&mut self, count: usize) {
        while self.open.len() > count {
            if let Some(tag) = self.open.pop() {
                self.out.push_str("</");
                self.out.push_str(tag.name());
                self.out.push('>');
            }
        }
    }

    /// Closes formatting no longer in effect.
    fn close_inactive(&mut self) {
        let mut wanted = self
            .active
            .iter()
            .enumerate()
            .filter_map(|(i, tag)| (!self.active[..i].contains(tag)).then_some(*tag));
        let common = self
            .open
            .iter()
            .take_while(|&&tag| wanted.next() == Some(tag))
            .count();
        self.close_to(common.max(self.base));
    }

    fn open_active(&mut self) {
        for i in 0..self.active.len() {
            let tag = self.active[i];
            if !self.open.contains(&tag) {
                self.out.push('<');
                self.out.push_str(tag.name());
                self.out.push('>');
                self.open.push(tag);
            }
        }
    }

    fn text(&mut self, text: Option<&StrTendril>) {
        let Some(text) = text else {
            return;
        };
        let mut rest = &**text;
        while !rest.is_empty() {
            let end = rest.find(|c| decode_mark(c).is_some());
            let (run, after) = rest.split_at(end.unwrap_or(rest.len()));
            self.run(run);
            let mut chars = after.chars();
            match chars.next().and_then(decode_mark) {
                Some(Mark::Start(tag)) => self.active.push(tag),
                Some(Mark::End(tag)) => {
                    if let Some(index) = self.active.iter().rposition(|&t| t == tag) {
                        self.active.remove(index);
                    }
                }
                None => {}
            }
            rest = chars.as_str();
        }
    }

    /// Text without marks. Space at its start stays outside of new tags.
    fn run(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.close_inactive();
        let content = text.trim_start();
        escape_into(&mut self.out, &text[..text.len() - content.len()], false);
        if !content.is_empty() {
            self.open_active();
            escape_into(&mut self.out, content, false);
        }
    }

    fn content(&mut self, id: Id) {
        self.text(self.tree.text(id));
        for child in self.tree.children(id) {
            self.element(child);
            self.text(self.tree.tail(child));
        }
    }

    fn start(&mut self, name: &str, attributes: &[(&str, &str)]) {
        self.out.push('<');
        self.out.push_str(name);
        for (name, value) in attributes {
            self.out.push(' ');
            self.out.push_str(name);
            self.out.push_str("=\"");
            escape_into(&mut self.out, value, true);
            self.out.push('"');
        }
        self.out.push('>');
    }

    fn end(&mut self, name: &str) {
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push('>');
    }

    fn element(&mut self, id: Id) {
        let tree = self.tree;
        let tag = tree.tag(id);
        let rend = tree.attr(id, "rend").unwrap_or("");
        let is_block = tag == Tag::Code && tree.attr(id, ORIGIN).is_some();
        if INLINE_FORMATTABLE.contains(tag) && !is_block {
            self.inline(id);
            return;
        }
        self.close_inactive();
        match tag {
            Tag::Lb => {
                self.start("br", &[]);
                // not void in the tree if it was filled by the extraction
                self.content(id);
                return;
            }
            Tag::Graphic => {
                let attributes: Vec<(&str, &str)> = ["src", "alt", "title"]
                    .into_iter()
                    .filter_map(|name| tree.attr(id, name).map(|value| (name, value)))
                    .collect();
                self.start("img", &attributes);
                return;
            }
            _ => {}
        }
        let name = match tag {
            Tag::List if matches!(rend, "ol" | "dl") => rend,
            Tag::List => "ul",
            Tag::Item => match rend.split('-').next() {
                Some(name @ ("dd" | "dt"))
                    if tree
                        .parent(id)
                        .is_some_and(|list| tree.attr(list, "rend") == Some("dl")) =>
                {
                    name
                }
                _ => "li",
            },
            Tag::Head if matches!(rend, "h1" | "h2" | "h3" | "h4" | "h5" | "h6") => rend,
            Tag::Head => "h2",
            Tag::Quote if rend == "pre" => "pre",
            Tag::Quote => "blockquote",
            Tag::Code => "pre",
            Tag::Row => "tr",
            Tag::Cell if tree.attr(id, "role") == Some("head") => "th",
            Tag::Cell => "td",
            _ => tree.name(id),
        };

        // formatting does not span blocks, it is opened again inside
        self.close_to(0);
        let outer = (self.active.clone(), std::mem::take(&mut self.base));
        self.start(name, &[]);
        if is_block {
            // often a code element in a preformatted one, both are converted
            let id = self.only_code_child(id).unwrap_or(id);
            self.start_code(tree.attr(id, "rend").unwrap_or(rend));
            self.content(id);
            self.close_to(0);
            self.end("code");
        } else {
            self.content(id);
            self.close_to(0);
        }
        self.end(name);
        (self.active, self.base) = outer;
    }

    fn only_code_child(&self, id: Id) -> Option<Id> {
        let tree = self.tree;
        let child = tree.first_child(id)?;
        let is_alone = tree.tag(child) == Tag::Code
            && tree.next(child).is_none()
            && !has_visible(tree.text(id))
            && !has_visible(tree.tail(child));
        is_alone.then_some(child)
    }

    fn start_code(&mut self, language: &str) {
        if language.is_empty() {
            self.start("code", &[]);
        } else {
            self.start("code", &[("class", &format!("language-{language}"))]);
        }
    }

    fn inline(&mut self, id: Id) {
        let tree = self.tree;
        self.close_inactive();
        if tree.texts(id).any(|text| is_visible(text)) {
            self.open_active();
        }
        let name = match tree.tag(id) {
            Tag::Ref => {
                let target = tree.attr(id, "target").map(|target| ("href", target));
                self.start("a", target.as_slice());
                "a"
            }
            Tag::Code => {
                self.start_code(tree.attr(id, "rend").unwrap_or(""));
                "code"
            }
            _ => {
                self.start("del", &[]);
                "del"
            }
        };
        let base = std::mem::replace(&mut self.base, self.open.len());
        self.content(id);
        self.close_to(self.base);
        self.base = base;
        self.end(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extraction::text::{end_mark, start_mark};

    fn bold(text: &str) -> String {
        format!("{}{text}{}", start_mark(Tag::B), end_mark(Tag::B))
    }

    fn paragraph(text: &str) -> (Tree, Id) {
        let mut tree = Tree::new(Tag::Body);
        let root = tree.root();
        let p = tree.sub_element(root, Tag::P);
        tree.set_text(p, Some(text.into()));
        (tree, p)
    }

    #[test]
    fn marks_become_tags_in_html_only() {
        let (mut tree, _) = paragraph(&format!("a {} < c", bold("b")));
        let root = tree.root();
        assert_eq!(to_text(&tree, root), "a b < c");
        assert_eq!(to_html(&mut tree, root), "<p>a <b>b</b> &lt; c</p>");
    }

    #[test]
    fn formatting_wraps_inline_elements_but_not_blocks() {
        let (mut tree, p) = paragraph(&format!("{}x", start_mark(Tag::B)));
        let root = tree.root();
        let link = tree.sub_element(p, Tag::Ref);
        tree.set_attr(link, "target", "/?a&b");
        tree.set_text(link, Some("y".into()));
        let end = end_mark(Tag::B).to_string();
        tree.set_tail(link, Some(format!("{end}z").as_str().into()));
        assert_eq!(to_text(&tree, root), "x[y](/?a&b)z");
        assert_eq!(
            to_html(&mut tree, root),
            "<p><b>x<a href=\"/?a&amp;b\">y</a></b>z</p>"
        );
    }

    #[test]
    fn unclosed_formatting_ends_with_its_block() {
        let (mut tree, _) = paragraph(&format!("{}x", start_mark(Tag::I)));
        let root = tree.root();
        let next = tree.sub_element(root, Tag::P);
        tree.set_text(next, Some("y".into()));
        assert_eq!(to_html(&mut tree, root), "<p><i>x</i></p><p>y</p>");
    }

    #[test]
    fn link_text_brackets_are_escaped_outside_code() {
        assert_eq!(
            markdown_link("a [b] `[c]`", Some("u")),
            "[a \\[b\\] `[c]`](u)"
        );
        assert_eq!(markdown_link("\\[x", Some("a b")), "[\\[x](<a b>)");
    }
}
