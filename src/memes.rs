use std::sync::LazyLock;

use regex::{Regex, RegexSet};

use self::Content::{
    CaptionedPhoto, CaptionedVideo, Code, Photo, Sequence, Sticker, Text, Video, Voice,
};
use self::Pool::{Single, Uniform, Weighted};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Content {
    Text(&'static str),
    Code(&'static str),
    Sticker(&'static str),
    Photo(&'static str),
    CaptionedPhoto(&'static str, &'static str),
    Video(&'static str),
    CaptionedVideo(&'static str, &'static str),
    Voice(&'static str),
    Sequence(&'static [Content]),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Reaction {
    pub(crate) content: Content,
    pub(crate) cooldown: Option<Cooldown>,
    pub(crate) reply: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Cooldown {
    Ipad,
    WorksOnMyMachine,
}

#[derive(Clone, Copy)]
enum Pool {
    Single(Content),
    Uniform(&'static [Content]),
    Weighted(f64, Content, Content),
}

impl Pool {
    fn choose(self) -> Content {
        match self {
            Single(content) => content,
            Uniform(choices) => choices[rand::random_range(0..choices.len())],
            Weighted(chance, first, second) => {
                if rand::random_bool(chance) {
                    first
                } else {
                    second
                }
            }
        }
    }

    fn roll(self, chance: f64) -> Option<Content> {
        (chance == 1.0 || rand::random_bool(chance)).then(|| self.choose())
    }
}

macro_rules! commands {
    ($($name:literal => $description:literal, $pool:expr;)+) => {
        pub(crate) const COMMANDS: &[(&str, &str)] = &[
            $(($name, $description),)+
        ];

        fn command_pool(name: &str) -> Option<Pool> {
            match name {
                $($name => Some($pool),)+
                _ => None,
            }
        }
    };
}

commands! {
    "boi" => "Send a random boi sticker", BOI;
    "coronashark" => "Send the coronashark sticker",
        Single(Sticker("CAACAgQAAxkBAAI4_l59L095Ep-xxos5f_7KBYkVlbu5AAKcBgACL9trAAF-dsaP9FZw_hgE"));
    "nope" => "Send the nope video", NOPE;
    "p4cock" => "Send the p4cock sticker",
        Single(Sticker("CAACAgQAAxkBAAMvXn0csAE-VH1a5YlL_C3y_uvmyhoAAk4DAAIv22sAAQYHFmm8oYuhGAQ"));
    "raniilove" => "Send the raniilove sticker",
        Single(Sticker("CAACAgEAAxkBAAMyXn0ejAABhNQUUOtuxi41w8zpW1kbAAKNAAM4DoIRRihUBMGXYkoYBA"));
    "sad" => "Send the sad sticker", SAD;
    "succ" => "Send a succ video", Weighted(0.7, SUCC, SUCC_WITH_TEETH);
    "upct" => "Send the UPCT sticker", Single(UPCT);
    "want" => "Send a random want sticker", WANT;
}

pub(crate) fn command(name: &str) -> Option<Content> {
    command_pool(name).map(Pool::choose)
}

struct Rule {
    pattern: &'static str,
    pool: Pool,
    chance: f64,
    guard: Option<fn(&str, bool) -> bool>,
    cooldown: Option<Cooldown>,
    reply: bool,
}

impl Rule {
    const fn new(pattern: &'static str, pool: Pool) -> Self {
        Self {
            pattern,
            pool,
            chance: 1.0,
            guard: None,
            cooldown: None,
            reply: false,
        }
    }

    const fn probability(mut self, chance: f64) -> Self {
        self.chance = chance;
        self
    }

    const fn when(mut self, guard: fn(&str, bool) -> bool) -> Self {
        self.guard = Some(guard);
        self
    }

    const fn cooldown(mut self, cooldown: Cooldown) -> Self {
        self.cooldown = Some(cooldown);
        self
    }

    const fn reply(mut self) -> Self {
        self.reply = true;
        self
    }
}

// The first eligible rule wins. A failed probability roll does not try later rules.
const RULES: &[Rule] = &[
    Rule::new(r"(?i)\Abased\z", Single(Video("based_department.mp4"))).probability(0.2),
    Rule::new(r"(?i)\b(?:bill\s+gates|microsoft)\b", BILL_GATES),
    Rule::new(r"(?i)\bbl[aå]haj\b", BLAHAJ),
    Rule::new(
        r"(?i)\barch(?:linux)?\b",
        Single(Code("Btw I run on Arch Linux.")),
    )
    .probability(0.4)
    .reply(),
    Rule::new(
        r"(?i)\b(?:skill\s+issue|git\s+gud|get\s+good|issue\s+de\s+skill|works\s+as\s+intended|no\s+puedo\s+m[aá]s|no\s+puc\s+m[eé]s)\b",
        SKILL_ISSUE,
    )
    .probability(0.6)
    .reply(),
    Rule::new(
        r"(?i)\bcagaste\b",
        Uniform(&[Photo("cagastegoku.jpg"), Photo("cagasteshark.jpg")]),
    ),
    Rule::new(
        r"(?i)\b(?:congrats|congratulations)\b",
        Single(Sticker("CAACAgIAAxkBAAEEZYRiTrRMXTzG543N43iKgLsPlyK_1wACwwcAAhhC7gjyFcEHatcw1CME")),
    )
    .reply(),
    Rule::new(r"(?i)\b(?:pobres|dineros)\b", Single(Video("dineros.mp4"))),
    Rule::new(
        r"(?i)\bespaña\b",
        Single(Sticker("CAACAgQAAxkBAAJWPF6i8ixK0-SqAayKyCdmHYcYFix3AAIhAAN87RspJn8XTAs-3tUZBA")),
    )
    .probability(0.4),
    Rule::new(
        r"(?i)\belegant\b",
        Single(CaptionedVideo(
            "elegant.mp4",
            "Elegance is achieved when all that is superfluous has been discarded and the human being discovers simplicity and concentration: the simpler and more sober the posture, the more beautiful it will be.",
        )),
    )
    .when(|text, has_link| !has_link && !URL.is_match(text)),
    Rule::new(r"(?i)\b(?:elon|musk)\b", ELON_MUSK),
    Rule::new(r"(?i)\b(?:for\s+our\s+stolen\s+code|f?orks)\b", ORKS).probability(0.8),
    Rule::new(
        r"(?i)\bgo+\s+a+h+e+a+d+\b",
        Single(CaptionedVideo(
            "goahead.mp4",
            "SSSSSSSSSSSUCK YOUR OWN COCKKKKK",
        )),
    )
    .probability(0.8),
    Rule::new(r"(?i)\bfucking\s+ice\b", ICE),
    Rule::new(r"(?i)\b(?:ice|hielo|cold)\b", ICE).probability(0.8),
    Rule::new(
        r"(?i)\bipads?\b",
        Uniform(&[
            CaptionedPhoto("ipad.png", "tEnGo Un IpAd"),
            Voice("audio/ipad.ogg"),
        ]),
    )
    .cooldown(Cooldown::Ipad),
    Rule::new(r"(?i)\bje(?:\s?je)*\b", JEJE),
    Rule::new(r"(?i)\bjonardo\b", JONARDO),
    Rule::new(
        r"\bKISS\b",
        Single(Text("Keep it simple, and don't be a dick, bro. 🤗")),
    )
    .probability(0.8),
    Rule::new(
        r"(?i)\b(?:lgtm|ship\s+it|approved|merg[eé]alo|merge\s+it)\b",
        LGTM,
    )
    .probability(0.4)
    .reply(),
    Rule::new(
        r"(?i)\b(?:elantro|lantra)\b",
        Single(CaptionedPhoto("lantra.jpg", "Elantro")),
    ),
    Rule::new(r"\ALET['’]?S\z", LETS),
    Rule::new(r"(?i)\Alet['’]?s\s+fuckin(?:g|['’])?\s+go\b", LETS_GO),
    Rule::new(
        r"(?i)\b(?:so\s+sad|ligma|p4cock)\b",
        Weighted(
            0.75,
            Voice("audio/ligma_soft.ogg"),
            Voice("audio/ligma_hard.ogg"),
        ),
    ),
    Rule::new(r"(?i)\b(?:meg(?:a|ra)tron|tronco)\b", MEGATRON),
    Rule::new(
        r"(?i)\b(?:monke|monos|puto\s+mono)\b",
        Single(CaptionedVideo("monke.mp4", "RETURN. TO. MONKE.")),
    ),
    Rule::new(r"(?i)\bnfts?\b", NFT).probability(0.6),
    Rule::new(r"\bNICE\b", Single(Video("nice.mp4"))).probability(0.7),
    Rule::new(r"(?i)\bnginx\b", Single(Photo("nginx.jpg"))).probability(0.4),
    Rule::new(r"\ANO(?:PE)?\z", NOPE).probability(0.5),
    Rule::new(r"(?i)\bnvidia\b", Single(Video("nvidia.mp4"))).probability(0.4),
    Rule::new(r"\bREE+\b", Single(Video("ree.mp4"))),
    Rule::new(r"(?i)\brgb\b", Single(Text("eL rGb n0 Da FpS"))),
    Rule::new(r"(?i)\bsad\b", SAD).probability(0.6),
    Rule::new(
        r"(?i)\A(?:source|sauce|saus)\??\z",
        Uniform(&[Photo("source.jpg"), Photo("source_chad.jpg")]),
    ),
    Rule::new(r"(?i)\be?ste\s+men\b", Single(Photo("stemen.jpg"))),
    Rule::new(r"(?i)\bstonks\b", Single(Video("stonks.mp4"))).probability(0.4),
    Rule::new(
        r"\A(?:SUCC|SAC)\z|(?i:\ba\s+(?:chuparla|mamarla)\b)",
        Uniform(&[SUCC, SUCC_WITH_TEETH]),
    ),
    Rule::new(r"(?i)\bsynology\b", Single(Text("Shitn0plogy"))).reply(),
    Rule::new(
        r"(?i)\b(?:works\s+on\s+my\s+machine|cannot\s+reproduce|can['’]t\s+reproduce|en\s+mi\s+m[aá]quina\s+va)\b",
        MACHINE,
    )
    .cooldown(Cooldown::WorksOnMyMachine)
    .reply(),
    Rule::new(NO_ME_PASA, MACHINE)
        .when(|text, _| {
            NO_ME_PASA_MATCHES
                .find_iter(text)
                .any(|matched| !NO_ME_PASA_OBJECT.is_match(&text[matched.end()..]))
        })
        .cooldown(Cooldown::WorksOnMyMachine)
        .reply(),
    Rule::new(r"(?i)\btesla\b", Single(Video("sergio_model3.mp4"))),
    Rule::new(
        r"(?i)\b(?:cock\s+and\s+balls?\s+torture|cum\s+blast\s+me|cbt)\b",
        TORTURE,
    ),
    Rule::new(
        r"(?i)\b(?:blya+t+|tra+[kc]to+r+|блядь|трактор)\b",
        Uniform(&[Video("bueno_flipao.mp4"), Video("traktor.mp4")]),
    ),
    Rule::new(r"(?i)\bupct\b", UPCT_REACTION)
        .when(|text, _| !UPCT_COMMAND.is_match(text)),
    Rule::new(r"(?i)\buwu\b", UWU).probability(0.3),
    Rule::new(r"(?i)\b[bv]ueling\b", VUELING),
    Rule::new(r"(?i)\b(?:volar|avi[oó]n)\b", VUELING).probability(0.4),
    Rule::new(r"\AWA+G+H+!*\z", ORKS),
    Rule::new(
        r"\A(?:YES|SI|SÍ)\z",
        Single(Sticker("CAACAgQAAxkBAAI5HF59wcwDyRdwkEU3m_4CMMoz06CwAAKvAwACSy1sAAHbWFZ7iah6TRgE")),
    )
    .probability(0.5),
];

const NO_ME_PASA: &str = r"(?i)\bno\s+me\s+pasa\b";
static PATTERNS: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new(RULES.iter().map(|rule| rule.pattern)).expect("valid meme patterns")
});
static NO_ME_PASA_MATCHES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(NO_ME_PASA).expect("valid no me pasa pattern"));
static NO_ME_PASA_OBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\A\s+(?:el|la|los|las|un|una|ni|de)\b").expect("valid object pattern")
});
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:https?://|www\.)\S+").expect("valid URL pattern"));
static UPCT_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)/upct\b").expect("valid command pattern"));

fn matching_rule(text: &str, has_link: bool) -> Option<&'static Rule> {
    let text = text.trim();
    PATTERNS
        .matches(text)
        .into_iter()
        .map(|index| &RULES[index])
        .find(|rule| rule.guard.is_none_or(|guard| guard(text, has_link)))
}

pub(crate) fn reaction(text: &str, has_link: bool) -> Option<Reaction> {
    let rule = matching_rule(text, has_link)?;
    Some(Reaction {
        content: rule.pool.roll(rule.chance)?,
        cooldown: rule.cooldown,
        reply: rule.reply,
    })
}

fn sticker_rule(set_name: Option<&str>, emoji: Option<&str>) -> Option<(Pool, f64)> {
    match (set_name, emoji?) {
        (Some("foscupct"), "😚") => Some((HEY_BRO, 0.5)),
        (_, "🥶" | "🧊" | "❄" | "❄️") => Some((ICE, 0.8)),
        (_, "😔" | "😢" | "😞" | "😭") => Some((SAD, 0.6)),
        _ => None,
    }
}

pub(crate) fn sticker_reaction(set_name: Option<&str>, emoji: Option<&str>) -> Option<Content> {
    let (pool, chance) = sticker_rule(set_name, emoji)?;
    pool.roll(chance)
}

const HEY_BRO: Pool = Single(Photo("heybroniced.jpg"));
const ICE: Pool = Single(Video("ice.mp4"));
const NOPE: Pool = Single(Video("nope.mp4"));
const ORKS: Pool = Single(Video("orks.mp4"));
const SAD: Pool = Single(Sticker(
    "CAACAgQAAxkBAAI5DF59uqkJYnqzc5LcnEC_bdp0rerIAAJsAwACmOejAAG_qYNUT_L_exgE",
));
const SUCC: Content = Video("succ.mp4");
const SUCC_WITH_TEETH: Content = Video("succ_with_teeth.mp4");
const UPCT: Content =
    Sticker("CAACAgQAAxkBAAJNW16eEHOauvBkLuaD-jL95s86vn2qAAJuAwACmOejAAEys6bCdTOD7RgE");
const UPCT_ALT: Content =
    Sticker("CAACAgQAAxkBAAJNXV6eEJLQHwl-8el7YOYYJUF9l8ymAAJZAgACkNStBjfoiv3ywvd8GAQ");
const UPCT_TEXT: Content = Text("cAmPuS dE eXcElEnCiA iNtErNaCiOnAl");
const UPCT_REACTION: Pool = Weighted(
    0.8,
    Sequence(&[UPCT, UPCT_TEXT]),
    Sequence(&[UPCT_ALT, UPCT_TEXT]),
);
const VUELING: Pool = Single(Sequence(&[
    Text("Did some carbon based life form just mention..."),
    Sticker("CAACAgQAAxkBAAJJpl6bSONlqhE0C21-0T9V9YHxfqPKAAKZBgACL9trAAHwqRcYUmB_gRgE"),
]));

const LGTM: Pool = Uniform(&[
    Code("LGTM: Looks Good To Morons."),
    Code("Approved by vibes. What could possibly go wrong."),
    Code("Ship it. I'm sure prod enjoys surprises."),
    Code("Another merge powered by confidence instead of evidence."),
]);
const MACHINE: Pool = Uniform(&[
    Code("Ah yes, the internationally recognized standard: your laptop."),
    Code("Works on your machine is not a deployment strategy, genius."),
    Code("Congrats on shipping to localhost."),
    Code("Incredible. The bug respects your hardware personally."),
]);
const MEGATRON: Pool = Uniform(&[
    Video("megatron_cbt_experience.mp4"),
    Video("megatron_cbt_immediate.mp4"),
]);
const NFT: Pool = Uniform(&[
    Photo("nft.jpg"),
    Photo("nftoad.jpg"),
    Photo("nftractor.jpg"),
    Photo("nftattoo.jpg"),
    Photo("nftu.png"),
]);
const SKILL_ISSUE: Pool = Uniform(&[
    Code("Skill issue."),
    Code("Massive user diff."),
    Code("You lost to basic reality again."),
    Code("That sounds like a you problem with extra ceremony."),
]);
const TORTURE: Pool = Uniform(&[
    Video("cbt_explanation.mp4"),
    Sequence(&[Text("And make it snappy"), Video("conke.mp4")]),
    Video("megatron_cbt_experience.mp4"),
    Video("megatron_cbt_immediate.mp4"),
]);

const BILL_GATES: Pool = Uniform(&[
    Sticker("CAACAgQAAxkBAAI7GV6AjQuBNOLeYNKM1SBiRWB7tnuiAAIVDgAC_wRTAAGOgxwVhlJSlBgE"),
    Sticker("CAACAgIAAxkBAAI7G16AkmXDeUy_ub_bezQ1rCEoQJhaAAKEBwACYyviCdnd2EStFD0DGAQ"),
    Sticker("CAACAgIAAxkBAAI7HV6AkohZo2o9brFBO2wXVaZw7WusAAKRBwACYyviCcQ168JPLJQxGAQ"),
    Sticker("CAACAgIAAxkBAAI7H16AkqTrAQ7RuRodfkDnR22FgHi5AAKXBwACYyviCdpCtHXzTycRGAQ"),
    Sticker("CAACAgIAAxkBAAI7IV6AkqefjL2tvmJFtmVg04eF3YLsAAKPBwACYyviCR9FAgcEOrD5GAQ"),
    Sticker("CAACAgIAAxkBAAI7I16Akqs0MGoJKRvozewtn8rD-s-BAAKYBwACYyviCTG5W40KakR2GAQ"),
    Sticker("CAACAgIAAxkBAAI7Jl6Akxqjt-lLYrVUo5I4NjgNaNigAAKDBwACYyviCX-4JBrvWaA3GAQ"),
]);

const BLAHAJ: Pool = Uniform(&[
    Sticker("CAACAgIAAxkBAAI5bF594zvXetBu_fXNlzGdlYQT_OLUAAKnDwAC6NbiEtMAAXmxqEjqNRgE"),
    Sticker("CAACAgIAAxkBAAI5bV594zuW5LFY5lap1LzE3-1Ld831AAKoDwAC6NbiErX0KrBKBbo-GAQ"),
    Sticker("CAACAgIAAxkBAAI5dF594z2bIU_bNYQpHg0SKYfWRyZJAAKvDwAC6NbiEha0sCe1JYCaGAQ"),
    Sticker("CAACAgIAAxkBAAI5c1594z2iAAGUc_4z4itqbsTt86st_wACqw8AAujW4hK3-pMtZGAoUBgE"),
    Sticker("CAACAgIAAxkBAAI5b1594zxyl3s0joh4YKujn0VrqHukAAKqDwAC6NbiEhvGxsrcJVXAGAQ"),
    Sticker("CAACAgIAAxkBAAI5cl594z3xP0GdgNHrF_ceKQZuj9veAAKsDwAC6NbiEsBF-qdfxEwRGAQ"),
    Sticker("CAACAgIAAxkBAAI5cF594zwlZoChfffIsnuHrJWqdcCjAAKuDwAC6NbiEnS1zuDiWOt3GAQ"),
    Sticker("CAACAgIAAxkBAAI5dl594z4qx7tyTQuMhDESwKw7vzDAAAKxDwAC6NbiEp5U_nAi9RevGAQ"),
    Sticker("CAACAgIAAxkBAAI5cV594zxpC3tzx5UILe-0IPk8bsE4AAKtDwAC6NbiErjcBpL_LqYUGAQ"),
    Sticker("CAACAgIAAxkBAAI5d1594z7iO9OQWSX5tH8ibObyT9kBAAKyDwAC6NbiEofgG9qvAamUGAQ"),
    Sticker("CAACAgIAAxkBAAI5dV594z6GQq79M5IQqlmyVlN764gdAAKwDwAC6NbiEmXy9GvRv6IMGAQ"),
    Sticker("CAACAgIAAxkBAAI5bl594zusYQABRBEnY9BSrUAFFLXJ3wACqQ8AAujW4hLEc6S4DolrBhgE"),
    Sticker("CAACAgIAAxkBAAI5hF595Fj0eLynt4F6cB-Y1ZpMq3NlAAKzDwAC6NbiEkc3sur5QD78GAQ"),
    Sticker("CAACAgIAAxkBAAI5hV595FisbWIsHSlRGUEDuKD5ck6LAAK0DwAC6NbiEsEKIzk2z9sgGAQ"),
    Sticker("CAACAgIAAxkBAAI5il595FqU3wtBMc_NOc-I61FdWOcjAAK4DwAC6NbiEpLohASvMx9tGAQ"),
    Sticker("CAACAgIAAxkBAAI5iV595FnbYl0D2wq7jn7hYhSB0KfyAAK5DwAC6NbiEprTyTPl54pPGAQ"),
    Sticker("CAACAgIAAxkBAAI5iF595FlThTN-p9rqkmbe-OSf2tIAA7oPAALo1uIS1Z4MceBsiQgYBA"),
    Sticker("CAACAgIAAxkBAAI5jV595FuzjzftvX77_8NfBBhX4wPMAAK8DwAC6NbiEuome0j3MAXeGAQ"),
    Sticker("CAACAgIAAxkBAAI5i1595FozOBbqurRPjZkz8xrYFLlTAAK3DwAC6NbiEiB5CLFVvu1AGAQ"),
    Sticker("CAACAgIAAxkBAAI5kF595FuJlWES8C7odBM-fi6ltHhDAAK-DwAC6NbiEuD27wGVbvsrGAQ"),
    Sticker("CAACAgIAAxkBAAI5hl595FiHxz3_XAABrNYAAV34Xb2L_j0AArUPAALo1uISfJZG5bVRL0kYBA"),
    Sticker("CAACAgIAAxkBAAI5jF595FpBj5H1P1A53AdicBzpnq3IAAK7DwAC6NbiEoMqUtUVRc0SGAQ"),
    Sticker("CAACAgIAAxkBAAI5j1595Fs9ZymnHEMPaylJeB3vVp1cAAK9DwAC6NbiEhqv9ZuydzrUGAQ"),
    Sticker("CAACAgIAAxkBAAI5h1595FnW9ceEuWSDFI5ens7QCa6FAAK2DwAC6NbiEm3K86PRpSCMGAQ"),
    Sticker("CAACAgIAAxkBAAI5nF595LEOEOJ1eRlCaYezmvJLN11kAAK_DwAC6NbiEp79tW2n3igbGAQ"),
    Sticker("CAACAgIAAxkBAAI5nV595LEHx9awv6UzyfnSjLyh1R9uAALADwAC6NbiEv8vHdNLpSarGAQ"),
    Sticker("CAACAgIAAxkBAAI5ol595LPCGvehuPDf-5bWnTBuTEgfAALEDwAC6NbiEnU-Wh_y6lYMGAQ"),
    Sticker("CAACAgIAAxkBAAI5o1595LNo3SUlKX-bxeDkFuMnmjg-AALDDwAC6NbiEoKgg2XurKSlGAQ"),
    Sticker("CAACAgIAAxkBAAI5pF595LN-QTgWl7S1RW3mgMcgogW7AALHDwAC6NbiErYIN3J2nQHAGAQ"),
    Sticker("CAACAgIAAxkBAAI5p1595LTIu3DC3henBMoW9qOy_oDpAALJDwAC6NbiEuxpaM8d808JGAQ"),
    Sticker("CAACAgIAAxkBAAI5oF595LLjA96eQlBhrZriZ6yCjD9gAALGDwAC6NbiEpWa1_GVUJBGGAQ"),
    Sticker("CAACAgIAAxkBAAI5n1595LJkLfSb14boHN-Rp_AwJQp_AALCDwAC6NbiEivj2YQT54MRGAQ"),
    Sticker("CAACAgIAAxkBAAI5nl595LHVIMSZSgenJc3vaUE7BxjmAALBDwAC6NbiEqXiIE3FUu-DGAQ"),
    Sticker("CAACAgIAAxkBAAI5oV595LKzfv5_8M-D496e2rhftNT9AALFDwAC6NbiEvTBjYrm8N96GAQ"),
    Sticker("CAACAgIAAxkBAAI5pl595LNpWhkzUXQ_yh3GT5Ikfm84AALIDwAC6NbiEmFiX-Lvy7vrGAQ"),
    Sticker("CAACAgIAAxkBAAI5qV595LWjQdTVXtQpqawatroPk__7AALMDwAC6NbiEkoSlCN8O7KdGAQ"),
    Sticker("CAACAgIAAxkBAAI5qF595LRyI-3cunhHD-CUZ1IM2Ku8AALKDwAC6NbiEvmAF_7XoCYTGAQ"),
    Sticker("CAACAgIAAxkBAAI5ql595LWQ7XvK70ghpTZSrNMiTl7BAALLDwAC6NbiEppFzKtgf6JyGAQ"),
]);

const ELON_MUSK: Pool = Uniform(&[
    Sticker("CAACAgIAAxkBAAECGX9gWyite1lkgqD944zLdk31Cn_MbQACmggAAnlc4gmF6N5K1J_nix4E"),
    Sticker("CAACAgIAAxkBAAECGYFgWyjJmDQFzVqaqbVq51qNgq-iYAACgggAAnlc4gndXhh_OFD8Rx4E"),
    Sticker("CAACAgIAAxkBAAECGYFgWyjJmDQFzVqaqbVq51qNgq-iYAACgggAAnlc4gndXhh_OFD8Rx4E"),
    Sticker("CAACAgIAAxkBAAECGYFgWyjJmDQFzVqaqbVq51qNgq-iYAACgggAAnlc4gndXhh_OFD8Rx4E"),
    Sticker("CAACAgIAAxkBAAECGYtgWyj4FPWvacn18y11asl4Qq8rZgAC7wgAAnlc4gnztBdi0FWsRh4E"),
    Sticker("CAACAgIAAxkBAAECGY1gWyj6c-QMcGzNPWtfiGaPZE0WcwACkggAAnlc4glg2uUwtwJdvR4E"),
]);

const JEJE: Pool = Uniform(&[
    Sticker("CAACAgIAAxkBAAI5Dl59vPOH6MA6Uzua49AHRz-q5mMUAAIKAQACMNSdEVZUV2nGbrlvGAQ"),
    Sticker("CAACAgQAAxkBAAI5EF59vUKLQ46GEgbuzhY0O5r3HyauAAJKAQACqCEhBntEKK5RNh4XGAQ"),
    Sticker("CAACAgIAAxkBAAI5El59vYqk6ywiJOKdXzXNe2gsPL2gAAL2AwACierlB263K9ogJ_bwGAQ"),
    Sticker("CAACAgIAAxkBAAI5FF59vZFmQWYDsTaj4X9GJl9bPAbEAAJBAQAC-YQfHIsWbGjJcnqnGAQ"),
    Sticker("CAACAgQAAxkBAAI5Fl59vb9993hlyxnbQ_VEZlEMqzymAAI7AgACMo1bAAEaE0PNwutkzBgE"),
    Sticker("CAACAgIAAxkBAAI5GF59vfIG0bug-aIj8txxEBNNiNUXAAIQCAACGELuCOAfnJHe30ZuGAQ"),
    Sticker("CAACAgIAAxkBAAI5Gl59vfg4AefyKXIXUAMOdoCs6gNAAALNBwACGELuCPlfWYiQZaQiGAQ"),
]);

const JONARDO: Pool = Uniform(&[
    Sticker("CAACAgQAAxkBAAEMtvNmzFNi3fECy0IdKww6_QLSq2iblAACRAMAAkstbAABM86dNtNv9hU1BA"),
    Sticker("CAACAgIAAxkBAAEMtuVmzFLlOxQ5m2JJdXsbe8D0dj-1ogAC9jIAAlupkUqZKiEYNaUYrzUE"),
    Sticker("CAACAgIAAxkBAAEMtudmzFL39OSSQl_cr1vtAurW7NW4OAACliYAAtSFmErSRQFOnOH5MDUE"),
    Sticker("CAACAgIAAxkBAAEMtulmzFL9WoG8ysqxPuu4Rmrxw8WT9QACvC4AAuPx8EtXGBlONqz1jTUE"),
    Sticker("CAACAgIAAxkBAAEMtutmzFMHVI-loOnZFAibOLy8_ybdfwAC_i4AAlaX6EscsCyDfdZ4dDUE"),
    Sticker("CAACAgIAAxkBAAEMtu1mzFMLLmYLShp0EGIzG2XoCXXFSgACIEIAAhnkgEho_8zIBxjxDDUE"),
    Sticker("CAACAgIAAxkBAAEMtu9mzFMn4qGJoZ0yqvlrbFGe1ZoDVAACWDkAAvYq-UmqEr0HAW9EjzUE"),
    Sticker("CAACAgQAAxkBAAEMtvVmzFQ53ImvtIlN1UAJlQ449scjnAACoQwAAssCCVDV12Iit4UzIjUE"),
    Sticker("CAACAgQAAxkBAAEMtvFmzFM-8WJEs9UXott_8ZmXPxmciQACaQAD12KbDpEH23X1iY00NQQ"),
]);

macro_rules! lets_stickers {
    ($($id:literal),+ $(,)?) => {
        const LETS_GO: Pool = Uniform(&[$(Sticker($id)),+]);
        const LETS: Pool = Uniform(&[
            $(Sequence(&[Text("FUCKING"), Text("GO"), Sticker($id)])),+
        ]);
    };
}

lets_stickers! {
    "CAACAgQAAxkBAAECojpg_bnnG-u3pLeJOG5IPolOtN00RAACBQwAApUS8FOOn4aL83n8bSAE",
    "CAACAgQAAxkBAAECojxg_bnqH-1SeiLQLt_KypOZBI5uowACmQ8AAmFh8FO6uZ5fZWppOiAE",
    "CAACAgQAAxkBAAECoj5g_bp_i3lF_F8dZQK8ZLEvKK3eJgAC3gkAAvPw8VPNHKHR3O21xiAE",
    "CAACAgQAAxkBAAECokBg_bqCvo4wxPdsQfKZK4WqdCky0wACvQgAAs326VOcqEIdovpiBCAE",
    "CAACAgQAAxkBAAECokJg_bqH1nmA0VD9OwRaaJ7XzcbRngAC6AgAAjFY8FOa7ph-XJo5GSAE",
    "CAACAgQAAxkBAAECokRg_bqfolorzkJYdp9yC4DKHmiO9gACEgsAAum88VObzYkkVjOSUyAE",
    "CAACAgQAAxkBAAECokZg_bqj-FylWbafjgm9f_h1oXrahQAC7QoAAtmJ8FNTWKR0OIY5USAE",
    "CAACAgQAAxkBAAECokhg_brMFoDgdE2fx2KYV2YYVR6s9wACggsAAm5s8VOsGad1nfXzfCAE",
    "CAACAgQAAxkBAAECokpg_brRLEoWV1mx8Sxlgvwg7XU-WAACLQwAAlWt8VN-tLCZkqsk_yAE",
    "CAACAgQAAxkBAAECokxg_brVzW5P93IB4ObTMKKxTzSKYAAC6QkAAlWw8FN6EYT5JghtsyAE",
}

const UWU: Pool = Uniform(&[
    Sticker("CAACAgEAAxkBAAI5JF59w6XM_AcpKByOoe1DtXyJuAr0AAL4AgACzcclBQ7jFynAjnWwGAQ"),
    Sticker("CAACAgEAAxkBAAI5JV59w6Vh9gyqRgRr0l0OWEtDLfT8AAL5AgACzcclBeHXi8c4JWp_GAQ"),
    Sticker("CAACAgEAAxkBAAI5Jl59w6ZP94FPDlRGHkZOHCjduqDTAAL6AgACzcclBVRLfoZ5hPHJGAQ"),
    Sticker("CAACAgEAAxkBAAI5K159w6dKWVAdIhgC5LBnVpqCsb2AAAIEAwACzcclBbf0eAdlZt5RGAQ"),
    Sticker("CAACAgEAAxkBAAI5KF59w6YChoJ_RPRv1iSKOuwkilshAAIBAwACzcclBU_zIjPWHIMjGAQ"),
    Sticker("CAACAgEAAxkBAAI5Kl59w6dnWCFLuEAxsywnFePrepevAAIiAwACzcclBfSPg197ugNkGAQ"),
    Sticker("CAACAgEAAxkBAAI5J159w6buPfY7zD3NftMEB1AAAeS6YwADAwACzcclBTtAZlst9z6MGAQ"),
    Sticker("CAACAgEAAxkBAAI5KV59w6cxHS1kuD4leFV2xFrk_4KBAAICAwACzcclBZnYLaPmqi5MGAQ"),
    Sticker("CAACAgEAAxkBAAI5NF59w-iSDd7hrnYKOxMCXg8anOFHAAIFAwACzcclBX_KTiXzl-z5GAQ"),
    Sticker("CAACAgEAAxkBAAI5NV59w-gHM75fhv_f20Qpl2_0GL2aAAIHAwACzcclBbd8te3xicWBGAQ"),
    Sticker("CAACAgEAAxkBAAI5O159w-rX4Bz5FcQb3Pi5_36fHujuAAIdAwACzcclBYKV6alVSIzxGAQ"),
    Sticker("CAACAgEAAxkBAAI5Nl59w-l5BqcaFXIKYQey7yMi251hAAIIAwACzcclBeLpDMOvSOemGAQ"),
    Sticker("CAACAgEAAxkBAAI5OF59w-mVj6MnlNBimmdkZKUCnqu2AAIYAwACzcclBSODF1DAPF8FGAQ"),
    Sticker("CAACAgEAAxkBAAI5N159w-m2sm9Dlu8BAjnwbsnypecpAAIXAwACzcclBfEy6NcNXNUHGAQ"),
    Sticker("CAACAgEAAxkBAAI5Ol59w-rYoerxasA7GFMGzVifaimdAAIZAwACzcclBQZu-BbTBNFFGAQ"),
    Sticker("CAACAgEAAxkBAAI5Ql59xCsg5KJQOORSoW_OVMi0j74eAAISAwACzcclBYatnDPp1g04GAQ"),
    Sticker("CAACAgEAAxkBAAI5Q159xCzDgD8R4GZ58co_3EzRr3EKAAIUAwACzcclBRoFC-uQ5XxiGAQ"),
    Sticker("CAACAgEAAxkBAAI5RF59xCxGX7uN2IsNwRdoAdxal3gpAAIKAwACzcclBTTqcqkPmpogGAQ"),
    Sticker("CAACAgEAAxkBAAI5RV59xCzWonWaxzsEYB9FBugO54bjAAIJAwACzcclBSp-FC9DO8KxGAQ"),
    Sticker("CAACAgEAAxkBAAI5R159xC15eomXH1giKyrFuFPPXXxSAAIVAwACzcclBXdzZl0sao99GAQ"),
    Sticker("CAACAgEAAxkBAAI5Rl59xCxHiszC4D6vTFi6ql5BbsylAAITAwACzcclBa0f37s5EyJAGAQ"),
    Sticker("CAACAgEAAxkBAAI5SF59xC3LpyRgPc-6DPMrOOCpILkMAAILAwACzcclBddMPGz3ku2WGAQ"),
    Sticker("CAACAgEAAxkBAAI5UF59xHUkAvKd_W5v-Y3BVo8JYkyGAAIRAwACzcclBcoUY-7wmpB6GAQ"),
    Sticker("CAACAgEAAxkBAAI5UV59xHXNu2SU-BKwM6ukuDeEvRFmAAINAwACzcclBRFymXUiMebZGAQ"),
    Sticker("CAACAgEAAxkBAAI5U159xHZVCQABiodwNRMAAUZunkMhYEIAAhYDAALNxyUFzq8a3qfU03gYBA"),
    Sticker("CAACAgEAAxkBAAI5Ul59xHVs2hkhetZDJZAOe8xDOg7oAAIPAwACzcclBc0c8lX3rIxrGAQ"),
    Sticker("CAACAgEAAxkBAAI5WF59xHfCaBzYiKFcdNUQ1YIj6ObGAAIhAwACzcclBXW527t6r8htGAQ"),
    Sticker("CAACAgEAAxkBAAI5VV59xHb7Tu2UVCo0Eql-CuuKPDWBAAIsAwACzcclBecYYzapF-RbGAQ"),
    Sticker("CAACAgEAAxkBAAI5Vl59xHeij5VHpeprcl2840Y-2sQBAAIfAwACzcclBTi4rSKMevsgGAQ"),
    Sticker("CAACAgEAAxkBAAI5VF59xHaB-gErBEkh9DXZaHDe9eLaAAIOAwACzcclBfGcKSkKZF2bGAQ"),
    Sticker("CAACAgEAAxkBAAI5V159xHeYdoptiC57-xPpRa394tDgAAIgAwACzcclBdluT-36S2ydGAQ"),
]);

const BOI: Pool = Uniform(&[
    Sticker("CAACAgQAAxkBAAI5Hl59wgU-EjcPoQJXOk81dz15rU6vAAIXAAMN0oYC8U1SU9k9QFQYBA"),
    Sticker("CAACAgQAAxkBAAI5H159wgZdNShe0hTs65NLdinvP9v5AAIOAAMN0oYCfWiupsMYNyUYBA"),
    Sticker("CAACAgQAAxkBAAI5Il59wgpjoo8hIuSmS7HRs44rneMRAAIeAAMN0oYCa2VzcOI0p0sYBA"),
]);

const WANT: Pool = Uniform(&[
    Sticker("CAACAgQAAxkBAAI5Yl59xpGz9uvLhFud46MfBOsOKAEZAAKRAAPXYpsOoD4HwY0npyEYBA"),
    Sticker("CAACAgIAAxkBAAI5Y159xpQAAcud_5qj0XBWWtBYqzJ5OAACLVQAAp7OCwAB3ByKGvkbQr8YBA"),
    Sticker("CAACAgIAAxkBAAI5Zl59xpcmSV8AAW8fzV2mOUkGCQeJCQACAwEAAladvQoC5dF4h-X6TxgE"),
    Sticker("CAACAgQAAxkBAAI5aF59xp59Pnx0Y9_7iFLQwq56EP0jAAJ1FwAC_wRTAAGZhZMAARxrsr0YBA"),
    Sticker("CAACAgEAAxkBAAI5al59xrCk3wAB13zrjcEKqtCJlnvpNwACDgcAAknjsAhFpPCKz57EtRgE"),
]);

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, fs::File, io::Read, path::Path};

    use super::*;

    #[test]
    fn reaction_triggers_do_not_match_inside_words() {
        for text in [
            "march is nice",
            "research",
            "police",
            "iceberg",
            "subsequent",
            "not approvedly",
            "monkey",
            "Megatronian",
            "traktorista",
            "go aheadship",
            "businessadviser",
            "prergb",
            "RÉNICE",
            "NICEé",
            "NICE\u{301}",
            "microsoft_teams",
            "βupct",
            "españaña",
            "тракторист",
            "bljáhaj",
            "nftu",
            "some source code",
        ] {
            assert!(
                matching_rule(text, false).is_none(),
                "unexpected reaction to {text:?}"
            );
        }

        for text in [
            "¿ArChLiNuX?",
            "¡ESPAÑA!",
            "¡ТРакТОР!",
            "blåhaj",
            "ice?",
            "¿No puc més?",
            "NICE!",
            "gooo aheaaddd!",
            "I collect NFTs.",
            "Forks, anyone?",
        ] {
            assert!(
                matching_rule(text, false).is_some(),
                "missing reaction to {text:?}"
            );
        }
    }

    fn outcome(text: &str, has_link: bool) -> Option<Content> {
        reaction(text, has_link).map(|result| result.content)
    }

    #[test]
    fn contextual_exclusions_do_not_block_other_matches() {
        for text in [
            "no me pasa la sal",
            "no me pasa un rato",
            "no me pasa de largo",
            "elegant https://example.com",
            "www.example.com/elegant",
            "/upct@foscbot",
        ] {
            assert!(
                matching_rule(text, false).is_none(),
                "unexpected reaction to {text:?}"
            );
        }

        for text in [
            "Pues no me pasa.",
            "No me pasa la sal; no me pasa.",
            "no me pasa ni de casualidad; can't reproduce",
            "the elegant solution",
            "la UPCT",
        ] {
            assert!(
                matching_rule(text, false).is_some(),
                "missing reaction to {text:?}"
            );
        }
        assert_eq!(
            outcome("elegant https://example.com, rgb", false),
            Some(Text("eL rGb n0 Da FpS")),
        );
        assert_eq!(
            outcome("elegant … rgb", true),
            Some(Text("eL rGb n0 Da FpS"))
        );
        for text in ["I can't reproduce it", "No me pasa la sal; no me pasa."] {
            assert!(matches!(
                reaction(text, false),
                Some(Reaction {
                    reply: true,
                    cooldown: Some(Cooldown::WorksOnMyMachine),
                    ..
                }),
            ));
        }
    }

    #[test]
    fn sauce_uses_photos_and_specific_ice_and_ligma_rules_win() {
        assert!(matches!(
            outcome("  Sauce?  ", false),
            Some(Photo("source.jpg" | "source_chad.jpg")),
        ));
        assert_eq!(outcome("fucking ice", false), Some(Video("ice.mp4")));
        assert!(matches!(
            outcome("that's so sad", false),
            Some(Voice("audio/ligma_soft.ogg" | "audio/ligma_hard.ogg")),
        ));
    }

    #[test]
    fn sticker_reactions_respect_set_and_emoji() {
        assert!(sticker_rule(Some("other"), Some("😚")).is_none());
        assert!(sticker_rule(Some("foscupct"), None).is_none());
        let pool = |set_name, emoji| sticker_rule(set_name, Some(emoji)).map(|(pool, _)| pool);
        assert!(matches!(
            pool(Some("foscupct"), "😚"),
            Some(Single(Photo("heybroniced.jpg")))
        ));
        assert!(matches!(pool(None, "🧊"), Some(Single(Video("ice.mp4")))));
        assert!(matches!(pool(None, "😭"), Some(Single(Sticker(_)))));
    }

    fn check_content(content: Content) {
        let path = match content {
            Text(text) | Code(text) => {
                assert!(!text.trim().is_empty());
                return;
            }
            Sticker(id) => {
                assert!(id.starts_with("CAAC") && id.len() > "CAAC".len());
                assert!(
                    id.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                );
                return;
            }
            Photo(path) | Video(path) | Voice(path) => path,
            CaptionedPhoto(path, caption) | CaptionedVideo(path, caption) => {
                assert!(!caption.trim().is_empty());
                assert!(caption.encode_utf16().count() <= 1024);
                path
            }
            Sequence(parts) => {
                assert!(parts.len() >= 2);
                for &part in parts {
                    assert!(!matches!(part, Sequence(_)));
                    check_content(part);
                }
                return;
            }
        };
        let relative = Path::new(path);
        assert!(
            relative
                .components()
                .all(|component| matches!(component, std::path::Component::Normal(_)))
        );
        let asset = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join(relative);
        let mut header = [0; 12];
        File::open(asset)
            .and_then(|mut file| file.read_exact(&mut header))
            .unwrap_or_else(|err| panic!("unreadable meme asset {path}: {err}"));
        let extension = relative
            .extension()
            .and_then(|extension| extension.to_str());
        let correct_type = match (content, extension) {
            (Photo(_) | CaptionedPhoto(..), Some("jpg")) => header.starts_with(b"\xff\xd8\xff"),
            (Photo(_) | CaptionedPhoto(..), Some("png")) => {
                header.starts_with(b"\x89PNG\r\n\x1a\n")
            }
            (Video(_) | CaptionedVideo(..), Some("mp4")) => &header[4..8] == b"ftyp",
            (Voice(_), Some("ogg")) => header.starts_with(b"OggS"),
            _ => false,
        };
        assert!(correct_type, "wrong asset type for {content:?}");
    }

    fn check_pool(pool: Pool) {
        match pool {
            Single(content) => check_content(content),
            Uniform(choices) => {
                assert!(!choices.is_empty());
                choices.iter().copied().for_each(check_content);
            }
            Weighted(chance, first, second) => {
                assert!(0.0 < chance && chance < 1.0);
                check_content(first);
                check_content(second);
            }
        }
    }

    #[test]
    fn catalog_has_valid_menu_entries_and_local_media() {
        let mut names = HashSet::new();
        for &(name, description) in COMMANDS {
            assert!(names.insert(name), "duplicate command: {name}");
            assert!((1..=32).contains(&name.len()));
            assert!(
                name.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            );
            assert!((1..=256).contains(&description.chars().count()));
            check_pool(command_pool(name).unwrap());
        }
        assert_eq!(command("not_a_meme_command"), None);
        for rule in RULES {
            assert!((0.0..=1.0).contains(&rule.chance));
            check_pool(rule.pool);
        }
        for pool in [HEY_BRO, ICE, SAD] {
            check_pool(pool);
        }
    }
}
