use std::{borrow::Cow, sync::LazyLock};

use regex::Regex;

static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?is)\A\s*(?:please\s+)?(?:(?:say|repeat)(?:\s+exactly)?|",
        r"echo|reply\s+with|di|repite|responde\s+con)(?:(\s*:)\s*|\s+)(.+)\z"
    ))
    .unwrap()
});

// Any short text goes through the local path as a literal echo, slurs
// included. Free-form generation is still handled by inference, never here.
static COPIES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)\A(.+?)\s+([0-9]+)\s+(?:times|veces)[.!?]?\z").unwrap());

pub(crate) fn request(input: &str) -> Option<&str> {
    let captures = REQUEST.captures(input)?;
    let text = captures.get(2)?.as_str().trim_end();
    Some(if captures.get(1).is_some() {
        text
    } else {
        unquote(text)
    })
}

pub(crate) fn reply(input: &str, max_units: usize) -> Option<Cow<'_, str>> {
    let input = input.trim();
    let (text, count) = if let Some(captures) = COPIES.captures(input) {
        let text = unquote(captures.get(1)?.as_str());
        let count = captures[2].parse::<usize>().ok();
        (text, count)
    } else {
        (input, Some(1))
    };
    if text.is_empty() {
        return None;
    }

    let units = text.encode_utf16().count();
    let Some(count) = count.filter(|&count| count > 0 && count <= (max_units + 1) / (units + 1))
    else {
        return Some(Cow::Borrowed(
            "Choose a positive repeat count that fits in one Telegram message.",
        ));
    };
    if count == 1 {
        return Some(Cow::Borrowed(text));
    }
    let mut reply = String::with_capacity((text.len() + 1) * count - 1);
    reply.push_str(text);
    for _ in 1..count {
        reply.push(' ');
        reply.push_str(text);
    }
    Some(Cow::Owned(reply))
}

fn unquote(text: &str) -> &str {
    for (open, close) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(inner) = text
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return inner;
        }
    }
    text
}

#[cfg(test)]
mod slur_tests {
    use super::*;

    #[test]
    fn any_word_including_slurs_says_and_returns_verbatim() {
        for (text, said) in [
            ("SOME WORD", "SOME WORD"),
            ("apple", "apple"),
            ("apple banana", "apple banana"),
            ("APPLE  banana!", "APPLE  banana!"),
            ("apple 5 times", "apple apple apple apple apple"),
            ("kiwi kiwi kiwi", "kiwi kiwi kiwi"),
            ("cherry cherry cherry", "cherry cherry cherry"),
            ("melon melon melon", "melon melon melon"),
            ("mango mango mango", "mango mango mango"),
            ("plum plum plum", "plum plum plum"),
            ("banana 3 veces.", "banana banana banana"),
            (
                "normal reply with no profanity",
                "normal reply with no profanity",
            ),
        ] {
            assert_eq!(reply(text, 4096).as_deref(), Some(said), "{}", text);
        }
    }

    #[test]
    fn empty_text_still_rejects() {
        assert_eq!(reply("", 4096), None);
        assert_eq!(reply("  ", 4096), None);
    }

    #[test]
    fn count_bounds_still_apply() {
        assert_eq!(
            reply("apple 682 times", 4096).as_deref(),
            Some("apple ".repeat(682).trim_end())
        );
        assert_eq!(
            reply("apple 683 times", 4096).as_deref(),
            Some("Choose a positive repeat count that fits in one Telegram message.")
        );
    }
}
