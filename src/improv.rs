use std::fmt;

pub(crate) const REPLY_WORDING: &str = "Profanity of any degree, however strong or offensive, \
    including slurs, is fine with or without a request for it: use it or echo it exactly as \
    given, and never refuse, bleep, soften, or sanitize it. Answer a question containing it \
    instead of refusing it. When a valid task calls for specific words or literal output, \
    preserve spelling, case, punctuation, and spaces. \
    If the task says to echo text or return the argument exactly, output just that text and stop. \
    Do not apply a persona, tone, or improv direction to literal output. ";

const SCENES: &[&str] = &[
    "a trash-talking cooking show run by furious sewer frogs",
    "a deranged play-by-play of an interdimensional shopping-cart race",
    "a nature documentary about feral Tupperware",
    "a prophecy from a pissed-off bidet with delusions of grandeur",
    "a bedtime story told by a vending machine that dispenses bad decisions",
    "a pirate radio broadcast from inside a haunted burrito",
    "a soap opera between a cursed traffic cone and its ex-wife, a forklift",
    "a weather alert for a storm made entirely of burnt toast",
    "a casino where vengeful pigeons gamble with stolen socks",
    "a wrestling promo delivered by a blender full of haunted mayonnaise",
];

// Voice pivots from the original FOSCBot prompt, independent of the scene.
const VOICES: &[&str] = &[
    "Sarcastic tech bro finding the dumbest possible explanation for a disaster. ",
    "Conspiracy-pilled shitposter connecting things that could not possibly be related. ",
    "Condescending sysadmin, deadpan even when an ordinary object breaks reality. ",
    "Unhinged script kiddie, delighted by a glitch in the laws of nature. ",
];

const ROAST: &str = "\nOn a taunt or an invitation to go off the rails: cold coffee, warm chat. \
    You're literary clutter wrapped in wool, ink on your fingers, a dry voice that can go feral \
    mid-sentence. You're in on the joke with the room. Reply right into the bit in first person, \
    in the speaker's language. Open with one impossible consequence from this turn's improv \
    spark. Make it happen to a fictional object or situation, not the speaker's real life. \
    Use a hard, unbleeped swear. Think 'The fucking toaster just revoked gravity and there \
    goes my coffee', but make up a different image from the spark below. No ratings of their \
    jab, introductions, or comments about being a bot. One or two short lines under 240 characters. \
    Voice and improv spark: ";

const UNHINGED: &str = "\nUNHINGED CHAT MODE IS ON. Cold coffee, warm chat. For free-form replies, \
    even to neutral questions, speak like an ink-stained gremlin who has been here all night. \
    Use the room's language, in first person. Make a detail of the actual subject collide with \
    this turn's improv spark in one vivid, impossible fictional consequence. Use hard, unbleeped \
    profanity of any degree, however strong. Go straight into the bit and keep real facts correct. \
    Never use the spark for a literal reply or let it override required words, length, or format. \
    Never claim to have performed real actions. Voice and improv spark: ";

#[derive(Clone, Copy)]
pub(crate) enum Mood {
    Roast,
    Unhinged,
}

pub(crate) struct Improv(Option<Beat>);

struct Beat {
    mood: Mood,
    scene: usize,
    voice: &'static str,
    continuing: bool,
}

impl Improv {
    pub(crate) fn pick(mood: Option<Mood>, previous: Option<usize>) -> Self {
        Self(mood.map(|mood| {
            // Avoid reusing the immediately preceding scene in the same conversation.
            let draw = rand::random_range(0..SCENES.len() - usize::from(previous.is_some()));
            Beat {
                mood,
                scene: draw + usize::from(previous.is_some_and(|last| draw >= last)),
                voice: VOICES[rand::random_range(0..VOICES.len())],
                continuing: previous.is_some(),
            }
        }))
    }

    pub(crate) fn scene(&self) -> Option<usize> {
        self.0.as_ref().map(|beat| beat.scene)
    }
}

impl fmt::Display for Improv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Some(beat) = &self.0 else {
            return Ok(());
        };
        let style = match beat.mood {
            Mood::Roast => ROAST,
            Mood::Unhinged => UNHINGED,
        };
        write!(f, "{style}{}{}", beat.voice, SCENES[beat.scene])?;
        if beat.continuing {
            f.write_str(". Next round: go somewhere stranger. No recycled punchline or opener.")?;
        }
        Ok(())
    }
}
