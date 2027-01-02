//! Element tree with the semantics of Python's lxml, which the extraction
//! code ported from Python trafilatura relies on.
//!
//! Text is stored on elements as `text` (before the first child) and `tail`
//! (after the end tag), and a tail travels with its element. Detached
//! elements stay valid. Strings are reference-counted, so copies are cheap.

mod parse;

use ego_tree::iter::Edge;
use scraper::Node as HtmlNode;
use tendril::StrTendril;

use crate::dom::Document;
#[cfg(test)]
use crate::dom::MAX_TREE_DEPTH;

macro_rules! tags {
    ($($variant:ident = $name:literal,)*) => {
        /// Element name; names without a variant are `Other`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[repr(u8)]
        pub(crate) enum Tag { $($variant,)* Other }

        impl Tag {
            pub(crate) fn from_name(name: &str) -> Tag {
                match name { $($name => Tag::$variant,)* _ => Tag::Other }
            }

            pub(crate) fn name(self) -> &'static str {
                match self { $(Tag::$variant => $name,)* Tag::Other => "" }
            }
        }
    };
}

tags! {
    // produced by the extraction itself
    Cell = "cell", Done = "done", Graphic = "graphic", Hi = "hi", Item = "item", Lb = "lb",
    List = "list", Quote = "quote", Ref = "ref", Row = "row",
    // HTML
    A = "a", Abbr = "abbr", Acronym = "acronym", Address = "address", Applet = "applet",
    Area = "area", Article = "article", Aside = "aside", Audio = "audio", Author = "author",
    B = "b", Base = "base", Bdi = "bdi", Bdo = "bdo", Big = "big", Blink = "blink",
    Blockquote = "blockquote", Body = "body", Br = "br", Button = "button", Canvas = "canvas",
    Caption = "caption", Center = "center", Cite = "cite", Code = "code", Col = "col",
    Colgroup = "colgroup", Data = "data", Datalist = "datalist", Dd = "dd", Del = "del",
    Details = "details", Dfn = "dfn", Dialog = "dialog", Dir = "dir", Div = "div", Dl = "dl",
    Dt = "dt", Em = "em", Embed = "embed", Fencedframe = "fencedframe", Fieldset = "fieldset",
    Figcaption = "figcaption", Figure = "figure", Font = "font", Footer = "footer", Form = "form",
    Frame = "frame", Frameset = "frameset", H1 = "h1", H2 = "h2", H3 = "h3", H4 = "h4", H5 = "h5",
    H6 = "h6", Head = "head", Header = "header", Hgroup = "hgroup", Hr = "hr", Html = "html",
    I = "i", Iframe = "iframe", Img = "img", Input = "input", Ins = "ins", Kbd = "kbd",
    Label = "label", Legend = "legend", Li = "li", Link = "link", Main = "main", Map = "map",
    Mark = "mark", Marquee = "marquee", Math = "math", Menu = "menu", Menuitem = "menuitem",
    Meta = "meta", Nav = "nav", Nobr = "nobr", Noembed = "noembed", Noframes = "noframes",
    Noindex = "noindex", Noscript = "noscript", Object = "object", Ol = "ol", Optgroup = "optgroup",
    Option = "option", Output = "output", P = "p", Param = "param", Picture = "picture",
    Pre = "pre", Progress = "progress", Q = "q", Rp = "rp", Rt = "rt", Rtc = "rtc", Ruby = "ruby",
    S = "s", Samp = "samp", Script = "script", Section = "section", Select = "select",
    Small = "small", Source = "source", Span = "span", Strike = "strike", Strong = "strong",
    Style = "style", Sub = "sub", Summary = "summary", Sup = "sup", Svg = "svg", Table = "table",
    Tbody = "tbody", Td = "td", Template = "template", Textarea = "textarea", Tfoot = "tfoot",
    Th = "th", Thead = "thead", Time = "time", Title = "title", Tr = "tr", Track = "track",
    Tt = "tt", U = "u", Ul = "ul", Use = "use", Var = "var", Video = "video", Wbr = "wbr",
}

/// A set of tags, tested with one bit lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TagSet([u64; 4]);

impl TagSet {
    pub(crate) const ALL: TagSet = TagSet([u64::MAX; 4]);

