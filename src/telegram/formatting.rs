use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

pub(crate) const PROMPT: &str = "For display formatting, use plain text, **bold**, `inline code`, \
    or fenced code blocks. Don't use LaTeX or HTML for styling.";

// Translate complete spans only. An unfinished fence protects its contents from
// inline parsing while it is being streamed or if the provider cuts it short.
static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?mx)
          ^```(?P<language>[a-zA-Z0-9_+\x23.\-]{0,32})[\x20\t]*\r?\n
              (?P<block>(?s:.*?))(?P<fence>^```[\x20\t]*\r?$|\z)
        | ``(?P<double_code>[^\r\n]+?)``
        | `(?P<code>[^`\r\n]+)`
        | \*\*(?P<bold>[^*`\r\n]+)\*\*
        | (?P<open>\$\$?|\\\(|\\\[)[\x20\t]*
              \\text(?P<font>bf|it|tt)\{(?P<tex>[^{}\r\n]+)\}[\x20\t]*
              (?P<close>\$\$?|\\\)|\\\])",
    )
    .unwrap()
});

#[derive(Serialize)]
struct Entity<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    offset: usize,
    length: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<&'a str>,
}

pub(crate) fn write(body: &mut Value, text: &str) {
    let mut rendered = String::new();
    let mut entities = Vec::new();
    let mut end = 0;
    let mut offset = 0;
    for captures in MARKUP.captures_iter(text) {
        let whole = captures.get(0).unwrap();
        if !text[..whole.start()]
            .bytes()
            .rev()
            .take_while(|&b| b == b'\\')
            .count()
            .is_multiple_of(2)
        {
            continue;
        }
        let mut language = None;
        let (kind, contents) = if let Some(block) = captures.name("block") {
            if captures["fence"].is_empty() {
                continue;
            }
            language = captures
                .name("language")
                .map(|language| language.as_str())
                .filter(|language| !language.is_empty());
            let code = block.as_str();
            let code = code
                .strip_suffix("\r\n")
                .or_else(|| code.strip_suffix('\n'))
                .unwrap_or(code);
            ("pre", code)
        } else if let Some(code) = captures
            .name("code")
            .or_else(|| captures.name("double_code"))
        {
            ("code", code.as_str())
        } else if let Some(bold) = captures.name("bold") {
            ("bold", bold.as_str())
        } else {
            let expected = match &captures["open"] {
                r"\(" => r"\)",
                r"\[" => r"\]",
                other => other,
            };
            if &captures["close"] != expected {
                continue;
            }
            let kind = match &captures["font"] {
                "bf" => "bold",
                "it" => "italic",
                _ => "code",
            };
            (kind, captures.name("tex").unwrap().as_str())
        };
        if contents.trim().is_empty() {
            continue;
        }
        if rendered.is_empty() {
            rendered.reserve(text.len());
        }
        let gap = &text[end..whole.start()];
        rendered.push_str(gap);
        rendered.push_str(contents);
        offset += gap.encode_utf16().count();
        let length = contents.encode_utf16().count();
        entities.push(Entity {
            kind,
            offset,
            length,
            language,
        });
        offset += length;
        end = whole.end();
    }
    if entities.is_empty() {
        body["text"] = json!(text);
    } else {
        rendered.push_str(&text[end..]);
        body["text"] = Value::String(rendered);
        body["entities"] = json!(entities);
    }
}
