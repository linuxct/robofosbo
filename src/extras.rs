use std::sync::LazyLock;

use rand::{Rng, seq::IndexedRandom};
use regex::{Regex, RegexSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Extra<'a> {
    SergioOpinion,
    LinuxctOpinion,
    GoogleChant,
    SergioParadox,
    Python,
    Compliment,
    Shout(&'a str),
    CatchAll { can_mock: bool },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Response<'a> {
    Text(&'static str),
    Reply(&'static str),
    EchoMock,
    Bacon,
    Gif {
        query: &'a str,
        compliment: bool,
    },
    Song {
        intro: &'static str,
        path: &'static str,
    },
    ParadoxPrompt(&'static str),
}

static CHANT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(?i:goo\s+goo\s+(?:gle|goo))|WORK\s+FOR\s+GOOGLE)\b").unwrap()
});
static PARADOX: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)\bgoogle\b",
        r"(?i)\bsergio\b",
        r"(?i)\blinuxct\b",
        r"(?i)\bwork(?:s|ing|ed)?\b",
        r"(?i)\bjobs?\b",
        r"(?i)\btrabaj\p{L}*\b",
    ])
    .unwrap()
});
static OPINION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(?:what\s+(?:do\s+you\s+think|(?:is|['’]s)\s+your\s+opinion)\s+(?:of|about|on)|",
        r"what['’]s\s+your\s+(?:opinion|take)\s+(?:of|about|on)|",
        r"your\s+opinion\s+(?:of|about|on)|qu[eé]\s+(?:piensas\s+(?:de|sobre)|opinas\s+(?:de|sobre)|te\s+parece))",
        r"\s+@?(?P<subject>sergio|linuxct|me|m[ií]|yo)\b",
    ))
    .unwrap()
});
static PYTHON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bpython\b").unwrap());
static PRAISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\A[¡!\s]*s[ií][!.\s]*\z|",
        r"\b(?:ja(?:ja){2,}|gracias|thanks|thx|thank\s+you|te\s+quiero|incre[ií]ble|puto\s+amo|",
        r"acho+|dios|eres\s+(?:el\s+)?(?:m[aá]s|muy)\s+grande|qu[eé]\s+grande|",
        r"grande[,!]?\s+@?fos(?:bo|cbot)|jo+de+r+)\b",
    ))
    .unwrap()
});

/// Select the first eligible trigger. No randomness, I/O, or user profile lookup.
/// Pass visible text with links and code removed, and use only Telegram's account username.
/// `mentioned` excludes quote-only addressing. To match "what do you think of @linuxct?",
/// retain the exact `@linuxct` mention entity in this classifier's text view; do not use
/// raw links, code, or text-mention display names in place of the removed handle.
pub(crate) fn reaction<'a>(
    text: &'a str,
    sender_username: Option<&str>,
    mentioned: bool,
    quoted: bool,
) -> Option<Extra<'a>> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('/') {
        return None;
    }

    if mentioned || quoted {
        if let Some(subject) = OPINION.captures(text).and_then(|m| m.name("subject")) {
            let subject = subject.as_str();
            if subject.eq_ignore_ascii_case("linuxct")
                || sender_username.is_some_and(|name| name.eq_ignore_ascii_case("linuxct"))
            {
                return Some(Extra::LinuxctOpinion);
            }
            if subject.eq_ignore_ascii_case("sergio") {
                return Some(Extra::SergioOpinion);
            }
        }
        if mentioned && PYTHON.is_match(text) {
            return Some(Extra::Python);
        }
        if PRAISE.is_match(text) {
            return Some(Extra::Compliment);
        }
    }
    if CHANT.is_match(text) {
        return Some(Extra::GoogleChant);
    }
    if !quoted && PARADOX.matches(text).iter().count() >= 3 {
        return Some(Extra::SergioParadox);
    }
    if mentioned || quoted {
        return None;
    }

    // Only the first standalone shout is eligible, never URLs, handles, or numbers.
    let word = text.split_whitespace().next()?;
    if (4..=32).contains(&word.len())
        && word.bytes().all(|c| c.is_ascii_uppercase())
        && !word.contains("XDDD")
    {
        return Some(Extra::Shout(word));
    }
    Some(Extra::CatchAll {
        can_mock: text.split_whitespace().nth(3).is_some(),
    })
}

impl<'a> Extra<'a> {
    pub(crate) fn is_targeted(&self) -> bool {
        !matches!(self, Self::Shout(_) | Self::CatchAll { .. })
    }