    pub(crate) const fn of(tags: &[Tag]) -> TagSet {
        let mut bits = [0; 4];
        let mut i = 0;
        while i < tags.len() {
            bits[tags[i] as usize / 64] |= 1 << (tags[i] as usize % 64);
            i += 1;
        }
        TagSet(bits)
    }

    pub(crate) const fn contains(&self, tag: Tag) -> bool {
        self.0[tag as usize / 64] & (1 << (tag as usize % 64)) != 0
    }

    pub(crate) const fn union(self, other: TagSet) -> TagSet {
        let (a, b) = (self.0, other.0);
        TagSet([a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]])
    }

    pub(crate) const fn without(self, other: TagSet) -> TagSet {
        let (a, b) = (self.0, other.0);
        TagSet([a[0] & !b[0], a[1] & !b[1], a[2] & !b[2], a[3] & !b[3]])
    }
}

/// Handle to an element of a [`Tree`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Id(u32);

#[derive(Debug, Clone)]
struct Element {
    tag: Tag,
    /// Name of a `Tag::Other` element.
    other: Option<StrTendril>,
    attrs: Vec<(StrTendril, StrTendril)>,
    text: Option<StrTendril>,
    tail: Option<StrTendril>,
    parent: Option<Id>,
    prev: Option<Id>,
    next: Option<Id>,
    first: Option<Id>,
    last: Option<Id>,
}

