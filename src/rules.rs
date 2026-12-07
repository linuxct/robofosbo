use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet, btree_map::Entry as AliasEntry, hash_map::Entry},
    env, fs,
};

use anyhow::{Context, Result, anyhow, ensure};
use rand::{Rng, seq::IndexedRandom};
use serde::Deserialize;

#[derive(Default)]
pub(crate) struct Rules {
    aliases: HashMap<i64, BTreeMap<String, Rule>>,
    fallbacks: HashMap<(i64, i64), Fallback>,
}

pub(crate) enum Rule {
    Static {
        text: String,
    },
    Prompt {
        description: String,
        personality: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(default)]
    aliases: Vec<AliasConfig>,
    #[serde(default)]
    fallbacks: Vec<FallbackConfig>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum AliasConfig {
    Static {
        chat_id: i64,
        name: String,
        text: String,
    },
    Prompt {
        chat_id: i64,
        name: String,
        description: String,
        personality: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FallbackConfig {
    chat_id: i64,
    user_id: i64,
    probability: f64,
    replies: Vec<String>,
}

struct Fallback {
    probability: f64,
    replies: Vec<String>,
}

impl Rules {
    pub(crate) fn from_env<'a>(reserved: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        let Some(path) = env::var_os("FOSCBOT_RULES") else {
            return Ok(Self::default());
        };
        let bytes = fs::read(path).context("reading FOSCBOT_RULES file")?;
        Self::parse(&bytes, reserved).context("invalid FOSCBOT_RULES file")
    }

    fn parse<'a>(bytes: &[u8], reserved: impl IntoIterator<Item = &'a str>) -> Result<Self> {
        // Serde error details may contain arbitrary text from an operator's file.
        let config: Config = serde_json::from_slice(bytes).map_err(|error| {
            anyhow!(
                "invalid rules JSON at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        let reserved: HashSet<_> = reserved.into_iter().map(normalized_name).collect();
        let mut rules = Self::default();
        for (index, alias) in config.aliases.into_iter().enumerate() {
            rules
                .insert_alias(alias, &reserved)
                .with_context(|| format!("aliases[{}]", index))?;
        }
        for (index, fallback) in config.fallbacks.into_iter().enumerate() {
            rules
                .insert_fallback(fallback)
                .with_context(|| format!("fallbacks[{}]", index))?;
        }
        Ok(rules)
    }

    fn insert_alias(&mut self, alias: AliasConfig, reserved: &HashSet<Cow<'_, str>>) -> Result<()> {
        let (chat_id, mut name, rule) = match alias {
            AliasConfig::Static {
                chat_id,
                name,
                text,
            } => {
                ensure!(!text.trim().is_empty(), "text must be non-empty");
                (chat_id, name, Rule::Static { text })
            }
            AliasConfig::Prompt {
                chat_id,
                name,
                description,
                personality,
            } => {
                ensure!(
                    !description.trim().is_empty(),
                    "description must be non-empty"
                );
                ensure!(
                    !personality.trim().is_empty(),
                    "personality must be non-empty"
                );
                (
                    chat_id,
                    name,
                    Rule::Prompt {
                        description,
                        personality,
                    },
                )
            }
        };
        ensure!(chat_id != 0, "chat_id must be nonzero");
        ensure!(
            (1..=32).contains(&name.len())
                && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "name must contain 1–32 ASCII letters, digits or underscores"
        );
        name.make_ascii_lowercase();
        ensure!(!reserved.contains(name.as_str()), "name is reserved");
        let AliasEntry::Vacant(slot) = self.aliases.entry(chat_id).or_default().entry(name) else {
            anyhow::bail!("duplicate alias in chat");
        };
        slot.insert(rule);
        Ok(())
    }

    fn insert_fallback(&mut self, fallback: FallbackConfig) -> Result<()> {
        let FallbackConfig {
            chat_id,
            user_id,
            probability,
            replies,
        } = fallback;
        ensure!(chat_id != 0, "chat_id must be nonzero");
        ensure!(user_id > 0, "user_id must be positive");
        ensure!(
            (0.0..=1.0).contains(&probability),
            "probability must be between 0 and 1"
        );
        ensure!(
            !replies.is_empty() && replies.iter().all(|reply| !reply.trim().is_empty()),
            "replies must contain one or more non-empty strings"
        );
        let Entry::Vacant(slot) = self.fallbacks.entry((chat_id, user_id)) else {
            anyhow::bail!("duplicate fallback for user in chat");
        };
        slot.insert(Fallback {
            probability,
            replies,
        });
        Ok(())
    }

    pub(crate) fn alias(&self, chat_id: i64, name: &str) -> Option<&Rule> {
        self.aliases
            .get(&chat_id)?
            .get(normalized_name(name).as_ref())
    }

    pub(crate) fn aliases(&self, chat_id: i64) -> impl Iterator<Item = &str> {
        self.aliases
            .get(&chat_id)
            .into_iter()
            .flat_map(|aliases| aliases.keys().map(String::as_str))
    }

    pub(crate) fn fallback(&self, chat_id: i64, user_id: i64) -> Option<&str> {
        let fallback = self.fallbacks.get(&(chat_id, user_id))?;
        if fallback.probability == 0.0 {
            return None;
        }
        let mut rng = rand::rng();
        if fallback.probability < 1.0 && rng.random::<f64>() >= fallback.probability {
            return None;
        }
        fallback.replies.choose(&mut rng).map(String::as_str)
    }
}

fn normalized_name(name: &str) -> Cow<'_, str> {
    if name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_are_listed_and_resolved_only_in_their_chat() -> Result<()> {
        let rules = Rules::parse(br#"{
            "aliases": [
                {"chat_id":-12,"name":"Zed","kind":"static","text":"local"},
                {"chat_id":-12,"name":"Alpha","kind":"prompt","description":"{\"outputFormat\":\"one line\"}","personality":"warm"},
                {"chat_id":-34,"name":"zed","kind":"static","text":"other"}
            ]
        }"#, ["help"])?;
        assert_eq!(rules.aliases(-12).collect::<Vec<_>>(), ["alpha", "zed"]);
        assert_eq!(rules.aliases(-34).collect::<Vec<_>>(), ["zed"]);
        assert_eq!(rules.aliases(-56).next(), None);
        assert!(matches!(rules.alias(-12, "ZED"), Some(Rule::Static { text }) if text == "local"));
        assert!(matches!(rules.alias(-34, "zed"), Some(Rule::Static { text }) if text == "other"));
        assert!(
            matches!(rules.alias(-12, "alpha"), Some(Rule::Prompt { description, personality })
            if description == r#"{"outputFormat":"one line"}"# && personality == "warm")
        );
        assert!(rules.alias(-34, "alpha").is_none());
        assert!(rules.alias(-12, "typo").is_none());
        Ok(())
    }

    #[test]
    fn fallback_requires_the_exact_chat_and_user_and_respects_probability_endpoints() -> Result<()>
    {
        let rules = Rules::parse(
            br#"{
            "fallbacks": [
                {"chat_id":-12,"user_id":7,"probability":1,"replies":["here"]},
                {"chat_id":-34,"user_id":7,"probability":0,"replies":["disabled"]},
                {"chat_id":-34,"user_id":8,"probability":1,"replies":["there"]}
            ]
        }"#,
            [],
        )?;
        assert_eq!(rules.fallback(-12, 7), Some("here"));
        assert_eq!(rules.fallback(-12, 8), None);
        assert_eq!(rules.fallback(-34, 7), None);
        assert_eq!(rules.fallback(-34, 8), Some("there"));
        assert_eq!(rules.fallback(-56, 7), None);
        Ok(())
    }

    #[test]
    fn duplicate_normalized_aliases_and_fallbacks_are_rejected() {
        for json in [
            r#"{"aliases":[{"chat_id":-12,"name":"hi","kind":"static","text":"first"},{"chat_id":-12,"name":"Hi","kind":"static","text":"second"}]}"#,
            r#"{"fallbacks":[{"chat_id":-12,"user_id":7,"probability":1,"replies":["first"]},{"chat_id":-12,"user_id":7,"probability":0,"replies":["second"]}]}"#,
            r#"{"aliases":[],"aliases":[]}"#,
        ] {
            assert!(Rules::parse(json.as_bytes(), []).is_err());
        }
    }

    #[test]
    fn invalid_or_reserved_rules_fail_without_echoing_content() {
        for json in [
            r#"{"aliases":[{"chat_id":-12,"name":"HELP","kind":"static","text":"secret"}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"/secret","kind":"static","text":"hello"}]}"#,
            r#"{"aliases":[{"chat_id":0,"name":"secret","kind":"static","text":"hello"}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"secret","kind":"static","text":"  "}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"secret","kind":"prompt","description":"  ","personality":"helpful"}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"secret","kind":"prompt","description":"task","personality":"  "}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"secret","kind":"secret"}]}"#,
            r#"{"aliases":[{"chat_id":-12,"name":"hi","kind":"static","text":"ok","secret":true}]}"#,
            r#"{"fallbacks":[{"chat_id":-12,"user_id":0,"probability":1,"replies":["secret"]}]}"#,
            r#"{"fallbacks":[{"chat_id":-12,"user_id":7,"probability":1,"replies":["secret"," "]}]}"#,
            r#"{"fallbacks":[{"chat_id":-12,"user_id":7,"probability":1,"replies":[]}]}"#,
            r#"{"secret":true}"#,
        ] {
            let error = Rules::parse(json.as_bytes(), ["help"])
                .err()
                .expect("invalid rules");
            assert!(!format!("{error:#}").contains("secret"));
        }
    }

    #[test]
    fn malformed_probabilities_are_rejected() {
        for probability in ["-0.01", "1.01", "NaN", "1e999", "null", r#""0.5""#] {
            let json = format!(
                r#"{{"fallbacks":[{{"chat_id":-12,"user_id":7,"probability":{probability},"replies":["here"]}}]}}"#
            );
            assert!(
                Rules::parse(json.as_bytes(), []).is_err(),
                "accepted probability {probability}"
            );
        }
    }
}
