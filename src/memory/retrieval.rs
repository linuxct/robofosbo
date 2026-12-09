use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde::Serialize;

use super::{ListedMemory, MemberFact, identity, identity::SubjectRole, member_label};
use crate::{
    services::{AI_INPUT_LIMIT, byte_prefix},
    state::{ChatMemory, State, memory::Kind},
    telegram::User,
};

const MAX_MATCHES: usize = 6;
const MAX_TERMS: usize = 24;
const MAX_EXCERPT: usize = 480;
const EXTRA_CONTEXT: usize = 96;

static QUESTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ix)^[¿\s]*(?:what|which|when|who|whose|where|why|how|do|does|did|is|are|was|were|can|could|would|tell\s+me|show\s+me|remind\s+me|remember|qu[eé]|cu[aá]l(?:es)?|cu[aá]ndo|qui[eé]n|d[oó]nde|c[oó]mo|dime|recu[eé]rdame|recuerdas|sabes)\b").unwrap()
});
static CHAT_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ix)\b(?:you|your|yours|we|our|us|here|chat|remember|recall|saved|memory|memories|earlier|notes?|t[uú]|tus?|usted|aqu[ií]|nuestr[oa]s?|recuerda[sn]?|recuerdos?|memoria|guardad[oa]s?|guardaste|notas?)\b").unwrap()
});
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{N}\p{M}_]+").unwrap());
static FILLER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ix)^(?:about|after|also|and|are|back|before|can|chat|could|did|does|from|give|going|had|has|have|here|how|into|know|may|meant|memory|memories|might|more|much|need|note|notes|one|our|please|recall|remind|remember|said|same|saved|say|should|some|tell|than|that|the|their|them|then|there|these|they|thing|things|this|those|use|was|were|what|when|where|which|who|whose|why|will|with|would|you|your|yours|aqui|aquí|como|cómo|cual|cuál|cuales|cuáles|cuando|cuándo|del|dime|donde|dónde|ella|ellos|era|esa|ese|eso|esta|este|esto|guardaste|guardado|las|los|más|mejor|memoria|nos|nota|notas|para|por|que|qué|quien|quién|recuerda|recuerdas|sabes|sea|sin|son|tus|una|uno)$").unwrap()
});

#[derive(Serialize)]
#[serde(transparent)]
pub(crate) struct Matches {
    #[serde(skip)]
    pub(crate) chat_id: i64,
    #[serde(skip)]
    pub(crate) subject: Option<SubjectRole>,
    entries: Vec<ListedMemory>,
}

impl Matches {
    pub(crate) fn mentioned_id(&self, id: &str) -> Option<i64> {
        self.entries
            .iter()
            .any(|entry| entry.id == id)
            .then(|| id.strip_prefix('m')?.parse().ok())
            .flatten()
    }
}