impl Element {
    fn new(tag: Tag) -> Element {
        Element {
            tag,
            other: None,
            attrs: Vec::new(),
            text: None,
            tail: None,
            parent: None,
            prev: None,
            next: None,
            first: None,
            last: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Tree {
    nodes: Vec<Element>,
    root: Id,
}

/// Characters XML cannot hold, which Python removes before parsing.
fn is_invalid_xml(c: char) -> bool {
    matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
}

fn clean(text: &StrTendril) -> StrTendril {
    if text.contains(is_invalid_xml) {
        text.chars().filter(|&c| !is_invalid_xml(c)).collect()
    } else {
        text.clone()
    }
}

fn push_opt(target: &mut Option<StrTendril>, text: Option<StrTendril>) {
    match (target.as_mut(), text) {
        (Some(target), Some(text)) => target.push_tendril(&text),
        (None, Some(text)) => *target = Some(text),
        (_, None) => {}
    }
}

// Construction and copies
impl Tree {
    /// A tree holding a single root element.
    pub(crate) fn new(root: Tag) -> Tree {
        Tree {
            nodes: vec![Element::new(root)],
            root: Id(0),
        }
    }

    /// Converts a parsed page. Comments are dropped and the text around them
    /// joined. Elements nested deeper than `MAX_TREE_DEPTH` are attached at
    /// that depth, so recursion over the tree is safe.
    pub(crate) fn from_document(doc: &Document) -> Tree {
        let mut tree = Tree::new(Tag::Html);
        tree.nodes.reserve(doc.tree.values().len());
        let mut open: Vec<Id> = Vec::new();
        for edge in doc.tree.root().traverse() {
            match edge {
                Edge::Open(node) => match node.value() {
                    HtmlNode::Element(e) => {
                        let id = if open.is_empty() {
                            tree.root
                        } else {
                            let id = tree.element(Tag::Other);
                            let parent = open[open.len() - 1];
                            tree.append(parent, id);
                            id
                        };
                        tree.set_name(id, e.name.local.as_ref());
                        tree.nodes[id.0 as usize].attrs = e
                            .attrs
                            .iter()
                            .map(|(k, v)| (StrTendril::from(k.local.as_ref()), clean(v)))
                            .collect();
                        open.push(id);
                    }
                    HtmlNode::Text(t) => {
                        let parent = open.last().copied();
                        if let Some(parent) = parent {
                            tree.append_text(parent, Some(clean(&t.text)));
                        }
                    }
                    _ => {}
                },
                Edge::Close(node) => {
                    if node.value().is_element() {
                        open.pop();
                    }
                }
            }
        }
        tree.cap_depth();
        tree
    }

    /// New detached element.
    pub(crate) fn element(&mut self, tag: Tag) -> Id {
        let id = Id(u32::try_from(self.nodes.len()).expect("fewer than 2^32 elements"));
        self.nodes.push(Element::new(tag));
        id
    }

    pub(crate) fn sub_element(&mut self, parent: Id, tag: Tag) -> Id {
        let id = self.element(tag);
        self.append(parent, id);
        id
    }

    /// Detached copy of a subtree, including its tail like `copy.deepcopy`.
    pub(crate) fn deep_copy(&mut self, id: Id) -> Id {
        self.copy_with(id, |tree, source| tree.nodes[source.0 as usize].clone())
    }

    /// Detached copy of a subtree of another tree, including its tail.
    pub(crate) fn import(&mut self, other: &Tree, id: Id) -> Id {
        self.copy_with(id, |_, source| other.nodes[source.0 as usize].clone())
    }

    /// Detached copy of an element of another tree, without text and children.
    pub(crate) fn copy_element(&mut self, other: &Tree, id: Id) -> Id {
        let source = other.get(id);
        let copy = self.element(source.tag);
        let element = self.get_mut(copy);
        element.other.clone_from(&source.other);
        element.attrs.clone_from(&source.attrs);
        copy
    }

    fn copy_with(&mut self, top: Id, get: impl Fn(&Tree, Id) -> Element) -> Id {
        let mut copied_top = None;
        let mut pending = vec![(top, None)];
        while let Some((source, parent)) = pending.pop() {
            let mut element = get(self, source);
            let (next, first) = (element.next, element.first);
            (element.parent, element.prev, element.next) = (None, None, None);
            (element.first, element.last) = (None, None);
            let id = self.element(element.tag);
            self.nodes[id.0 as usize] = element;
            match parent {
                Some(parent) => {
                    self.append(parent, id);
                    pending.extend(next.map(|next| (next, Some(parent))));
                }
                None => copied_top = Some(id),
            }
            pending.extend(first.map(|first| (first, Some(id))));
        }
        copied_top.expect("top is always copied")
    }
}

// Properties
impl Tree {
    fn get(&self, id: Id) -> &Element {
        &self.nodes[id.0 as usize]
    }

    fn get_mut(&mut self, id: Id) -> &mut Element {
        &mut self.nodes[id.0 as usize]
    }

    pub(crate) fn root(&self) -> Id {
        self.root
    }

    pub(crate) fn tag(&self, id: Id) -> Tag {
        self.get(id).tag
    }

    pub(crate) fn set_tag(&mut self, id: Id, tag: Tag) {
        let element = self.get_mut(id);
        element.tag = tag;
        element.other = None;
    }

    pub(crate) fn name(&self, id: Id) -> &str {
        let element = self.get(id);
        element.other.as_deref().unwrap_or(element.tag.name())
    }

    fn set_name(&mut self, id: Id, name: &str) {
        let tag = Tag::from_name(name);
        let element = self.get_mut(id);
        element.tag = tag;
        element.other = (tag == Tag::Other).then(|| StrTendril::from(name));
    }

    pub(crate) fn text(&self, id: Id) -> Option<&StrTendril> {
        self.get(id).text.as_ref()
    }

    pub(crate) fn tail(&self, id: Id) -> Option<&StrTendril> {
        self.get(id).tail.as_ref()
    }

    pub(crate) fn set_text(&mut self, id: Id, text: Option<StrTendril>) {
        self.get_mut(id).text = text;
    }

    pub(crate) fn set_tail(&mut self, id: Id, tail: Option<StrTendril>) {
        self.get_mut(id).tail = tail;
    }

    /// Adds text at the end of an element's content.
    pub(crate) fn append_text(&mut self, parent: Id, text: Option<StrTendril>) {
        match self.get(parent).last {
            Some(last) => push_opt(&mut self.get_mut(last).tail, text),
            None => push_opt(&mut self.get_mut(parent).text, text),
        }
    }

    pub(crate) fn attr(&self, id: Id, name: &str) -> Option<&str> {
        let attrs = &self.get(id).attrs;
        attrs.iter().find(|(k, _)| &**k == name).map(|(_, v)| &**v)
    }

    /// Attributes in source order if the tree comes from [`Tree::parse`].
    pub(crate) fn attrs(&self, id: Id) -> impl Iterator<Item = (&str, &str)> {
        self.get(id).attrs.iter().map(|(k, v)| (&**k, &**v))
    }

    pub(crate) fn set_attr(&mut self, id: Id, name: &str, value: &str) {
        let attrs = &mut self.get_mut(id).attrs;
        match attrs.iter_mut().find(|(k, _)| &**k == name) {
            Some((_, old)) => *old = value.into(),
            None => attrs.push((name.into(), value.into())),
        }
    }

    pub(crate) fn remove_attr(&mut self, id: Id, name: &str) {
        self.get_mut(id).attrs.retain(|(k, _)| &**k != name);
    }

    pub(crate) fn clear_attrs(&mut self, id: Id) {
        self.get_mut(id).attrs.clear();
    }
}

// Navigation
impl Tree {
    pub(crate) fn parent(&self, id: Id) -> Option<Id> {
        self.get(id).parent
    }

    pub(crate) fn prev(&self, id: Id) -> Option<Id> {
        self.get(id).prev
    }

    pub(crate) fn next(&self, id: Id) -> Option<Id> {
        self.get(id).next
    }

    pub(crate) fn first_child(&self, id: Id) -> Option<Id> {
        self.get(id).first
    }

    pub(crate) fn last_child(&self, id: Id) -> Option<Id> {
        self.get(id).last
    }

    /// First descendant with the tag.
    pub(crate) fn find(&self, top: Id, tag: Tag) -> Option<Id> {
        self.descendants(top, TagSet::of(&[tag])).next()
    }

    /// Topmost ancestor, or the element itself if it has no parent.
    pub(crate) fn top(&self, id: Id) -> Id {
        self.ancestors(id).last().unwrap_or(id)
    }

    pub(crate) fn child_count(&self, id: Id) -> usize {
        self.children(id).count()
    }

    pub(crate) fn has_children(&self, id: Id) -> bool {
        self.get(id).first.is_some()
    }

    pub(crate) fn children(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(self.get(id).first, |&child| self.get(child).next)
    }

    pub(crate) fn ancestors(&self, id: Id) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(self.get(id).parent, |&node| self.get(node).parent)
    }

    /// Next element in document order, without leaving the subtree of `top`.
    fn following(&self, top: Id, id: Id) -> Option<Id> {
        if let Some(first) = self.get(id).first {
            return Some(first);
        }
        let mut node = id;
        while node != top {
            if let Some(next) = self.get(node).next {
                return Some(next);
            }
            node = self.get(node).parent?;
        }
        None
    }

    /// Next element in document order that is not a descendant.
    pub(crate) fn after(&self, id: Id) -> Option<Id> {
        std::iter::once(id)
            .chain(self.ancestors(id))
            .find_map(|node| self.next(node))
    }

    /// The element and its descendants with one of the tags, in document order.
    pub(crate) fn iter(&self, top: Id, tags: TagSet) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(Some(top), move |&id| self.following(top, id))
            .filter(move |&id| tags.contains(self.tag(id)))
    }

    /// Like [`Tree::iter`] without the element itself.
    pub(crate) fn descendants(&self, top: Id, tags: TagSet) -> impl Iterator<Item = Id> + '_ {
        std::iter::successors(self.get(top).first, move |&id| self.following(top, id))
            .filter(move |&id| tags.contains(self.tag(id)))
    }

