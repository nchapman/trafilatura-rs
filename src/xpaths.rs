//! Rules that find or discard parts of a page, ported from `xpaths.py` in
//! Python trafilatura 2.4.0.
//!
//! Discard rules marked "converted" expect the tag names produced by tag
//! conversion (`list`, `item`, ...). Where XPath tests `@id|@class`, only the
//! attribute that comes first in the source counts, see [`first_of`].

use crate::etree::{Id, Tag, TagSet, Tree};

pub(crate) type Rule = fn(&Tree, Id) -> bool;

/// Descendants of `top` matching the rule, in document order.
pub(crate) fn select(tree: &Tree, top: Id, rule: Rule) -> impl Iterator<Item = Id> + '_ {
    tree.descendants(top, TagSet::ALL)
        .filter(move |&id| rule(tree, id))
}

macro_rules! regex {
    ($name:ident, $($part:expr),+ $(,)?) => {
        static $name: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(concat!($($part),+)).expect("valid regex")
        });
    };
}

pub(crate) use regex;

const CONTENT_TAGS: TagSet = TagSet::of(&[Tag::Article, Tag::Div, Tag::Main, Tag::Section]);
const BLOCK_TAGS: TagSet = TagSet::of(&[
    Tag::Div,
    Tag::Item,
    Tag::List,
    Tag::P,
    Tag::Section,
    Tag::Span,
]);
const COMMENT_TAGS: TagSet = TagSet::of(&[Tag::Div, Tag::List, Tag::Section]);

/// Attribute value, empty if missing.
pub(crate) fn attr<'a>(tree: &'a Tree, id: Id, name: &str) -> &'a str {
    tree.attr(id, name).unwrap_or("")
}

/// String value of the XPath union `@a|@b`: the attribute first in the source.
fn first_of<'a>(tree: &'a Tree, id: Id, a: &str, b: &str) -> &'a str {
    tree.attrs(id)
        .find(|(name, _)| *name == a || *name == b)
        .map_or("", |(_, value)| value)
}

// ---------------------------------------------------------------------------
// Content
// ---------------------------------------------------------------------------

/// Candidates for the main content, tried in order; the first match counts.
pub(crate) const BODY: [Rule; 5] = [
    article_content,
    article_tag,
    story_content,
    main_content,
    main_tag,
];

regex!(
    ARTICLE_ID,
    "(?:entry|article|art)-content|article__content|article(?:-|__)?body|articleBody|body-text",
);
regex!(
    ARTICLE_CLASS,
    "post[-_]text|post-body|post-?entry|post[-_]?content|postContent|post_inner_wrapper|",
    "article-?text|articleText|(?:entry|page|text|article|art)-content|article__content|",
    "article(?:-|__)?body|articleBody|ArticleContent|body-text|article__container",
);

fn article_content(tree: &Tree, id: Id) -> bool {
    if !CONTENT_TAGS.contains(tree.tag(id)) {
        return false;
    }
    let (elem_id, class) = (attr(tree, id, "id"), attr(tree, id, "class"));
    matches!(class, "post" | "entry")
        || elem_id == "articleContent"
        || tree.attr(id, "itemprop") == Some("articleBody")
        || ARTICLE_ID.is_match(elem_id)
        || ARTICLE_CLASS.is_match(class)
}

fn article_tag(tree: &Tree, id: Id) -> bool {
    tree.tag(id) == Tag::Article
}

regex!(
    STORY_CLASS,
    "(?i:fulltext)|^article |post-bodycopy|story-?content|",
    "(?:theme|blog|section|single)-content|single-post|main-column|wpb_text_column|",
    "story-body|field-body",
);