/// Offer a few pieces of evidence to the same completion that writes the reply.
/// Rank across all saved items, not just the first page of /memory. For questions
/// about the chat with no keyword hits, let inference check a small recent sample.
pub(crate) fn search(
    state: &State,
    chat_id: i64,
    question: &str,
    quote: Option<&str>,
    shared: &ChatMemory,
    speaker: Option<&User>,
    quote_author: Option<&User>,
) -> Result<Option<Matches>> {
    let question = byte_prefix(question, AI_INPUT_LIMIT);
    let subject = identity::role(question);
    if subject.is_none() && !question.contains('?') && !QUESTION.is_match(question) {
        return Ok(None);
    }
    let target = match subject {
        Some(SubjectRole::Speaker) => speaker,
        Some(SubjectRole::QuoteAuthor) => quote_author,
        None => None,
    }
    .filter(|user| !user.is_bot);
    if subject.is_some() && target.is_none() {
        return Ok(Some(Matches {
            chat_id,
            subject,
            entries: Vec::new(),
        }));
    }
    let target_label = target.and_then(member_label);
    let mut terms = terms(question);
    if subject.is_none()
        && terms.is_empty()
        && let Some(quote) = quote
    {
        terms = self::terms(byte_prefix(quote, AI_INPUT_LIMIT));
    }
    let semantic = subject.is_none() && CHAT_REFERENCE.is_match(question);
    if terms.is_empty() && !semantic && target.is_none() {
        return Ok(None);
    }

    let mut best: Vec<((u32, u8), ListedMemory)> = Vec::new();
    for item in state.list_items(chat_id, 0, -1)? {
        let (mut entry, identity_rank, name_offset) = if let Some(user) = target {
            if item.kind == Kind::Fact {
                let fact = MemberFact::load(&item)?;
                let rank = match fact.subject_id {
                    Some(id) if id == user.id => 3,
                    None if identity::matches_label(user, &fact.subject) => 2,
                    _ => continue,
                };
                let label = target_label.as_deref().unwrap_or(&fact.subject);
                (
                    ListedMemory::member_fact(item.id, label, fact.fact),
                    rank,
                    None,
                )
            } else {
                let entry = ListedMemory::read_item(item)?;
                let Some(offset) = identity::mention_offset(&entry.detail, user) else {
                    continue;
                };
                (entry, 1, Some(offset))
            }
        } else {
            // Recent shared notes are already included in an ordinary model request.
            if item.kind == Kind::Note && shared.notes.iter().any(|(id, _)| *id == item.id) {
                continue;
            }
            (ListedMemory::read_item(item)?, 0, None)
        };
        let (score, first_hit) = score(&entry, &terms);
        let rank = (score, identity_rank);
        if rank == (0, 0) && (!semantic || best.first().is_some_and(|(rank, _)| *rank != (0, 0))) {
            continue;
        }
        if rank != (0, 0) && best.first().is_some_and(|(rank, _)| *rank == (0, 0)) {
            best.clear();
        }
        // Retrieval walks newest first, so ties already prefer the latest save.
        let index = best.partition_point(|(previous, _)| *previous >= rank);
        if index < MAX_MATCHES {
            if best.len() == MAX_MATCHES {
                best.pop();
            }
            excerpt(&mut entry.detail, first_hit.or(name_offset));
            best.insert(index, (rank, entry));
        }
    }
    Ok((!best.is_empty() || subject.is_some()).then(|| Matches {
        chat_id,
        subject,
        entries: best.into_iter().map(|(_, entry)| entry).collect(),
    }))
}

fn terms(input: &str) -> Vec<&str> {
    let mut terms = Vec::new();
    for word in WORD.find_iter(input).map(|word| word.as_str()) {
        let short_id = word
            .get(..1)
            .is_some_and(|first| first.eq_ignore_ascii_case("m"))
            && word.len() > 1
            && word.as_bytes()[1..].iter().all(u8::is_ascii_digit);
        if (word.chars().take(3).count() < 3 && !short_id) || FILLER.is_match(word) {
            continue;
        }
        let term = stem(word);
        if !terms.iter().any(|&known| equal(known, term)) {
            terms.push(term);
            if terms.len() == MAX_TERMS {
                break;
            }
        }
    }
    terms
}

fn stem(word: &str) -> &str {
    if word.len() > 4 {
        word.strip_suffix(['s', 'S']).unwrap_or(word)
    } else {
        word
    }
}

fn equal(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
        || (!left.is_ascii()
            && left
                .chars()
                .flat_map(char::to_lowercase)
                .eq(right.chars().flat_map(char::to_lowercase)))
}

fn score(entry: &ListedMemory, terms: &[&str]) -> (u32, Option<usize>) {
    if terms.is_empty() {
        return (0, None);
    }
    if terms.iter().any(|term| entry.id.eq_ignore_ascii_case(term)) {
        return (u32::MAX, None);
    }
    let mut hits = 0u32;
    let mut first = None;
    for word in WORD.find_iter(&entry.label) {
        if let Some(index) = terms
            .iter()
            .position(|term| equal(stem(word.as_str()), term))
        {
            hits |= 1 << index;
        }
    }
    for word in WORD.find_iter(&entry.detail) {
        if let Some(index) = terms
            .iter()
            .position(|term| equal(stem(word.as_str()), term))
        {
            hits |= 1 << index;
            first.get_or_insert(word.start());
        }
    }
    (hits.count_ones(), first)
}

fn excerpt(text: &mut String, hit: Option<usize>) {
    if text.len() <= MAX_EXCERPT {
        return;
    }
    let start = text.floor_char_boundary(
        hit.unwrap_or(0)
            .saturating_sub(EXTRA_CONTEXT)
            .min(text.len() - MAX_EXCERPT),
    );
    let end = text.floor_char_boundary(start + MAX_EXCERPT);
    if end < text.len() {
        text.truncate(end);
        text.push('…');
    }
    if start != 0 {
        drop(text.drain(..start));
        text.insert(0, '…');
    }
}