    /// [`Tree::iter`] for loops that change the tree.
    pub(crate) fn walk(&self, top: Id, tags: TagSet) -> Walk {
        let mut walk = Walk {
            top,
            tags,
            upcoming: Some(top),
        };
        walk.skip_to_match(self);
        walk
    }

    /// [`Tree::descendants`] for loops that change the tree.
    pub(crate) fn walk_descendants(&self, top: Id, tags: TagSet) -> Walk {
        let mut walk = Walk {
            top,
            tags,
            upcoming: self.get(top).first,
        };
        walk.skip_to_match(self);
        walk
    }

    /// Text chunks of a subtree in document order, without its tail.
    pub(crate) fn texts(&self, top: Id) -> impl Iterator<Item = &StrTendril> {
        let mut state = Some((top, true));
        std::iter::from_fn(move || {
            while let Some((id, opening)) = state {
                let element = self.get(id);
                let chunk = if opening {
                    state = Some(element.first.map_or((id, false), |first| (first, true)));
                    &element.text
                } else if id == top {
                    state = None;
                    &None
                } else {
                    state = match element.next {
                        Some(next) => Some((next, true)),
                        None => element.parent.map(|parent| (parent, false)),
                    };
                    &element.tail
                };
                if chunk.is_some() {
                    return chunk.as_ref();
                }
            }
            None
        })
    }