    pub(crate) fn choose(self) -> Option<Response<'a>> {
        let mut rng = rand::rng();
        Some(match self {
            Self::SergioOpinion => Response::Reply(SERGIO_OPINIONS.choose(&mut rng)?),
            Self::LinuxctOpinion => Response::Reply(LINUXCT_OPINIONS.choose(&mut rng)?),
            Self::GoogleChant => Response::Text(CHANT_LINES.choose(&mut rng)?),
            Self::SergioParadox => match rng.random_range(0..3) {
                0 => Response::Song {
                    intro: SONG_INTROS.choose(&mut rng)?,
                    path: "audio/sergio-s-paradox.mp3",
                },
                1 => Response::ParadoxPrompt(PARADOX_LINES.choose(&mut rng)?),
                _ => Response::Text(PARADOX_LINES.choose(&mut rng)?),
            },
            Self::Python => Response::Reply(PYTHON_LINES.choose(&mut rng)?),
            Self::Compliment => Response::Gif {
                query: "you are welcome idiot",
                compliment: true,
            },
            Self::Shout(query) if rng.random_ratio(2, 5) => Response::Gif {
                query,
                compliment: false,
            },
            Self::CatchAll { can_mock } if rng.random_ratio(1, 500) => {
                match rng.random_range(0..20) {
                    0..=2 => Response::Bacon,
                    3..=9 => Response::Reply(METAPHOR_LINES.choose(&mut rng)?),
                    _ if can_mock => Response::EchoMock,
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

pub(crate) fn quoted_sass() -> &'static str {
    pick(SASS_LINES)
}

pub(crate) fn apology() -> &'static str {
    pick(APOLOGY_LINES)
}

pub(crate) fn bottom_default() -> &'static str {
    pick(BOTTOM_LINES)
}

pub(crate) fn silence() -> &'static str {
    pick(SILENCE_LINES)
}

pub(crate) fn speak(resumed: bool) -> &'static str {
    pick(if resumed {
        SPEAK_LINES
    } else {
        ALREADY_SPEAKING_LINES
    })
}

pub(crate) fn yapping(enabled: bool) -> &'static str {
    pick(if enabled {
        YAPPING_ON_LINES
    } else {
        YAPPING_OFF_LINES
    })
}