fn story_content(tree: &Tree, id: Id) -> bool {
    if !CONTENT_TAGS.contains(tree.tag(id)) {
        return false;
    }
    let (elem_id, class) = (attr(tree, id, "id"), attr(tree, id, "class"));
    matches!(elem_id, "article" | "story")
        || matches!(
            class,
            "postarea" | "art-postcontent" | "text" | "cell" | "story"
        )
        || tree.attr(id, "role") == Some("article")
        || elem_id.starts_with("primary")
        || elem_id.contains("story-body")
        || STORY_CLASS.is_match(class)
}

regex!(
    MAIN_ID,
    "content-main|content-body|contentBody|[Mm]ain-[Cc]ontent"
);
regex!(
    MAIN_CLASS,
    "content[-_]main|content(?:-|__)body|[Mm]ain-[Cc]ontent|[Pp]age-[Cc]ontent",
);

fn main_content(tree: &Tree, id: Id) -> bool {
    if !CONTENT_TAGS.contains(tree.tag(id)) {
        return false;
    }
    let (elem_id, class) = (attr(tree, id, "id"), attr(tree, id, "class"));
    elem_id == "content"
        || class == "content"
        || MAIN_ID.is_match(elem_id)
        || MAIN_CLASS.is_match(class)
}

fn main_tag(tree: &Tree, id: Id) -> bool {
    match tree.tag(id) {
        Tag::Main => true,
        Tag::Article | Tag::Div | Tag::Section => ["class", "id", "role"]
            .iter()
            .any(|name| attr(tree, id, name).starts_with("main")),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Comments
// ---------------------------------------------------------------------------

/// Candidates for the comment section, tried in order (converted).
pub(crate) const COMMENTS: [Rule; 4] = [
    comment_list,
    comment_section,
    comment_platform,
    comment_fallback,
];

regex!(COMMENT_LIST, "comment-?list");
regex!(
    COMMENT_LIST_CLASS,
    "comment-page|comments-content|post-comments"
);

fn comment_list(tree: &Tree, id: Id) -> bool {
    COMMENT_TAGS.contains(tree.tag(id))
        && (COMMENT_LIST.is_match(first_of(tree, id, "id", "class"))
            || COMMENT_LIST_CLASS.is_match(attr(tree, id, "class")))
}

fn comment_section(tree: &Tree, id: Id) -> bool {
    if !COMMENT_TAGS.contains(tree.tag(id)) {
        return false;
    }
    let (first, class) = (first_of(tree, id, "id", "class"), attr(tree, id, "class"));
    first.starts_with("comments")
        || first.starts_with("comment-")
        || class.starts_with("Comments")
        || class.contains("article-comments")
}

fn is_comment_platform(elem_id: &str) -> bool {
    ["comol", "disqus_thread", "dsq-comments"]
        .iter()
        .any(|prefix| elem_id.starts_with(prefix))
}

fn comment_platform(tree: &Tree, id: Id) -> bool {
    COMMENT_TAGS.contains(tree.tag(id)) && is_comment_platform(attr(tree, id, "id"))
}

fn comment_fallback(tree: &Tree, id: Id) -> bool {
    matches!(tree.tag(id), Tag::Div | Tag::Section)
        && (attr(tree, id, "id").starts_with("social")
            || attr(tree, id, "class").contains("comment"))
}

/// `^[Cc]omment(?!ary)`
fn starts_with_comment(value: &str) -> bool {
    value
        .strip_prefix("comment")
        .or_else(|| value.strip_prefix("Comment"))
        .is_some_and(|rest| !rest.starts_with("ary"))
}

fn has_comment_class(class: &str) -> bool {
    starts_with_comment(class)
        || class.contains("article-comments")
        || class.contains("post-comments")
}

/// Comment containers to remove (converted).
pub(crate) fn remove_comments(tree: &Tree, id: Id) -> bool {
    if !COMMENT_TAGS.contains(tree.tag(id)) && tree.tag(id) != Tag::Details {
        return false;
    }
    let elem_id = attr(tree, id, "id");
    starts_with_comment(elem_id)
        || is_comment_platform(elem_id)
        || has_comment_class(attr(tree, id, "class"))
}

/// Like [`remove_comments`] for the raw tree: also `ol` and `ul`, but nothing
/// that holds the page's main heading.
pub(crate) fn remove_comments_and_lists(tree: &Tree, id: Id) -> bool {
    let matched = if matches!(tree.tag(id), Tag::Ol | Tag::Ul) {
        let elem_id = attr(tree, id, "id");
        starts_with_comment(elem_id)
            || elem_id.starts_with("comol")
            || has_comment_class(attr(tree, id, "class"))
    } else {
        remove_comments(tree, id)
    };
    matched && !contains_tag(tree, id, Tag::H1)
}

fn contains_tag(tree: &Tree, id: Id, tag: Tag) -> bool {
    tree.descendants(id, TagSet::of(&[tag])).next().is_some()
}

/// Parts of a comment section that are not comments (converted), one pass each.
pub(crate) const COMMENTS_DISCARD: [Rule; 3] = [comment_form, comment_quote, comment_noise];

fn comment_form(tree: &Tree, id: Id) -> bool {
    matches!(tree.tag(id), Tag::Div | Tag::Section) && attr(tree, id, "id").starts_with("respond")
}

fn comment_quote(tree: &Tree, id: Id) -> bool {
    matches!(tree.tag(id), Tag::Cite | Tag::Quote)
}

regex!(
    COMMENT_NOISE_CLASS,
    "comments-title|nocomments|-reply-|message|signin"
);

fn comment_noise(tree: &Tree, id: Id) -> bool {
    let first = first_of(tree, id, "id", "class");
    first.starts_with("reply-")
        || first.contains("akismet")
        || COMMENT_NOISE_CLASS.is_match(attr(tree, id, "class"))
        || attr(tree, id, "style").contains("display:none")
}

/// Comment text held directly in a `div` (converted).
pub(crate) fn comment_div_text(tree: &Tree, id: Id) -> bool {
    const BLOCKS: TagSet = TagSet::of(&[Tag::Div, Tag::P, Tag::List]);
    const MIN_LENGTH: usize = 80;
    if tree.tag(id) != Tag::Div || tree.descendants(id, BLOCKS).next().is_some() {
        return false;
    }
    // length of XPath's normalize-space()
    let text = tree.text_content(id);
    let words = text
        .split([' ', '\t', '\r', '\n'])
        .filter(|word| !word.is_empty());
    let length: usize = words.map(|word| word.chars().count() + 1).sum();
    length > MIN_LENGTH
}

// ---------------------------------------------------------------------------
// Boilerplate
// ---------------------------------------------------------------------------

/// Always removed from the raw tree, one pass each.
pub(crate) const RAW_TREE_PRUNE: [Rule; 2] = [follow_up_posts, share_buttons];

fn is_raw_container(tag: Tag) -> bool {
    matches!(tag, Tag::Div | Tag::Section | Tag::Aside)
}

/// Follow-up boxes, and infinite-scroll shells without the page's heading.
fn follow_up_posts(tree: &Tree, id: Id) -> bool {
    if !is_raw_container(tree.tag(id)) {
        return false;
    }
    let values = [attr(tree, id, "id"), attr(tree, id, "class")];
    let any = |tokens: [&str; 2]| {
        values
            .iter()
            .any(|value| tokens.iter().any(|token| value.contains(token)))
    };
    if any(["mvp-post-add-box", "mvp-post-add-wrap"]) {
        return true;
    }
    if !any(["infinitescroll", "infinite-scroll"]) || contains_tag(tree, id, Tag::H1) {
        return false;
    }
    if contains_tag(tree, tree.root(), Tag::H1) {
        return true;
    }
    // no h1 anywhere: the first h2 is the heading
    let first_h2 = tree.iter(tree.root(), TagSet::of(&[Tag::H2])).next();
    !first_h2.is_some_and(|h2| tree.ancestors(h2).any(|ancestor| ancestor == id))
}

fn share_buttons(tree: &Tree, id: Id) -> bool {
    is_raw_container(tree.tag(id)) && attr(tree, id, "class").contains("elementor-share-buttons")
}

/// Common boilerplate (converted).
pub(crate) const OVERALL_DISCARD: [Rule; 2] = [boilerplate, hidden];

regex!(
    BOILERPLATE_ID,
    "^shar|social|viral|newsletter|syndication|tags|sidebar|banner|bread-?crumb|button|author|",
    "^(?:jp-|dpsp-content)|bmdh|[Ff]ooter|[Ss]hare|[Nn]av|menu|related|message-container|",
    "premium|^ad-",
);
regex!(
    BOILERPLATE_CLASS,
    "^shar|social|viral|newsletter|syndication|tags|sidebar|banner|bread-?crumb|button|author|",
    "^(?:nav|post-nav|ZendeskForm)|subnav|avigation|navbar|navbox|menu|bar|",
    " ad |-ad-|(?:^| )ad-|dfp[Aa]d|outbrain|taboola|criteo|paid-?content|widget|",
    "[Ff]ooter|[Bb]yline|share-|sociable|embed|tag-list|consent|modal-content|permission|",
    "elated|next-|-stories|most-popular|more-on|",
    "meta|rating|attachment|timestamp|user-info|user-profile|-icon|article-infos|",
    "message-container|slide|viewport|overlay|options|expand|obfuscated|blurred|",
    "mol-factbox|yin|zlylin|nfoline",
);

fn boilerplate(tree: &Tree, id: Id) -> bool {
    if !BLOCK_TAGS.contains(tree.tag(id)) {
        return false;
    }
    let role = attr(tree, id, "role");
    BOILERPLATE_CLASS.is_match(attr(tree, id, "class"))
        || BOILERPLATE_ID.is_match(attr(tree, id, "id"))
        || role.contains("nav")
        || role.contains("Nav")
        // first attribute only: pages about cookies carry the word on real content
        || first_of(tree, id, "id", "class").contains("cookie")
        || attr(tree, id, "data-component").contains("MostPopularStories")
        || tree.attr(id, "data-lp-replacement-content").is_some()
}

regex!(
    HIDDEN_CLASS,
    "^hide-|comments-title|nocomments|-reply-|message|akismet|suggest-links|-hide-|",
    "hide-print| hidden| hide|noprint|notloaded",
);

fn hidden(tree: &Tree, id: Id) -> bool {
    let (elem_id, style) = (attr(tree, id, "id"), attr(tree, id, "style"));
    HIDDEN_CLASS.is_match(attr(tree, id, "class"))
        || first_of(tree, id, "id", "class").starts_with("reply-")
        || first_of(tree, id, "id", "style").contains("hidden")
        || style.contains("display:none")
        || style.contains("display: none")
        || elem_id.contains("reader-comments")
        || elem_id.contains("akismet")
        || tree.attr(id, "aria-hidden") == Some("true")
}

/// Teaser blocks, which are sometimes real content (converted).
pub(crate) fn teaser(tree: &Tree, id: Id) -> bool {
    BLOCK_TAGS.contains(tree.tag(id))
        && ["id", "class"].iter().any(|name| {
            let value = attr(tree, id, name);
            value.contains("teaser") || value.contains("Teaser")
        })
}

/// Removed in precision mode only (converted).
pub(crate) const PRECISION_DISCARD: [Rule; 2] = [header_tag, bottom_or_link];

fn header_tag(tree: &Tree, id: Id) -> bool {
    tree.tag(id) == Tag::Header
}

regex!(
    BOTTOM_OR_LINK,
    r"(?:^|\s)bottom|bottom(?:\s|$)|(?:^|\s)link(?:\s|$)"
);

fn bottom_or_link(tree: &Tree, id: Id) -> bool {
    BLOCK_TAGS.contains(tree.tag(id))
        && (BOTTOM_OR_LINK.is_match(first_of(tree, id, "id", "class"))
            || attr(tree, id, "style").contains("border"))
}

/// Image captions (converted).
pub(crate) fn image_caption(tree: &Tree, id: Id) -> bool {
    BLOCK_TAGS.contains(tree.tag(id))
        && (attr(tree, id, "id").contains("caption") || attr(tree, id, "class").contains("caption"))
}

regex!(
    COOKIE_CONSENT,
    "(?i)cookie[-_]?(?:banner|bar|consent|law|notice|policy|description)|notice[-_]{0,2}cookie|",
    "consent[-_]?(?:banner|manager|sdk)|borlabs|cookiebot|cmplz|onetrust|moove[-_]?gdpr",
);

/// Removed by the baseline extraction and skipped by the paragraph classifier.
pub(crate) fn basic_clean(tree: &Tree, id: Id) -> bool {
    const TAGS: TagSet = TagSet::of(&[
        Tag::Aside,
        Tag::Fencedframe,
        Tag::Footer,
        Tag::Script,
        Tag::Style,
        Tag::Svg,
        Tag::Template,
    ]);
    TAGS.contains(tree.tag(id))
        || (tree.tag(id) == Tag::Div && first_of(tree, id, "id", "class").contains("footer"))
        || COOKIE_CONSENT.is_match(attr(tree, id, "class"))
        || COOKIE_CONSENT.is_match(attr(tree, id, "id"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ids (`data-n`) of the elements a rule selects.
    fn selected(html: &str, rule: Rule) -> Vec<String> {
        let tree = Tree::parse(html);
        select(&tree, tree.root(), rule)
            .map(|id| attr(&tree, id, "data-n").to_string())
            .collect()
    }

    #[test]
    fn union_tests_only_the_first_attribute() {
        let html = "<div data-n=1 id=cookie class=x></div><div data-n=2 class=x id=cookie></div>\
                    <div data-n=3 class=cookie id=x></div>";
        assert_eq!(selected(html, boilerplate), ["1", "3"]);
    }

    #[test]
    fn commentary_is_not_a_comment_section() {
        let html = "<div data-n=1 id=comments></div><div data-n=2 class=commentary></div>\
                    <div data-n=3 class='x post-comments'></div><ol data-n=4 id=Comment-1></ol>\
                    <div data-n=5 id=comments><h1>Title</h1></div><ul data-n=6 id=disqus_thread></ul>";
        assert_eq!(selected(html, remove_comments), ["1", "3", "5"]);
        assert_eq!(selected(html, remove_comments_and_lists), ["1", "3", "4"]);
    }

    #[test]
    fn infinite_scroll_shell_with_the_heading_is_kept() {
        let shell = "<div data-n=1 class=infinite-scroll><h2>a</h2></div>\
                     <div data-n=2 class=infinitescroll><h2>b</h2></div>";
        assert_eq!(selected(shell, follow_up_posts), ["2"]);
        let with_h1 = format!("<h1>t</h1>{shell}");
        assert_eq!(selected(&with_h1, follow_up_posts), ["1", "2"]);
    }

    #[test]
    fn spacing_utilities_are_not_page_bottoms() {
        let html = "<div data-n=1 class='a bottom-bar'></div><div data-n=2 class=article-bottom></div>\
                    <div data-n=3 class=padding-bottom-lg></div><div data-n=4 class=permalink></div>\
                    <div data-n=5 class='x link'></div>";
        assert_eq!(selected(html, bottom_or_link), ["1", "2", "5"]);
    }

    #[test]
    fn comment_div_needs_eighty_characters() {
        let (short, long) = ("a ".repeat(39) + "a", "a ".repeat(39) + "ab");
        let html = format!(
            "<div data-n=1>{short}</div><div data-n=2>  {long}\n</div><div data-n=3>{long}<p>x</p></div>"
        );
        assert_eq!(selected(&html, comment_div_text), ["2"]);
    }
}