    /// All text of a subtree, without its tail.
    pub(crate) fn text_content(&self, id: Id) -> String {
        self.texts(id).map(|chunk| &**chunk).collect()
    }
}

/// Iterator that tolerates changes to the tree the way lxml's does: the next
/// element is looked up before the current one is handed out, so it is
/// returned even if the loop body renames or moves it.
pub(crate) struct Walk {
    top: Id,
    tags: TagSet,
    upcoming: Option<Id>,
}

impl Walk {
    pub(crate) fn next(&mut self, tree: &Tree) -> Option<Id> {
        let current = self.upcoming?;
        self.upcoming = tree.following(self.top, current);
        self.skip_to_match(tree);
        Some(current)
    }

    fn skip_to_match(&mut self, tree: &Tree) {
        while let Some(id) = self.upcoming {
            if self.tags.contains(tree.tag(id)) {
                break;
            }
            self.upcoming = tree.following(self.top, id);
        }
    }
}

// Changes to the structure
impl Tree {
    /// Detaches an element together with its tail.
    pub(crate) fn detach(&mut self, id: Id) {
        let (parent, prev, next) = {
            let element = self.get_mut(id);
            (
                element.parent.take(),
                element.prev.take(),
                element.next.take(),
            )
        };
        match (prev, parent) {
            (Some(prev), _) => self.get_mut(prev).next = next,
            (None, Some(parent)) => self.get_mut(parent).first = next,
            (None, None) => {}
        }
        match (next, parent) {
            (Some(next), _) => self.get_mut(next).prev = prev,
            (None, Some(parent)) => self.get_mut(parent).last = prev,
            (None, None) => {}
        }
    }

    /// Moves an element and its tail to the end of `parent`.
    pub(crate) fn append(&mut self, parent: Id, id: Id) {
        self.detach(id);
        let last = self.get_mut(parent).last.replace(id);
        match last {
            Some(last) => self.get_mut(last).next = Some(id),
            None => self.get_mut(parent).first = Some(id),
        }
        let element = self.get_mut(id);
        (element.parent, element.prev) = (Some(parent), last);
    }

    /// Moves an element and its tail in front of `sibling`.
    pub(crate) fn insert_before(&mut self, sibling: Id, id: Id) {
        if sibling == id {
            return;
        }
        self.detach(id);
        let (parent, prev) = (self.get(sibling).parent, self.get(sibling).prev);
        match (prev, parent) {
            (Some(prev), _) => self.get_mut(prev).next = Some(id),
            (None, Some(parent)) => self.get_mut(parent).first = Some(id),
            (None, None) => {}
        }
        self.get_mut(sibling).prev = Some(id);
        let element = self.get_mut(id);
        (element.parent, element.prev, element.next) = (parent, prev, Some(sibling));
    }

    /// Moves an element and its tail right behind `sibling`.
    pub(crate) fn insert_after(&mut self, sibling: Id, id: Id) {
        match (self.next(sibling), self.parent(sibling)) {
            (Some(next), _) => self.insert_before(next, id),
            (None, Some(parent)) => self.append(parent, id),
            (None, None) => {}
        }
    }

    /// Moves an element and its tail to the start of `parent`'s children.
    pub(crate) fn insert_first(&mut self, parent: Id, id: Id) {
        match self.first_child(parent) {
            Some(first) => self.insert_before(first, id),
            None => self.append(parent, id),
        }
    }

    /// Removes an element and its content. Its tail joins the preceding text
    /// or is removed as well.
    pub(crate) fn delete(&mut self, id: Id, keep_tail: bool) {
        let Some(parent) = self.parent(id) else {
            return;
        };
        if keep_tail {
            let tail = self.get(id).tail.clone();
            self.push_text_before(parent, self.prev(id), tail);
        }
        self.detach(id);
    }

    fn push_text_before(&mut self, parent: Id, prev: Option<Id>, text: Option<StrTendril>) {
        match prev {
            Some(prev) => push_opt(&mut self.get_mut(prev).tail, text),
            None => push_opt(&mut self.get_mut(parent).text, text),
        }
    }

