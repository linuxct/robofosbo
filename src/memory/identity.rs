use std::{borrow::Cow, sync::LazyLock};

use regex::Regex;
use serde::Serialize;

use crate::telegram::User;

#[derive(Clone, Copy, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SubjectRole {
    Speaker,
    QuoteAuthor,
}

// Match grammatical subjects, possessives, and the object of an about-phrase;
// an indirect object ("tell me") says nothing about who the question is about.
static SPEAKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\A\s*[¿¡]?\s*(?:
            (?:who\s+am\s+i|am\s+i\s+[^?!\r\n]+)
            |(?:(?:what|when|where|why|how)(?:['’]s|\s+(?:is|are|was|were)))\s+my\s+[^?!\r\n]+
            |(?:what\s+(?:(?:do|did)\s+you\s+(?:know|remember|save)|can\s+you\s+tell\s+me)|tell\s+me)\s+about\s+me
            |qui[eé]n\s+soy(?:\s+yo)?|c[oó]mo\s+me\s+llamo
            |(?:qu[eé]|cu[aá]l(?:es)?)\s+(?:es|son|era|eran)\s+mi(?:s)?\s+[^?!\r\n]+
            |(?:qu[eé]\s+(?:sabes|recuerdas)|h[aá]blame)\s+(?:de|sobre)\s+m[ií]
            |soy\s+[^?!\r\n]+\?
        )[\s?!.,]*\z",
    )
    .unwrap()
});

static QUOTE_AUTHOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix)\A\s*[¿¡]?\s*(?:
            who(?:['’]s|\s+(?:is|was))\s+(?:he|she|(?:this|that)(?:\s+person)?)
            |who\s+(?:are|were)\s+they
            |(?:(?:what|when|where|why|how)(?:['’]s|\s+(?:is|are|was|were)))\s+(?:his|her|their)\s+[^?!\r\n]+
            |(?:what\s+(?:(?:do|did)\s+you\s+(?:know|remember|save)|can\s+you\s+tell\s+me)|tell\s+me)\s+about\s+(?:him|her|them|(?:this|that)\s+person)
            |(?:(?:what|when|where|why|how)\s+)?(?:is|are|was|were|do|does|did|has|have|can|could|would)\s+(?:he|she|they)\s+[^?!\r\n]+
            |qui[eé]n\s+es\s+(?:[eé]l|ella|[eé]st[ea]|[eé]s[ea]|(?:esta|esa)\s+persona)
            |c[oó]mo\s+se\s+llama(?:\s+(?:[eé]l|ella|(?:esta|esa)\s+persona))?
            |(?:qu[eé]|cu[aá]l(?:es)?)\s+(?:es|son|era|eran)\s+su(?:s)?\s+[^?!\r\n]+
            |(?:qu[eé]\s+(?:sabes|recuerdas)|h[aá]blame)\s+(?:de|sobre)\s+(?:[eé]l|ella|ell[oa]s|(?:esta|esa)\s+persona)
        )[\s?!.,]*\z",
    )
    .unwrap()
});

pub(super) fn role(question: &str) -> Option<SubjectRole> {
    if SPEAKER.is_match(question) {
        Some(SubjectRole::Speaker)
    } else if QUOTE_AUTHOR.is_match(question) {
        Some(SubjectRole::QuoteAuthor)
    } else {
        None
    }
}

pub(super) fn matches_label(user: &User, label: &str) -> bool {
    let label = label.trim();
    let (label, tagged) = label
        .strip_prefix('@')
        .map_or((label, false), |label| (label, true));
    let label = lower(label);
    let eq = |name| lower(name) == label;
    nonempty(user.username.as_deref()).is_some_and(eq)
        || (!tagged && nonempty(user.first_name.as_deref()).is_some_and(eq))
}

pub(super) fn mention_offset(text: &str, user: &User) -> Option<usize> {
    let username = nonempty(user.username.as_deref());
    let first_name = nonempty(user.first_name.as_deref());
    if username.is_none() && first_name.is_none() {
        return None;
    }
    let folded = lower(text);
    let username = username.and_then(|name| mention(&folded, &lower(name), true));
    let first_name = first_name.and_then(|name| mention(&folded, &lower(name), false));
    let offset = match (username, first_name) {
        (Some(username), Some(first_name)) => username.min(first_name),
        (offset, None) | (None, offset) => offset?,
    };
    if matches!(folded, Cow::Borrowed(_)) || text.is_ascii() {
        return Some(offset);
    }

    // Unicode lowercasing can change the number of bytes before the match.
    let mut remaining = offset;
    text.char_indices().find_map(|(start, ch)| {
        let len = ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        if remaining < len {
            Some(start)
        } else {
            remaining -= len;
            None
        }
    })
}

fn nonempty(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|name| !name.is_empty())
}

fn lower(text: &str) -> Cow<'_, str> {
    if text.chars().any(|ch| ch.to_lowercase().next() != Some(ch)) {
        Cow::Owned(text.to_lowercase())
    } else {
        Cow::Borrowed(text)
    }
}

// Like mentions(), check the edges of the complete name, but keep a leading
// @ attached to its handle: a display name must not match another user's tag.
fn mention(text: &str, name: &str, allow_handle: bool) -> Option<usize> {
    let step = name.chars().next()?.len_utf8();
    let mut offset = 0;
    while let Some(found) = text[offset..].find(name) {
        let start = offset + found;
        let before = &text[..start];
        let after = &text[start + name.len()..];
        let (before, tagged) = before
            .strip_suffix('@')
            .map_or((before, false), |before| (before, true));
        if (!tagged || allow_handle)
            && !before.chars().next_back().is_some_and(word)
            && !after.chars().next().is_some_and(word)
        {
            return Some(before.len());
        }
        // A later multi-word occurrence can overlap this rejected occurrence.
        offset = start + step;
    }
    None
}

static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\w").unwrap());

fn word(ch: char) -> bool {
    if ch.is_ascii() {
        ch.is_ascii_alphanumeric() || ch == '_'
    } else {
        WORD.is_match(ch.encode_utf8(&mut [0; 4]))
    }
}
