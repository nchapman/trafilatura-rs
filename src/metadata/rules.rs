//! Rules that find metadata in the page, from `xpaths.py` in Python
//! trafilatura 2.4.0.

use crate::etree::{Id, Tag, TagSet, Tree};
use crate::xpaths::{attr, regex, Rule};

// ---------------------------------------------------------------------------
// Authors
// ---------------------------------------------------------------------------

pub(super) const AUTHOR: [Rule; 3] = [specific_author, generic_author, any_author];

regex!(AUTHOR_CLASS_SPECIFIC, "author[- ]?name|[Aa]uthorName");
regex!(AUTHOR_ID_GENERIC, "author|zuozhe|bianji|xiaobian");
regex!(
    AUTHOR_CLASS_GENERIC,
    "author|channel-name|zuozhe|bianji|xiaobian|submitted-by|posted-by|journalist-name",
);
regex!(AUTHOR_CLASS_ANY, "[Aa]uthor|screenname|writer|[Bb]yline");
regex!(NO_AUTHOR_ID, "^comments|comment-?list|ProductReviews");
regex!(
    NO_AUTHOR_CLASS,
    "^[Cc]omments|commentlist|comments-list|sidebar|is-hidden|quote|embedly-instagram|",
    "article-(?:share|support)|print|category|meta-date|meta-reviewer",
);

fn specific_author(tree: &Tree, id: Id) -> bool {
    const TAGS: TagSet = TagSet::of(&[
        Tag::A,
        Tag::Address,
        Tag::Div,
        Tag::Link,
        Tag::P,
        Tag::Span,
        Tag::Strong,
    ]);
    if tree.tag(id) == Tag::Author {
        return true;
    }
    TAGS.contains(tree.tag(id))
        && (["rel", "id", "class"]
            .iter()
            .any(|name| attr(tree, id, name) == "author")
            || attr(tree, id, "itemprop") == "author name"
            || matches!(attr(tree, id, "data-testid"), "AuthorCard" | "AuthorURL")
            || AUTHOR_CLASS_SPECIFIC.is_match(attr(tree, id, "class")))
}

fn generic_author(tree: &Tree, id: Id) -> bool {
    const TAGS: TagSet = TagSet::of(&[Tag::A, Tag::Div, Tag::H3, Tag::H4, Tag::P, Tag::Span]);
    TAGS.contains(tree.tag(id))
        && (matches!(
            attr(tree, id, "class"),
            "byline" | "username" | "byl" | "BBL"
        ) || attr(tree, id, "itemprop").contains("author")
            || AUTHOR_ID_GENERIC.is_match(attr(tree, id, "id"))
            || AUTHOR_CLASS_GENERIC.is_match(attr(tree, id, "class")))
}

fn any_author(tree: &Tree, id: Id) -> bool {
    let elem_id = attr(tree, id, "id");
    attr(tree, id, "data-component").contains("Byline")
        || attr(tree, id, "itemprop").contains("author")
        || elem_id.contains("author")
        || elem_id.contains("Author")
        || AUTHOR_CLASS_ANY.is_match(attr(tree, id, "class"))
}

/// Comments, dates and other parts that mislead the author rules.
pub(super) fn no_author(tree: &Tree, id: Id) -> bool {
    match tree.tag(id) {
        Tag::Time | Tag::Figure => true,
        Tag::A | Tag::Div | Tag::Section | Tag::Span => {
            let class = attr(tree, id, "class");
            matches!(class, "title" | "date")
                || NO_AUTHOR_ID.is_match(attr(tree, id, "id"))
                || NO_AUTHOR_CLASS.is_match(class)
                || attr(tree, id, "data-component").contains("Figure")
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Titles
// ---------------------------------------------------------------------------

pub(super) const TITLE: [Rule; 3] = [headline, post_title, any_title];

regex!(
    HEADLINE_CLASS,
    "(?:post-|entry-|article-|post__)title|headline"
);

fn headline(tree: &Tree, id: Id) -> bool {
    matches!(tree.tag(id), Tag::H1 | Tag::H2)
        && (HEADLINE_CLASS.is_match(attr(tree, id, "class"))
            || attr(tree, id, "id").contains("headline")
            || attr(tree, id, "itemprop").contains("headline"))
}

fn post_title(tree: &Tree, id: Id) -> bool {
    matches!(attr(tree, id, "class"), "entry-title" | "post-title")
}

fn any_title(tree: &Tree, id: Id) -> bool {
    matches!(tree.tag(id), Tag::H1 | Tag::H2 | Tag::H3)
        && (attr(tree, id, "class").contains("title") || attr(tree, id, "id").contains("title"))
}

// ---------------------------------------------------------------------------
// Blocks with links to categories and tags
// ---------------------------------------------------------------------------

pub(super) const CATEGORIES: [Rule; 6] = [
    |tree, id| {
        tree.tag(id) == Tag::Div
            && (CATEGORY_CLASS.is_match(attr(tree, id, "class"))
                || attr(tree, id, "id").starts_with("postpath"))
    },
    |tree, id| {
        let class = attr(tree, id, "class");
        tree.tag(id) == Tag::P
            && (class.starts_with("postmeta")
                || class.starts_with("entry-categories")
                || class == "postinfo"
                || attr(tree, id, "id") == "filedunder")
    },
    |tree, id| {
        let class = attr(tree, id, "class");
        tree.tag(id) == Tag::Footer
            && (class.starts_with("entry-meta") || class.starts_with("entry-footer"))
    },
    |tree, id| {
        let class = attr(tree, id, "class");
        matches!(tree.tag(id), Tag::Li | Tag::Span)
            && (matches!(class, "post-category" | "postcategory" | "entry-category")
                || class.contains("cat-links"))
    },
    |tree, id| tree.tag(id) == Tag::Header && attr(tree, id, "class") == "entry-header",
    |tree, id| tree.tag(id) == Tag::Div && matches!(attr(tree, id, "class"), "row" | "tags"),
];

regex!(
    CATEGORY_CLASS,
    "^(?:post-?info|post-?meta|meta|entry-meta|entry-info|entry-utility)"
);

pub(super) const TAGS: [Rule; 4] = [
    |tree, id| tree.tag(id) == Tag::Div && attr(tree, id, "class") == "tags",
    |tree, id| tree.tag(id) == Tag::P && attr(tree, id, "class").starts_with("entry-tags"),
    |tree, id| {
        let class = attr(tree, id, "class");
        tree.tag(id) == Tag::Div
            && (matches!(class, "row" | "jp-relatedposts" | "entry-utility")
                || ["tag", "postmeta", "meta"]
                    .iter()
                    .any(|prefix| class.starts_with(prefix)))
    },
    |tree, id| {
        let class = attr(tree, id, "class");
        class == "entry-meta" || class.contains("topics") || class.contains("tags-links")
    },
];