    /// Replaces an element with its content.
    pub(crate) fn unwrap(&mut self, id: Id) {
        let Some(parent) = self.parent(id) else {
            return;
        };
        let element = self.get_mut(id);
        let (text, tail) = (element.text.take(), element.tail.take());
        let (prev, next) = (self.prev(id), self.next(id));
        let (first, last) = (self.get(id).first, self.get(id).last);
        self.push_text_before(parent, prev, text);
        self.detach(id);
        let (Some(first), Some(last)) = (first, last) else {
            self.push_text_before(parent, prev, tail);
            return;
        };
        push_opt(&mut self.get_mut(last).tail, tail);

        let mut child = Some(first);
        while let Some(id) = child {
            self.get_mut(id).parent = Some(parent);
            child = self.get(id).next;
        }
        self.get_mut(first).prev = prev;
        self.get_mut(last).next = next;
        match prev {
            Some(prev) => self.get_mut(prev).next = Some(first),
            None => self.get_mut(parent).first = Some(first),
        }
        match next {
            Some(next) => self.get_mut(next).prev = Some(last),
            None => self.get_mut(parent).last = Some(last),
        }
        let element = self.get_mut(id);
        (element.first, element.last) = (None, None);
    }

    /// Unwraps all descendants with one of the tags, like `lxml.etree.strip_tags`.
    pub(crate) fn strip_tags(&mut self, top: Id, tags: TagSet) {
        let matches: Vec<Id> = self.descendants(top, tags).collect();
        for id in matches {
            self.unwrap(id);
        }
    }

    /// Deletes all descendants with one of the tags, like `lxml.etree.strip_elements`.
    pub(crate) fn strip_elements(&mut self, top: Id, tags: TagSet, with_tail: bool) {
        let mut next = self.get(top).first;
        while let Some(id) = next {
            if tags.contains(self.tag(id)) {
                next = self.after_subtree(top, id);
                self.delete(id, !with_tail);
            } else {
                next = self.following(top, id);
            }
        }
    }