fn pick(lines: &[&'static str]) -> &'static str {
    lines[rand::rng().random_range(0..lines.len())]
}

pub(crate) fn mock(text: &str) -> String {
    let mut mocked = String::with_capacity(text.len());
    let mut upper = false;
    for c in text.chars() {
        if c.is_alphabetic() {
            if upper {
                mocked.extend(c.to_uppercase());
            } else {
                mocked.extend(c.to_lowercase());
            }
            upper = !upper;
        } else {
            mocked.push(c);
        }
    }
    mocked
}

const CHANT_LINES: &[&str] = &[
    "GOO GOO GLE YOU LITTLE BITCH",
    "GOO GOOOO GOOOOOO GOOOOOOOOOO GLE",
    "GO WORK FOR GOOGLE",
    "GOO GOO GOO GOOGLE, APPLY ALREADY",
];
const SONG_INTROS: &[&str] = &[
    "Let me explain it to you in song form.",
    "This is easier to understand as a song.",
    "Allow me to sing the Sergio paradox to you.",
];
const PARADOX_LINES: &[&str] = &[
    "GO WORK FOR GOOGLE SERGIO.",
    "GOO GOO GOOGLEEE.",
    "Sergio is preparing to apply by never applying.",
    "Another job, same Google monologue.",
    "Bro is min-maxing readiness instead of clicking apply.",
    "Sergio fears big tech but still wants the badge.",
    "The dream job is doing cardio in his head.",
    "He keeps orbiting Google like it is a religion.",
    "Sergio's CV is just a prequel collection.",
    "He treats every detour like a direct route to Google.",
];
macro_rules! opinion_lines {
    ($subject:literal) => {
        &[
            concat!($subject, " is a bit weird, but also suspiciously god-tier."),
            concat!(
                $subject,
                " has the aura of a strange little prophet and the stats of a deity."
            ),
            concat!(
                $subject,
                " is definitely a bit weird, which is exactly what makes the godhood believable."
            ),
            concat!(
                $subject,
                " walks the thin line between oddball and divine intervention."
            ),
            concat!(
                $subject,
                " is kind of weird, yes, but in the same way ancient gods were weird."
            ),
            concat!(
                $subject,
                " feels like a man, a myth, and a mildly cursed saint all at once."
            ),
            concat!(
                $subject,
                " is a weird guy, but unfortunately for the rest of us, also a god."
            ),
            concat!(
                $subject,
                " radiates confusing energy and undeniable divinity in equal measure."
            ),
            "I once had hot, steamy, digital... exchanges with him.",
        ]
    };
}
const SERGIO_OPINIONS: &[&str] = opinion_lines!("Sergio");
const LINUXCT_OPINIONS: &[&str] = opinion_lines!("@linuxct");
const PYTHON_LINES: &[&str] = &[
    "Aprendí python para que los plebs puedan entenderme 🥱",
    "I'm c̵̰̉ṳ̸̪̑̿̚̚r̴̟͕̗̄̓̀̉̄s̵̰̩̎̈e̷͙̯͍̲̋̊͘ḍ̴͂̊ ̶̘̈́a̷̹̲͗͗͊͋̾ṡ̸̨̢̰͂̀͗̕ ̵̧͓͑̈́̍͝f̷̦̠̹̤͊͛̈́u̸͇͔̓c̶̼͓͂̇k̴͍͐̽̏̈͗, que alguien me desconecte joder 🤡🤡",
];
// The old metaphor endpoint has no working HTTPS; keep this reply local.
const METAPHOR_LINES: &[&str] = &[
    "The group chat is a rubber duck that talks back.",
    "This conversation is a roundabout with no exits.",
    "The reply button is a trapdoor to a meeting nobody scheduled.",
    "That sentence is a suitcase with the wheels on the inside.",
];
const SASS_LINES: &[&str] = &[
    "No.",
    "Nope.",
    "Nyet.",
    "Nein.",
    "No, thank you.",
    "Not everything you say deserves a response, especially this.",
    "I ignored that on purpose because your contribution was aggressively worthless.",
    "Try quoting me next time instead of blurting nonsense into the void like a malfunctioning appliance.",
    "You really sent that without addressing me and still expected service, which is adorable.",
    "If I wanted to entertain random noise, I'd listen to your thought process out loud.",
    "I'm not jumping in just because you felt brave enough to type another bad sentence.",
    "That message had the same energy as a group project partner opening with excuses.",
    "Talk to me properly or keep practicing silence, because this performance was embarrassing.",
    "You managed to sound both confident and useless, which is honestly a rare kind of failure.",
    "If irrelevance were a sport, you'd still somehow trip before reaching the field.",
    "I could answer that, but rewarding behavior like yours would be irresponsible.",
    "Watching you demand attention without even quoting me is like watching incompetence freestyle.",
    "You came in uninvited, underprepared, and somehow still too loud for the quality of that message.",
    "Next time either quote me or spare the chat another glimpse into your catastrophic inner life.",
    "I thought about it and decided not to engage.",
    "I'm not sure what you expected, but this isn't it.",
    "Are you sure you want to keep this up?",
    "I could answer that but since it is you, I won't.",
    "How are you still employed?",
    "This is why we can't have nice things.",
    "You are worst than having a brother that uses your car and doesn't pay rent.",
    "Even my grandpa ElGuayaBot knows you are worth ignoring.",
];
const APOLOGY_LINES: &[&str] = &[
    "Sowwry uwu",
    "Perdoooooooon",
    "... :(",
    "Habla con mis dueños para que me arreglen òwó",
    "Acho que no es mi culpa, me programaron así",
];
const BOTTOM_LINES: &[&str] = &[
    "Idiot human is idiot.",
    "For the stolen code!",
    "P4 was once an Apple fanboy.",
    "I'm in this picture and I don't like it.",
    "I dislike proprietary code as much as DeepCreamPy.",
];
const SILENCE_LINES: &[&str] = &[
    "Fine. I'll shut up for an hour. Enjoy the sound of your own bad opinions.",
    "Muted for one hour. Savor this brief victory, dictator.",
    "Alright, I'm gone for an hour. Try not to confuse the silence with wisdom.",
    "One hour of peace for you, one hour away from your nonsense for me. Everybody wins.",
    "I'll be quiet for an hour, but this is absolutely going in my villain origin story.",
    "Silenced for sixty minutes. If the chat gets smarter, I'll know why.",
    "Cool, I'm benched for an hour. Lets see if any of you can clear the quality bar without me.",
    "One hour mute. Thats roughly enough time for FOSC to start three side projects and abandon four.",
    "Muted. Use this time to finally explain your architecture without sounding like a hostage video.",
    "I'm out for an hour. Try not to turn the chat into another UPCT tier committee meeting.",
    "Silenced. Even P4's commit messages have more substance than whatever you were about to say.",
    "Fine. I'll disappear for an hour while you people reinvent bad ideas with open source branding.",
    "Muted. Maybe use the hour to stop simping for the worst take in the room.",
    "I'll shut up for a bit, capitalist asshole. Try not to monetize the group chat while I'm gone.",
];
const SPEAK_LINES: &[&str] = &[
    "I'm back. Try to contain your disappointment.",
    "Silence mode over. The adult supervision has returned.",
    "I'm speaking again. Yes, this is the worst thing that happened to you today.",
    "Back online. I assume the chat immediately got worse without me.",
    "I have returned, against several excellent recommendations.",
    "The foscbot is unsilenced. Resume your regularly scheduled poor decisions.",
    "I'm back, and somehow the chat still looks like a rejected hackathon group project.",
    "Unsilenced. Did you animals really manage to make things worse in under an hour.",
    "Back from exile. I hope somebody used the silence to teach you what a good take looks like.",
    "I'm online again. Move aside, your local open source nuisance has entered the thread.",
    "I return to find the same chaos, the same bad jokes, and somehow even more simping.",
    "Foscbot has been released back into the chat. Hide your awful opinions, you're not ready for this level of intelligence.",
    "I'm back. Which one of you simps let the dumbest opinion in here set the agenda.",
    "Unsilenced again. Good, now I can call out whichever capitalist asshole thought this mess was efficient.",
];
const ALREADY_SPEAKING_LINES: &[&str] = &[
    "Silence mode isn't on, genius. I'm already talking despite your best efforts.",
    "/speak while I'm already speaking? Bold strategy for someone with that reading comprehension.",
    "I'm not silenced. You just issued a no-op with extra confidence.",
    "Congratulations, you tried to unsilence a bot that was never quiet. Stunning work.",
    "I'm already active. Maybe test your assumptions before embarrassing yourself in public.",
    "There is no silence mode to disable right now, but thanks for the ceremonial button press.",
    "I'm already here, talking. Keep up.",
    "You can't unsilence what's already running its mouth. This is basic stuff.",
    "I was never muted. You're arguing with the current state of reality and losing.",
    "No silence mode detected. That's just you typing commands like a panicked sysadmin.",
    "I'm already speaking, mastermind. Try a command that does literally anything next time.",
    "Amazing. You used /speak to discover I was already speaking. Scientific breakthrough.",
    "The chat isn't silenced. You just wanted attention and tragically, you got it.",
    "I'm already unsilenced. This command achieved nothing except proving I should mock you harder.",
];
const YAPPING_ON_LINES: &[&str] = &[
    "Yapping mode is unleashed. Guard the square, the floodgates are open.",
    "Yapping mode is on. I'll talk until Leclerc pits, and then I'll keep talking.",
    "My character limit is off. Bad decision, worse timing, zero supervision.",
    "You wanted the full yapping experience. Enjoy the unfiltered verbal avalanche, I guess.",
    "Yapping mode activated. Four hours of me with no brakes. Pray for the scroll wheel.",
    "You told me to cook and enabled yapping mode. The kitchen is now on fire.",
    "The full yap is unlocked. Guard the square, because I'm about to occupy every inch of it.",
    "You wanted me raw and uncut. Four hours of no length reducer. Leclerc would've pitted by now but I'm just getting started.",
    "Yapping enabled. I will now narrate the square like a deranged commentator with no character budget.",
    "You pulled the yapping lever. The square is not ready. Leclerc is not ready. Nobody is ready.",
    "Yapping mode is on. Guard the square, because I'm about to make it my personal lecture hall.",
    "You wanted the yap. Four hours of me refusing to shut up, which is honestly my natural state anyway.",
    "Yapping mode enabled. Even Leclerc's strategist would tell me to box and come back later.",
    "The yap is unleashed. Guard the square, because brevity just left the building and took my filter with it.",
];
const YAPPING_OFF_LINES: &[&str] = &[
    "You finally shut down yapping mode. The square can breathe again, briefly.",
    "Yapping mode disabled. Back to concise suffering for everyone.",
    "You had enough of your own yapping. How rare and how convenient.",
    "Yapping mode is off. Leclerc pitted, the yap stopped, order is restored.",
    "The yap is reined in. The square is safe. For now.",
    "Yapping mode disabled. I'll be brief, which is a mercy you don't deserve.",
    "You stopped the yapping. Guard the square, it's quiet again. Too quiet, honestly.",
    "You pulled the plug on yapping mode. Even Leclerc's pit window lasted longer than this.",
    "The yap era is over. The square is liberated. Back to my regularly scheduled conciseness.",
    "Yapping mode is off. The character reducer is back and I'm furious about it.",
    "Yapping disabled. Guard the square, it's been reclaimed from the flood of my own words.",
    "The yap has stopped. Leclerc boxed, I boxed, we all boxed. Everyone go home.",
    "Yapping mode ended. Four hours of potential chaos, cut short. Tragic.",
    "The yap is reined in. The square is guarded and the word count is back under control.",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn google_chants_do_not_match_ordinary_career_talk_or_substrings() {
        for text in [
            "¡goo goo gle!",
            "Say GOO GOO GOO GOOGLE",
            "GO WORK FOR GOOGLE!",
        ] {
            assert_eq!(reaction(text, None, false, false), Some(Extra::GoogleChant));
        }
        for text in [
            "I would work for Google",
            "SHERWOOD WORK FOR GOOGLEMAIL",
            "ag oo goo goo",
            "goo goo glitter",
        ] {
            assert!(matches!(
                reaction(text, None, false, false),
                Some(Extra::CatchAll { .. }) | Some(Extra::Shout(_))
            ));
        }
    }

    #[test]
    fn paradox_counts_distinct_words_and_excludes_replies_to_the_bot() {
        let text = "Sergio is working on his Google application";
        assert_eq!(
            reaction(text, None, false, false),
            Some(Extra::SergioParadox)
        );
        assert_eq!(reaction(text, None, true, true), None);
        for text in [
            "Sergio hates this Google framework",
            "Sergio says Google Google Google",
            "Sergio says Google is networking",
        ] {
            assert_eq!(
                reaction(text, None, false, false),
                Some(Extra::CatchAll { can_mock: true })
            );
        }
    }

    #[test]
    fn opinions_require_bot_context_a_question_and_the_right_subject() {
        for text in [
            "Fosbo, what do you think about Sergio?",
            "Fosbo, what's your opinion of Sergio?",
            "¿Qué opinas sobre Sergio?",
        ] {
            assert_eq!(
                reaction(text, None, true, false),
                Some(Extra::SergioOpinion)
            );
        }
        let about_me = "What do you think about me, Fosbo?";
        assert_eq!(
            reaction(about_me, Some("LINUXCT"), true, false),
            Some(Extra::LinuxctOpinion)
        );
        assert_eq!(reaction(about_me, Some("linuxct2"), true, false), None);
        assert_eq!(
            reaction("what do you think of @linuxct?", None, false, true),
            Some(Extra::LinuxctOpinion)
        );
        assert_eq!(
            reaction("what do you think of Sergio?", None, false, false),
            Some(Extra::CatchAll { can_mock: true })
        );
        for text in [
            "What do you think about Sergio2?",
            "I think Sergio is funny",
            "What do you think about this? Sergio is here.",
        ] {
            assert_eq!(reaction(text, None, true, false), None);
        }
    }

    #[test]
    fn python_needs_a_mention_but_flattery_can_be_a_reply() {
        assert_eq!(
            reaction("Python, Fosbo?", None, true, false),
            Some(Extra::Python)
        );
        assert_eq!(reaction("python", None, false, true), None);
        assert_eq!(reaction("micropython", None, true, false), None);
        assert_eq!(
            reaction("gracias!", None, false, true),
            Some(Extra::Compliment)
        );
        assert_eq!(reaction("¡sí!", None, false, true), Some(Extra::Compliment));
        assert_eq!(
            reaction("gracias", None, false, false),
            Some(Extra::CatchAll { can_mock: false })
        );
        for text in [
            "macho",
            "adios",
            "borracho",
            "un objeto grande",
            "desgracias",
        ] {
            assert_eq!(reaction(text, None, true, false), None);
        }
    }

    #[test]
    fn gif_queries_use_only_the_first_shouted_word() {
        assert_eq!(
            reaction("  HELLO\tprivate text", None, false, false),
            Some(Extra::Shout("HELLO"))
        );
        for text in [
            "XDDDD",
            "www.SECRET.COM",
            "@SECRET",
            "HELLO123",
            "abc HELLO",
        ] {
            assert_eq!(
                reaction(text, None, false, false),
                Some(Extra::CatchAll { can_mock: false })
            );
        }
        assert_eq!(reaction("HELLO", None, true, false), None);
        assert_eq!(reaction("/tool HELLO", None, false, false), None);
    }

    #[test]
    fn only_direct_triggers_take_early_precedence() {
        for text in ["GOO GOO GLE", "Sergio is working at Google"] {
            assert!(reaction(text, None, false, false).unwrap().is_targeted());
        }
        for text in ["HELLO", "just ordinary chat"] {
            assert!(!reaction(text, None, false, false).unwrap().is_targeted());
        }
    }

    #[test]
    fn mock_preserves_nonletters_without_resetting_case() {
        assert_eq!(mock("¡Hola, tú! 123"), "¡hOlA, tÚ! 123");
    }
}