    fn after_subtree(&self, top: Id, id: Id) -> Option<Id> {
        let mut node = id;
        while node != top {
            if let Some(next) = self.get(node).next {
                return Some(next);
            }
            node = self.get(node).parent?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: TagSet = TagSet::of(&[Tag::S]);

    /// Tree of the first element in the body; expected values in these tests
    /// were recorded from lxml 6.2.1.
    fn parse(html: &str) -> (Tree, Id) {
        let tree = Tree::from_document(&Document::parse(html));
        let body = tree
            .iter(tree.root(), TagSet::of(&[Tag::Body]))
            .next()
            .unwrap();
        let top = tree.first_child(body).unwrap();
        (tree, top)
    }

    fn show(tree: &Tree, id: Id) -> String {
        let text = |t: Option<&StrTendril>| t.map(|t| t.to_string()).unwrap_or_default();
        let inner: String = tree
            .children(id)
            .map(|c| show(tree, c) + &text(tree.tail(c)))
            .collect();
        let name = tree.name(id);
        format!("<{name}>{}{inner}</{name}>", text(tree.text(id)))
    }

    fn names(tree: &Tree, ids: &[Id]) -> Vec<String> {
        ids.iter().map(|&id| tree.name(id).to_string()).collect()
    }

    #[test]
    fn page_text_is_split_into_text_and_tail() {
        let (tree, div) = parse("<div>0<b>1<i>2</i>3</b>4<!-- x -->5<x-y>6</x-y></div>");
        assert_eq!(
            show(&tree, div),
            "<div>0<b>1<i>2</i>3</b>45<x-y>6</x-y></div>"
        );
        let b = tree.first_child(div).unwrap();
        assert_eq!(
            tree.texts(b).map(|t| &**t).collect::<Vec<_>>(),
            ["1", "2", "3"]
        );
        assert_eq!(tree.text_content(div), "0123456");
    }

    #[test]
    fn invalid_xml_characters_are_removed() {
        let (tree, p) = parse("<p title='a\u{1}b'>x\u{8}y\tz</p>");
        assert_eq!(tree.text_content(p), "xy\tz");
        assert_eq!(tree.attr(p, "title"), Some("ab"));
    }

    #[test]
    fn nesting_is_capped_without_losing_text() {
        let depth = MAX_TREE_DEPTH * 4;
        let (tree, div) = parse(&format!(
            "{}end{}",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        ));
        let deepest = tree
            .iter(div, TagSet::ALL)
            .map(|id| tree.ancestors(id).count())
            .max();
        assert_eq!(deepest, Some(MAX_TREE_DEPTH));
        assert_eq!(tree.text_content(div), "end");
    }

    #[test]
    fn moves_and_copies_carry_the_tail() {
        let (mut tree, div) = parse("<div>0<b>a</b>T<i></i>U</div>");
        let (b, i) = (
            tree.first_child(div).unwrap(),
            tree.last_child(div).unwrap(),
        );
        let copy = tree.deep_copy(b);
        assert_eq!(tree.tail(copy).map(|t| &**t), Some("T"));
        assert_eq!(tree.parent(copy), None);
        tree.insert_before(b, i);
        assert_eq!(show(&tree, div), "<div>0<i></i>U<b>a</b>T</div>");
        tree.append(i, b);
        assert_eq!(show(&tree, div), "<div>0<i><b>a</b>T</i>U</div>");
        let mut other = Tree::new(Tag::Body);
        let imported = other.import(&tree, div);
        other.append(other.root(), imported);
        assert_eq!(
            show(&other, other.root()),
            "<body><div>0<i><b>a</b>T</i>U</div></body>"
        );
    }

    #[test]
    fn delete_joins_the_tail_with_the_preceding_text() {
        let (mut tree, div) = parse("<div>0<b>a</b>1<i>b</i>2<u>c</u>3</div>");
        let b = tree.first_child(div).unwrap();
        tree.delete(tree.next(b).unwrap(), true);
        assert_eq!(show(&tree, div), "<div>0<b>a</b>12<u>c</u>3</div>");
        tree.delete(b, true);
        assert_eq!(show(&tree, div), "<div>012<u>c</u>3</div>");
        tree.delete(tree.first_child(div).unwrap(), false);
        assert_eq!(show(&tree, div), "<div>012</div>");
    }

    #[test]
    fn strip_tags_keeps_content_in_place() {
        let (mut tree, div) = parse("<div>0<s>1<s>2<i></i>3</s>4</s>5<i></i>6</div>");
        tree.strip_tags(div, S);
        assert_eq!(show(&tree, div), "<div>012<i></i>345<i></i>6</div>");
        assert_eq!(tree.children(div).count(), 2);
    }

    #[test]
    fn strip_tags_leaves_nothing_in_the_removed_element() {
        let (mut tree, div) = parse("<div>0<s>1</s>2</div>");
        let removed = tree.first_child(div).unwrap();
        tree.strip_tags(div, S);
        assert_eq!(show(&tree, div), "<div>012</div>");
        // a walk that already looked it up must not see its text again
        assert!(tree.text(removed).is_none() && tree.tail(removed).is_none());
    }

    #[test]
    fn strip_elements_can_keep_tails() {
        let html = "<div>0<s>1<s>2</s>3</s>4<i></i>5</div>";
        let (mut tree, div) = parse(html);
        tree.strip_elements(div, S, true);
        assert_eq!(show(&tree, div), "<div>0<i></i>5</div>");
        let (mut tree, div) = parse(html);
        tree.strip_elements(div, S, false);
        assert_eq!(show(&tree, div), "<div>04<i></i>5</div>");
    }

    #[test]
    fn walk_follows_an_element_removed_by_the_loop() {
        let (mut tree, div) = parse("<div><b><i></i><u></u></b><em></em></div>");
        let (mut walk, mut seen) = (tree.walk(div, TagSet::ALL), vec![]);
        while let Some(id) = walk.next(&tree) {
            seen.push(id);
            if tree.tag(id) == Tag::B {
                tree.detach(id);
            }
        }
        assert_eq!(names(&tree, &seen), ["div", "b", "i", "u"]);
    }

    #[test]
    fn walk_returns_the_next_element_even_if_renamed() {
        let (mut tree, div) = parse("<div><b><i></i><u></u></b><em></em></div>");
        let later = TagSet::of(&[Tag::U, Tag::Em]);
        let mut walk = tree.walk(div, later.union(TagSet::of(&[Tag::I])));
        let mut seen = vec![];
        while let Some(id) = walk.next(&tree) {
            seen.push(id);
            for other in tree.iter(div, later).collect::<Vec<_>>() {
                tree.set_tag(other, Tag::Done);
            }
        }
        assert_eq!(names(&tree, &seen), ["i", "done"]);
    }
}
