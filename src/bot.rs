mod manual_memory;

use std::{
    borrow::Cow,
    ops::Range,
    path::PathBuf,
    sync::LazyLock,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::Result;
use regex::Regex;
use serde_json::json;

use crate::{
    bottom, extras,
    intelligence::{Conversation, ReplyContext, Scope, Style},
    memes::{self, Content},
    memory::{self, MemberFact},
    phantoms::{self, Phantoms},
    profiles::{self, MAX_LOCAL_FACT_BYTES, Profiles, RememberLocal},
    repeat,
    rules::{Rule, Rules},
    services::{CompletionOptions, ServiceError, Services},
    state::{
        Corruption, LoopWord, MAX_CHAT_NOTES, MAX_NOTE_BYTES, Mode, Setting, State, memory::Kind,
    },
    telegram::{Entity, InlineQuery, Message, SentMessage, Telegram, Update, User, formatting},
};

const COMMANDS: &[(&str, &str)] = &[
    ("start", "Meet the Free Open Source Club"),
    ("help", "List commands"),
    ("about", "FOSC links and bot credits"),
    ("ask", "Ask a standalone question without chat history"),
    ("repeat", "Repeat ordinary swear words exactly without AI"),
    (
        "conversation",
        "Manage chat context and classic interjections",
    ),
    ("setprompt", "Set this chat’s AI persona"),
    (
        "setunhinged",
        "Manage the unhinged voice for every generated reply",
    ),
    ("banter", "Manage full banter in this chat"),
    (
        "corrupt",
        "Manage the villain voice for your replies in this chat",
    ),
    (
        "memory",
        "Manage chat notes, reminders, member facts, and saved media",
    ),
    ("clear", "Reset the AI persona and erase chat memory"),
    ("reset", "Break the loop and clear recent chat context"),
    ("check", "Check this chat’s bot settings"),
    ("aliases", "List custom commands available in this chat"),
    (
        "ambient",
        "Manage additional FOSC in-jokes and random replies",
    ),
    ("phantoms", "Manage generation of custom commands"),
    ("invent", "Create a new custom command for this chat"),
    ("purgephantoms", "Remove this chat’s generated commands"),
    ("insight", "View or manage your personal AI insight"),
    ("gif", "Search for a GIF"),
    ("quote", "Generate an inspirational poster"),
    ("matalo", "Ask for a no GIF or reply for a roast"),
    ("bottomify", "Encode text or a replied-to message in Bottom"),
    ("silence", "Mute automatic reactions for an hour"),
    ("speak", "Resume automatic reactions"),
    ("yapping", "Manage longer answers: on, off, or status"),
    ("ping", "Check Telegram message delivery delay"),
];

const LINKS: &[(&str, &str, &str)] = &[
    ("mainpage", "FOSC Main Page", "https://fosc.space/"),
    ("blog", "FOSC Blog", "https://blog.fosc.space/"),
    ("gallery", "FOSC Gallery", "https://gallery.fosc.space/"),
    ("cloud", "FOSC Cloud", "https://cloud.fosc.space/"),
    ("wiki", "FOSC Wiki", "https://doc.fosc.space/"),
    (
        "netdata",
        "FOSC Netdata stats",
        "https://netdata.fosc.space/",
    ),
    (
        "stolencode",
        "For Our Stolen Code (git)",
        "https://git.fosc.space/",
    ),
    (
        "downloads",
        "FOSC Downloads",
        "https://download.fosc.space/",
    ),
];

const SHOUT_INTERVAL: i64 = 15 * 60;
const MAX_PERSONA: usize = 2048;
const TEXT_LIMIT: usize = 4096;
const NO_PHANTOM: &str = "No phantom command was created. The AI didn't return a definition. Try /invent /name with a short description of the text reply you want. Use /help for built-in settings.";

#[derive(Clone, Copy)]
enum Invocation<'a> {
    Ask,
    Addressed {
        contextual: bool,
        banter: Option<&'a str>,
        unhinged: bool,
        literal: bool,
        sample: Option<&'a str>,
    },
    Proactive {
        unhinged: bool,
    },
}

enum MemoryChange<'a> {
    Name(&'a str),
    Remember(&'a str),
    Forget(&'a str),
}

pub(crate) struct Bot {
    pub(crate) telegram: Telegram,
    pub(crate) me: User,
    pub(crate) assets: PathBuf,
    pub(crate) state: State,
    pub(crate) services: Services,
    pub(crate) rules: Rules,
    pub(crate) conversation: Conversation,
    pub(crate) phantoms: Phantoms,
    pub(crate) profiles: Profiles,
}

pub(crate) fn commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    COMMANDS.iter().chain(memes::COMMANDS).copied()
}

const PARADOX_PROMPT: &str = "You are FOSCBot. Give a witty, short reaction to the Sergio paradox: \
    every new job is preparation to apply to Google, but somehow the application is always in the future. \
    Respond in the language of the message. Joke about the contradiction, not personal traits.";

static HELP: LazyLock<String> = LazyLock::new(|| {
    use std::fmt::Write;
    let mut help = String::from("FOSCBot commands\n\n");
    for (name, description) in commands() {
        writeln!(help, "/{name} — {description}").unwrap();
    }
    help.push_str(concat!(
        "\nAnyone can run group commands. Shared settings and /clear affect everyone in this chat. ",
        "Banter and the villain voice are on by default. Use /banter off to disable banter; /corrupt off changes only your own replies. ",
        "/setunhinged on makes every generated reply chaotic, including ordinary questions. /setunhinged off restores the usual voice without changing chat memory. ",
        "Use /repeat joder 3 times to copy ordinary swear words without AI, even when the chat is silenced. ",
        "Mention Fosbo or reply to me for chat context. Recent dialogue is shared within the topic and expires after 15 minutes without a message. Your personal profile stays private. /ask is standalone. ",
        "Two members can chant the same ordinary swear at me to start a loop. Use /reset to break it and clear recent context, without erasing saved facts. ",
        "Tell Fosbo “your name is Chafa” or “remember that game night is Thursday” to save facts for this chat. ",
        "Say “Fosbo, remind me to check the oven in a few minutes” or “Fosbo, remember @friend's birthday on 26 September”. ",
        "Reply “Fosbo, save this” to text or media, or say it first and send the item next. Reply “Fosbo, forget this” to a memory or reminder to remove it. /memory items lists these items. ",
        "Ask “Fosbo, what are your memories?” for my rendition of what's saved in this chat. ",
        "Fosbo learns from messages you send it and keeps that memory in this chat. Say “Fosbo, remember that I prefer Fedora” to save your own fact immediately. ",
        "Use /insight local show to see it, or /insight local off to erase your in-chat user memories and opt out of room samples. ",
        "Private cross-chat insight is on by default for messages you send Fosbo. Samples go to the AI provider; /insight off stops learning and erases saved insight and in-chat user memory. Using private insight in your replies is a separate opt-in. ",
        "/conversation classic enables the old random interjections; /conversation off pauses in-chat learning and context. Silence stops automatic replies, not commands. Use me inline to share FOSC links.",
    ));
    help
});

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Bot {
    pub(crate) async fn handle(&self, update: Update) -> Result<()> {
        if let Some(message) = update.message {
            self.message(&message).await
        } else if let Some(query) = update.inline_query {
            self.inline(&query).await
        } else {
            Ok(())
        }
    }

    async fn inline(&self, query: &InlineQuery) -> Result<()> {
        let search = query.query.to_ascii_lowercase();
        let results: Vec<_> = LINKS
            .iter()
            .filter(|(id, title, url)| {
                search.split_whitespace().all(|word| {
                    id.contains(word)
                        || title.to_ascii_lowercase().contains(word)
                        || url.contains(word)
                })
            })
            .map(|(id, title, url)| {
                json!({
                    "type": "article", "id": id, "title": title, "description": url, "url": url,
                    "thumbnail_url": "https://fosc.space/img/Logo-invert.webp",
                    "input_message_content": { "message_text": url },
                })
            })
            .collect();
        self.telegram
            .send(
                "answerInlineQuery",
                &json!({"inline_query_id": query.id, "results": results, "cache_time": 300}),
            )
            .await?;
        Ok(())
    }

    async fn message(&self, m: &Message) -> Result<()> {
        if let Some((old, new)) = m.chat_upgrade() {
            self.conversation.clear_chat(old);
            self.state.migrate(old, new)?;
            self.profiles.move_chat(old, new)?;
            return self.phantoms.move_chat(old, new);
        }
        // Exclude non-chat updates without filtering private messages.
        if !matches!(m.chat.kind.as_str(), "private" | "group" | "supergroup") {
            return Ok(());
        }
        // Telegram represents anonymous admins with a synthetic bot user.
        if m.from
            .as_ref()
            .is_some_and(|u| u.id == self.me.id || (u.is_bot && !m.anonymous_admin()))
            || m.is_automatic_forward
        {
            return Ok(());
        }
        self.conversation.note_activity(Scope {
            chat_id: m.chat.id,
            thread_id: m.thread(),
        });
        let (text, entities) = m.text_and_entities();
        let username = self.me.username.as_deref().unwrap_or_default();
        if text.starts_with('/') {
            // Text and captions can carry a command even without a bot_command entity.
            if m.forward_origin.is_none()
                && m.via_bot.is_none()
                && !entities.iter().any(|e| {
                    e.offset == 0
                        && (is_blockquote(e)
                            || matches!(e.kind.as_str(), "code" | "pre" | "url" | "text_link"))
                })
                && let Some(command) = command(text, username)
            {
                self.command(m, command).await?;
            }
            // A foreign, unknown or invalid command must never trigger a meme.
            return Ok(());
        }
        let visible = without_links(text, entities);
        let quoted_bot = m
            .same_chat_reply()
            .and_then(|r| r.from.as_ref())
            .or_else(|| {
                m.same_chat_external_reply()?
                    .origin
                    .as_ref()?
                    .sender_user
                    .as_ref()
            })
            .is_some_and(|user| user.id == self.me.id);
        let original = m.forward_origin.is_none();
        let tagged = tags_bot(text, entities, &self.me);
        let private = m.chat.kind == "private";
        let (lead, rest) = call_prefix(&visible);
        let fosbo = lead.eq_ignore_ascii_case("fosbo") || lead.eq_ignore_ascii_case("foscbot");
        let nickname = original
            && !fosbo
            && valid_nickname(lead)
            && self.state.nickname_matches(m.chat.id, lead)?;
        let mentioned = tagged || nickname || fosbo || ALIAS.is_match(&visible);
        let addressed = private || mentioned || quoted_bot;
        let call_text = if original && mentioned {
            let (raw_lead, raw_rest) = call_prefix(text);
            (((fosbo || nickname) && raw_lead == lead)
                || (tagged
                    && raw_lead
                        .strip_prefix('@')
                        .is_some_and(|name| name.eq_ignore_ascii_case(username))))
            .then_some(raw_rest)
        } else {
            None
        };
        let direct_text = if original
            && addressed
            && m.text.is_some()
            && m.via_bot.is_none()
            && !entities.iter().any(is_blockquote)
        {
            call_text.or_else(|| (private || quoted_bot).then(|| text.trim()))
        } else {
            None
        };
        let legacy = direct_text.and_then(memory_statement);
        if original
            && m.via_bot.is_none()
            && !entities.iter().any(is_blockquote)
            && !matches!(&legacy, Some(MemoryChange::Name(_)))
            && !matches!(&legacy, Some(MemoryChange::Remember(note)) if PERSONAL_NOTE.is_match(note))
        {
            let manual_text = match call_text {
                Some(call) => Some(call),
                None => self
                    .memory_call(m, text)?
                    .or_else(|| (private || quoted_bot).then_some(text)),
            };
            if let Some(request) = manual_text.and_then(memory::recognize)
                && !(matches!(request, memory::Request::Infer(_))
                    && !self.services.configured()
                    && matches!(&legacy, Some(MemoryChange::Remember(note)) if !note.contains('@')))
                && self.manual_memory(m, request).await?
            {
                return Ok(());
            }
        }
        if legacy.is_none() && self.capture_manual_memory(m).await? {
            return Ok(());
        }
        if self.state.active(m.chat.id, Setting::Quiet, now())? {
            return Ok(());
        }
        if addressed && (STOP.is_match(&visible) || (nickname && STOP.is_match(rest))) {
            return self.text(m, extras::apology()).await;
        }
        if let Some(change) = legacy {
            return match change {
                MemoryChange::Remember(note) if PERSONAL_NOTE.is_match(note) => {
                    self.remember_local(m, note).await
                }
                change => self.change_memory(m, change).await,
            };
        }
        let sample = if original && m.text.is_some() && m.via_bot.is_none() {
            let own = visible.trim_matches(|c: char| c.is_whitespace() || c == '…');
            (!own.is_empty() && !own.starts_with('/')).then_some(own)
        } else {
            None
        };
        let prompt = if original && self.services.configured() {
            if text.trim().is_empty() {
                m.sticker
                    .as_ref()
                    .and_then(|sticker| sticker.emoji.as_deref())
            } else {
                Some(text)
            }
        } else {
            None
        };
        let speaker = account_user(m);
        let group_call =
            !private && addressed && original && m.via_bot.is_none() && speaker.is_some();
        let chant = if group_call {
            sample.and_then(|sample| {
                LoopWord::from_chant(if fosbo || nickname { rest } else { sample })
            })
        } else {
            None
        };
        let contextual = (prompt.is_some() || chant.is_some())
            && self.state.enabled(m.chat.id, Mode::Conversation)?;
        let directed = prompt.filter(|_| addressed && (mentioned || contextual));
        let repetition = direct_text.and_then(repeat::request);
        let banter = (directed.is_some() || group_call)
            && speaker.is_some()
            && self.state.enabled(m.chat.id, Mode::Banter)?;
        let mut latch = None;
        if let Some((user, text)) = speaker.zip(sample) {
            if !entities.iter().any(is_blockquote) {
                if addressed {
                    self.profiles.observe(user.id, text)?;
                } else {
                    self.profiles.observe_ambient(user.id, text)?;
                }
            }
            if contextual && !private {
                let chant = chant.filter(|_| banter);
                let excerpt = self.profiles.local_enabled(user.id)?.then_some(text);
                if self.conversation.observe_room(
                    Scope {
                        chat_id: m.chat.id,
                        thread_id: m.thread(),
                    },
                    user.id,
                    excerpt,
                    chant.clone(),
                ) {
                    latch = chant;
                }
            }
        }
        if group_call && banter {
            let active = self.state.loop_word(m.chat.id)?;
            if let Some(word) = latch.as_ref().filter(|_| active.is_none()) {
                self.state.activate_loop(m.chat.id, word.clone())?;
            }
            if let Some(word) = active.or(latch) {
                let word = word.as_str();
                return self
                    .text(m, &format!("{word} {word} {word} {word} {word}"))
                    .await;
            }
        }
        if speaker.is_some()
            && let Some(reply) = repetition.and_then(|text| repeat::reply(text, TEXT_LIMIT))
        {
            return self.text(m, &reply).await;
        }
        // Addressed banter and chat-wide unhinged mode take precedence over canned reactions.
        if let Some(prompt) = directed {
            let unhinged = self.state.enabled(m.chat.id, Mode::Unhinged)?;
            if banter || unhinged {
                return self
                    .ai_answer(
                        m,
                        prompt,
                        Invocation::Addressed {
                            contextual,
                            banter: banter.then_some(call_text.unwrap_or(prompt)),
                            unhinged,
                            literal: repetition.is_some(),
                            sample,
                        },
                    )
                    .await;
            }
        }
        if addressed && PING.is_match(&visible) {
            return self.ping(m).await;
        }
        if addressed && BAD_BOT.is_match(&visible) {
            return self.text(m, extras::apology()).await;
        }
        if let Some(decoded) = bottom::decode(visible.trim()) {
            return self
                .text(
                    m,
                    &format!("Fellow humans, I have decoded these words of wisdom:\n{decoded}"),
                )
                .await;
        }
        if self.meme(m, &visible, entities).await? {
            return Ok(());
        }
        let ambient = self.state.enabled(m.chat.id, Mode::Ambient)?;
        if ambient && self.extra(m, &visible, mentioned, quoted_bot, true).await? {
            return Ok(());
        }
        if let Some(prompt) = directed {
            return self
                .ai_answer(
                    m,
                    prompt,
                    Invocation::Addressed {
                        contextual,
                        banter: None,
                        unhinged: false,
                        literal: repetition.is_some(),
                        sample,
                    },
                )
                .await;
        }
        if original && mentioned {
            return self.text(m, "Acho, I'm here. Try /help.").await;
        }
        if !private
            && (!text.trim().is_empty() || m.sticker.is_some())
            && let Some(reply) = m
                .from
                .as_ref()
                .filter(|user| !user.is_bot)
                .and_then(|user| self.rules.fallback(m.chat.id, user.id))
        {
            return self.text(m, reply).await;
        }
        if ambient
            && !addressed
            && let Some(prompt) = prompt
            && self.state.enabled(m.chat.id, Mode::Proactive)?
            && contextual
            && self.state.loop_word(m.chat.id)?.is_none()
        {
            let unhinged = self.state.enabled(m.chat.id, Mode::Unhinged)?;
            if self.conversation.should_interject(m.chat.id, unhinged) {
                self.conversation.reset_interjections(m.chat.id);
                return self
                    .ai_answer(m, prompt, Invocation::Proactive { unhinged })
                    .await;
            }
        }
        if quoted_bot && (!text.trim().is_empty() || m.sticker.is_some()) {
            let reply = if ambient {
                extras::quoted_sass()
            } else {
                "I'm here. Try /help for commands."
            };
            return self.text(m, reply).await;
        }
        if ambient {
            self.extra(m, &visible, mentioned, quoted_bot, false)
                .await?;
        }
        Ok(())
    }

    async fn meme(&self, m: &Message, visible: &str, entities: &[Entity]) -> Result<bool> {
        let chat = m.chat.id;
        let has_link = entities
            .iter()
            .any(|e| matches!(e.kind.as_str(), "url" | "text_link"));
        if let Some(reaction) = memes::reaction(visible, has_link) {
            let cooldown = reaction.cooldown.map(|cooldown| match cooldown {
                memes::Cooldown::Ipad => (Setting::Ipad, 15 * 60),
                memes::Cooldown::WorksOnMyMachine => (Setting::WorksOnMyMachine, 10 * 60),
            });
            if let Some((setting, _)) = cooldown
                && self.state.active(chat, setting, now())?
            {
                return Ok(false);
            }
            self.content(m, reaction.reply.then_some(m.message_id), reaction.content)
                .await?;
            if let Some((setting, duration)) = cooldown {
                self.state.set(chat, setting, now() + duration)?;
            }
            return Ok(true);
        }
        if let Some(sticker) = &m.sticker
            && let Some(content) =
                memes::sticker_reaction(sticker.set_name.as_deref(), sticker.emoji.as_deref())
        {
            self.content(m, None, content).await?;
            return Ok(true);
        }
        Ok(false)
    }

    async fn command(&self, m: &Message, cmd: Command<'_>) -> Result<()> {
        let Command {
            name,
            args,
            addressed,
        } = cmd;
        let current = now();
        match name.to_ascii_lowercase().as_str() {
            "start" => self.text(m, "Hey there, newbie. FOSC stands for Free Open Source Club, a student association for free software and hacker culture.\n\nhttps://fosc.space/\nTry /help.\n\nPrivate insight learns from messages you send Fosbo by default. Samples go to the AI provider. Use /insight off to turn it off and erase it.").await,
            "help" => self.text(m, &HELP).await,
            "about" => self.text(m, "FOSC: https://fosc.space/\nOriginal FOSCBot: https://github.com/elementh/foscbot\n\nMade by Lucas Maximiliano Marino, LinuxCT and the FOSC community.").await,
            "ping" => self.ping(m).await,
            "insight" => self.insight(m, args).await,
            "invent" => self.invent(m, args).await,
            "purgephantoms" => self.purge_phantoms(m, args).await,
            "reset" if args.is_empty() => {
                if account_user(m).is_none() && !m.anonymous_admin() {
                    return self.text(m, "A chat member needs to reset Fosbo.").await;
                }
                let looping = self.state.reset_loop(m.chat.id)?;
                self.profiles.pause_chat(m.chat.id);
                self.conversation.clear_chat(m.chat.id);
                let reply = if looping {
                    "Loop broken. Recent context cleared. Saved memory unchanged."
                } else {
                    "Recent context cleared. Saved memory unchanged."
                };
                self.text(m, reply).await
            }
            "reset" => self.text(m, "Usage: /reset").await,
            "banter" if args.is_empty() || args.eq_ignore_ascii_case("status") => {
                let state = if self.state.enabled(m.chat.id, Mode::Banter)? { "on" } else { "off" };
                self.text(m, &format!("Banter is {state} in this chat.")).await
            }
            "corrupt" => self.corrupt(m, args).await,
            "ambient" => self.optional_mode(m, args, Mode::Ambient, "ambient", "Additional FOSC reactions").await,
            "phantoms" => self.optional_mode(m, args, Mode::Phantoms, "phantoms", "Automatic generation of new commands").await,
            "check" => {
                let active = self.state.enabled(m.chat.id, Mode::Conversation)?;
                let ai = if !self.services.configured() { "provider not configured" }
                    else if active && self.state.enabled(m.chat.id, Mode::Proactive)? { "classic; interjections follow /ambient" }
                    else if active { "contextual; addressed replies" } else { "direct calls only; no chat history" };
                let muted = self.state.active(m.chat.id, Setting::Quiet, current)?;
                let yapping = self.state.active(m.chat.id, Setting::Yapping, current)?;
                let persona = if self.state.persona(m.chat.id)?.is_some() { "custom" } else { "default" };
                let ambient = self.state.enabled(m.chat.id, Mode::Ambient)?;
                let phantoms = self.state.enabled(m.chat.id, Mode::Phantoms)?;
                let banter = self.state.enabled(m.chat.id, Mode::Banter)?;
                let unhinged = self.state.enabled(m.chat.id, Mode::Unhinged)?;
                self.text(m, &format!("FOSCBot {}\nBuild: {}\nAI: {ai}\nPersona: {persona}\nBanter: {banter}\nUnhinged: {unhinged}\nAutomatic replies muted: {muted}\nCommunity reactions: {ambient}\nPhantom generation: {phantoms}\nYapping: {yapping}", env!("CARGO_PKG_VERSION"), crate::BUILD_REVISION)).await
            }
            "aliases" => {
                self.alias_list(m).await
            }
            "memory" => self.memory(m, args).await,
            "conversation" if args.is_empty() || args.eq_ignore_ascii_case("status") => {
                let line = if !self.state.enabled(m.chat.id, Mode::Conversation)? {
                    "Context is off. Fosbo calls and /ask still work without saved memory or chat history."
                } else if self.state.enabled(m.chat.id, Mode::Proactive)? {
                    "Classic conversation: addressed replies use recent context, and eligible group messages can trigger an AI interjection while /ambient is on. Use /conversation on to return to addressed replies only."
                } else {
                    "Addressed conversation: Fosbo calls and replies use saved chat memory and recent topic context. /ask is standalone. Use /conversation classic or /conversation off to change this chat."
                };
                self.text(m, line).await
            }
            "conversation" | "banter" | "setprompt" | "setunhinged" | "clear" => self.ai_settings(m, name, args).await,
            "silence" => {
                self.state.set(m.chat.id, Setting::Quiet, current + 3600)?;
                self.text(m, extras::silence()).await
            }
            "speak" => {
                let resumed = self.state.clear(m.chat.id, Setting::Quiet, current)?;
                self.text(m, extras::speak(resumed)).await
            }
            "yapping" => self.yapping(m, args, current).await,
            "bottomify" => {
                let (input, reply) = if !args.is_empty() {
                    (args, m.message_id)
                } else if let Some((text, reply)) = m.reply_to_message.as_ref().and_then(|r| {
                    r.text.as_deref().or(r.caption.as_deref()).filter(|s| !s.trim().is_empty()).map(|s| (s, r.message_id))
                }) {
                    (text, reply)
                } else {
                    (extras::bottom_default(), m.message_id)
                };
                match bottom::encode(input) {
                    Some(encoded) => self.send_text(m, Some(reply), &encoded, TextFormat::Literal).await,
                    None => self.text(m, "That text is too long to fit in one Bottom message. Try a shorter snippet.").await,
                }
            }
            "ask" if args.is_empty() => self.text(m, "Usage: /ask your question").await,
            "ask" => {
                if account_user(m).is_some() && m.via_bot.is_none()
                    && let Some(reply) = repeat::request(args).and_then(|text| repeat::reply(text, TEXT_LIMIT))
                {
                    return self.text(m, &reply).await;
                }
                self.ai_answer(m, args, Invocation::Ask).await
            }
            "repeat" if args.is_empty() => self.text(m, "Usage: /repeat <swear words> [number times], e.g. /repeat joder 3 times.").await,
            "repeat" => {
                let reply = repeat::reply(args, TEXT_LIMIT).unwrap_or(Cow::Borrowed(
                    "Input not supported. /repeat only copies ordinary swear words it recognizes.",
                ));
                self.text(m, &reply).await
            }
            "gif" if args.is_empty() => self.text(m, "Usage: /gif search terms").await,
            "gif" => {
                match self.services.gif(args).await {
                    Ok(url) => self.remote_media(m, Some(m.message_id), "sendAnimation", "animation", url.as_str()).await,
                    Err(error) => self.service_error(m, "GIF search", error).await,
                }
            }
            "quote" => {
                match self.services.quote().await {
                    Ok(url) => self.remote_media(m, None, "sendPhoto", "photo", url.as_str()).await,
                    Err(error) => self.service_error(m, "Quote generation", error).await,
                }
            }
            "matalo" if m.reply_to_message.is_some() => {
                match self.services.insult().await {
                    Ok(insult) => self.text(m, &insult).await,
                    Err(error) => self.service_error(m, "Roast service", error).await,
                }
            }
            "matalo" => {
                match self.services.no().await {
                    Ok(url) => self.remote_media(m, Some(m.message_id), "sendAnimation", "animation", url.as_str()).await,
                    Err(error) => self.service_error(m, "No GIF service", error).await,
                }
            }
            name => if let Some(content) = memes::command(name) {
                let reply = match name {
                    "succ" => m.reply_to_message.as_ref().map(|message| message.message_id),
                    "p4cock" => Some(m.message_id),
                    _ => None,
                };
                self.content(m, reply, content).await
            } else if let Some(rule) = self.rules.alias(m.chat.id, name) {
                self.alias(m, rule, args).await
            } else {
                self.phantom_command(m, name, args, addressed).await
            },
        }
    }

    async fn yapping(&self, m: &Message, args: &str, current: i64) -> Result<()> {
        let chat = m.chat.id;
        let setting = Setting::Yapping;
        let enabled = if args.is_empty() {
            !self.state.active(chat, setting, current)?
        } else if args.eq_ignore_ascii_case("on") {
            true
        } else if args.eq_ignore_ascii_case("off") {
            false
        } else if args.eq_ignore_ascii_case("status") {
            let status = if self.state.active(chat, setting, current)? {
                "on"
            } else {
                "off"
            };
            return self
                .text(m, &format!("Yapping is {status} in this chat."))
                .await;
        } else {
            return self.text(m, "Usage: /yapping [on|off|status]").await;
        };
        if enabled {
            self.state.set(chat, setting, current + 4 * 3600)?;
        } else {
            self.state.clear(chat, setting, current)?;
        }
        self.text(m, extras::yapping(enabled)).await
    }

    async fn memory(&self, m: &Message, args: &str) -> Result<()> {
        use std::fmt::Write;
        let (action, value) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        let value = value.trim();
        match action.to_ascii_lowercase().as_str() {
            "items" => {
                let page = if value.is_empty() {
                    1
                } else if let Ok(page @ 1..) = value.parse::<i64>() {
                    page
                } else {
                    return self.text(m, "Use /memory items [page].").await;
                };
                return self
                    .text(m, &memory::list(&self.state, m.chat.id, page)?)
                    .await;
            }
            "timezone" => {
                if !value.is_empty() && !memory::set_timezone(&self.state, m.chat.id, value)? {
                    return self.text(m, "Use an IANA timezone like Europe/Madrid, UTC, or a numeric offset like +05:30.").await;
                }
                let zone = memory::timezone(&self.state, m.chat.id)?;
                return self.text(m, &format!("Timezone for new reminders: {zone}. Existing reminders keep their original time zone.")).await;
            }
            "save" => {
                return self
                    .manual_memory(
                        m,
                        memory::Request::Save((!value.is_empty()).then_some(value)),
                    )
                    .await
                    .map(drop);
            }
            "add" => {
                if !value.is_empty() && self.manual_memory(m, memory::Request::Infer(value)).await?
                {
                    return Ok(());
                }
                return self.text(m, "Use /memory add <request>, e.g. /memory add remind me to check the oven in 5 minutes.").await;
            }
            "forget" => {
                if value.is_empty() {
                    return self.forget_manual_memory(m, None).await;
                }
                if let Some(id) = value
                    .strip_prefix(['m', 'M'])
                    .and_then(|n| n.parse::<i64>().ok())
                {
                    return self.forget_manual_memory(m, Some(id)).await;
                }
            }
            _ => {}
        }
        let change = if action.eq_ignore_ascii_case("name") {
            MemoryChange::Name(value)
        } else if action.eq_ignore_ascii_case("remember") {
            MemoryChange::Remember(value)
        } else if action.eq_ignore_ascii_case("forget") {
            MemoryChange::Forget(value)
        } else {
            let usage = "Use /memory name <nickname>, /memory remember <fact>, /memory forget <number|name>, or /memory items for reminders, member facts, and saved media.";
            if !args.is_empty() {
                return self.text(m, usage).await;
            }
            let memory = self.state.memory(m.chat.id)?;
            let mut list = String::new();
            if let Some(name) = memory.nickname {
                writeln!(list, "Nickname: {name}").unwrap();
            }
            for (slot, note) in memory.notes {
                writeln!(list, "{slot}. {note}").unwrap();
            }
            if list.is_empty() {
                list.push_str("No memory saved in this chat.\n");
            }
            list.push('\n');
            list.push_str(usage);
            return self.text(m, &list).await;
        };
        self.change_memory(m, change).await
    }

    async fn change_memory(&self, m: &Message, change: MemoryChange<'_>) -> Result<()> {
        let chat = m.chat.id;
        match change {
            MemoryChange::Name(name) if valid_nickname(name) => {
                self.state.set_nickname(chat, name)?;
                self.conversation.clear_chat(chat);
                self.text(m, &format!("I'm {name} in this chat.")).await
            }
            MemoryChange::Name(_) => {
                self.text(m, "Pick a nickname of 1–32 ASCII letters, digits, hyphens or underscores, starting with a letter.").await
            }
            MemoryChange::Remember(note) => {
                if note.is_empty() || note.len() > MAX_NOTE_BYTES || note.contains(['\n', '\r']) {
                    return self.text(m, &format!("Write one line up to {MAX_NOTE_BYTES} bytes to remember.")).await;
                }
                if let Some(slot) = self.state.remember_note(chat, note)? {
                    self.text(m, &format!("Remembered as #{slot} in this chat.")).await
                } else {
                    self.text(m, &format!("This chat has {MAX_CHAT_NOTES} saved facts. Use /memory forget <number> to make room.")).await
                }
            }
            MemoryChange::Forget(id) => {
                let slot = if id.eq_ignore_ascii_case("name") {
                    0
                } else if let Ok(id) = id.trim_start_matches('#').parse::<i64>()
                    && (1..=MAX_CHAT_NOTES).contains(&id)
                {
                    id
                } else {
                    return self.text(m, "Use /memory forget <number|name>.").await;
                };
                let reply = if self.state.forget_note(chat, slot)? {
                    self.conversation.clear_chat(chat);
                    "Forgotten in this chat."
                } else {
                    "Nothing is saved there. Use /memory to check."
                };
                self.text(m, reply).await
            }
        }
    }

    async fn ai_settings(&self, m: &Message, name: &str, args: &str) -> Result<()> {
        let chat = m.chat.id;
        let reply = match name.to_ascii_lowercase().as_str() {
            "conversation"
                if args.eq_ignore_ascii_case("on") || args.eq_ignore_ascii_case("classic") =>
            {
                let classic = args.eq_ignore_ascii_case("classic");
                if classic && m.chat.kind == "private" {
                    return self.text(m, "Classic interjections are only for groups. I already answer direct messages.").await;
                }
                if !self.services.configured() {
                    return self
                        .service_error(m, "AI service", ServiceError::Disabled)
                        .await;
                }
                self.state.set_mode(chat, Mode::Conversation, true)?;
                self.state.set_mode(chat, Mode::Proactive, classic)?;
                self.conversation.reset_interjections(chat);
                if classic {
                    "Classic conversation is on. While /ambient is on, Fosbo can send unaddressed group messages to the AI provider to riff on them. Use /conversation on to stop random interjections."
                } else {
                    "Addressed conversation is on. Fosbo uses saved chat memory, recent room tone in groups, and up to ten prior messages from AI exchanges in this topic. Random interjections are off."
                }
            }
            "conversation" if args.eq_ignore_ascii_case("off") => {
                self.state.set_mode(chat, Mode::Conversation, false)?;
                self.state.set_mode(chat, Mode::Proactive, false)?;
                self.profiles.pause_chat(chat);
                self.conversation.clear_chat(chat);
                "Context and in-chat learning are off. Recent history was cleared. Saved memory stays on disk but isn't used until /conversation on."
            }
            "conversation" => "Usage: /conversation on|classic|off|status",
            "banter" if args.eq_ignore_ascii_case("on") => {
                self.state.set_mode(chat, Mode::Banter, true)?;
                "Full banter is on. Taunt Fosbo or tell it to go off the rails for a filthy improv reply. Use /banter off to switch back."
            }
            "banter" if args.eq_ignore_ascii_case("off") => {
                self.state.set_mode(chat, Mode::Banter, false)?;
                self.state.reset_loop(chat)?;
                self.conversation.forget_banter(chat);
                "Banter is off in this chat."
            }
            "banter" => "Usage: /banter on|off|status",
            "setprompt" if args.is_empty() => "Usage: /setprompt persona instructions",
            "setprompt" if args.chars().count() > MAX_PERSONA => {
                "Persona instructions can be at most 2048 characters."
            }
            "setprompt" => {
                self.state.set_persona(chat, args)?;
                self.conversation.clear_chat(chat);
                "Persona updated and previous conversation cleared."
            }
            "setunhinged" => {
                let enabled = if args.is_empty() || args.eq_ignore_ascii_case("on") {
                    true
                } else if args.eq_ignore_ascii_case("off") {
                    false
                } else if args.eq_ignore_ascii_case("status") {
                    let status = if self.state.enabled(chat, Mode::Unhinged)? {
                        "on"
                    } else {
                        "off"
                    };
                    return self
                        .text(m, &format!("Unhinged mode is {status} in this chat."))
                        .await;
                } else {
                    return self.text(m, "Usage: /setunhinged [on|off|status]").await;
                };
                self.state.set_mode(chat, Mode::Unhinged, enabled)?;
                self.conversation.reset_interjections(chat);
                if enabled {
                    "Unhinged mode is on for generated replies in this chat. Exact repeats still stay literal."
                } else {
                    "Unhinged mode is off. This chat's persona and saved memory are unchanged."
                }
            }
            "clear" => {
                self.state.reset_ai(chat)?;
                self.conversation.clear_chat(chat);
                "Chat persona, shared memory, recent history, and any loop cleared. Default banter and villain voice restored."
            }
            _ => unreachable!("only AI settings commands reach this handler"),
        };
        self.text(m, reply).await
    }

    async fn ai_answer(&self, m: &Message, input: &str, invocation: Invocation<'_>) -> Result<()> {
        let chat = m.chat.id;
        let proactive = matches!(invocation, Invocation::Proactive { .. });
        let ask = matches!(invocation, Invocation::Ask);
        let contextual = matches!(
            invocation,
            Invocation::Addressed {
                contextual: true,
                ..
            } | Invocation::Proactive { .. }
        );
        // Take the FIFO slot before reading private data: consent can change
        // in another chat while this turn is waiting.
        let inference = match self.services.inference().await {
            Ok(inference) => inference,
            Err(error) => return self.service_error(m, "AI service", error).await,
        };
        let speaker = account_user(m);
        let requester = speaker.filter(|_| !proactive && m.via_bot.is_none());
        let profile = if let Some(user) = requester {
            self.profiles
                .refresh_personalization(user.id, &inference)
                .await?
        } else {
            None
        };
        let local = if contextual && let Some(user) = requester {
            if let Invocation::Addressed {
                sample: Some(text), ..
            } = invocation
            {
                self.profiles.observe_local(chat, user.id, text)?;
            }
            self.profiles.local(chat, user.id)?
        } else {
            None
        };
        let current = now();
        let yapping = self.state.active(chat, Setting::Yapping, current)?;
        let persona = self.state.persona(chat)?;
        let memory = if contextual && !proactive {
            Some(self.state.memory(chat)?)
        } else {
            None
        };
        let (banter, unhinged, literal) = match invocation {
            Invocation::Ask => {
                let unhinged = self.state.enabled(chat, Mode::Unhinged)?;
                (
                    (requester.is_some() && self.state.enabled(chat, Mode::Banter)?)
                        .then_some(input),
                    unhinged,
                    repeat::request(input).is_some(),
                )
            }
            Invocation::Addressed {
                banter,
                unhinged,
                literal,
                ..
            } => (banter, unhinged, literal),
            Invocation::Proactive { unhinged } => (None, unhinged, false),
        };
        // A Telegram reply in this chat/topic can inform this turn only.
        // Stateless calls never send another participant's quoted text.
        let reply = m.same_chat_reply().filter(|_| contextual);
        let quote = reply.and_then(|reply| reply.text.as_deref().or(reply.caption.as_deref()));
        let style = if ask {
            Style::Ask { yapping }
        } else if !proactive && VERDICT.is_match(input) {
            Style::Verdict { yapping }
        } else if !proactive && (looks_like_failure(input) || quote.is_some_and(looks_like_failure))
        {
            Style::Stacktrace { yapping }
        } else if yapping {
            Style::Yapping
        } else {
            Style::Concise
        };
        let corruption = if let Some(user) = requester {
            self.state.corruption(chat, user.id, current)?
        } else {
            Corruption::Villain
        };
        let addenda = contextual && !proactive && !literal;
        let fact = if addenda && rand::random_ratio(1, 5) {
            self.state.sample_item(chat, Kind::Fact)?
        } else {
            None
        };
        let member_fact = fact.as_ref().map(MemberFact::load).transpose()?;
        let result = self
            .conversation
            .reply(
                &inference,
                contextual.then(|| Scope {
                    chat_id: chat,
                    thread_id: m.thread(),
                }),
                input,
                style,
                ReplyContext {
                    quote,
                    quote_author: display_name(reply.and_then(|reply| reply.from.as_ref())),
                    speaker: display_name(speaker),
                    speaker_id: speaker.map(|user| user.id),
                    persona: persona.as_deref(),
                    profile: profile.as_ref(),
                    local: local.as_ref(),
                    memory: memory.as_ref(),
                    member_fact: member_fact.as_ref(),
                    banter,
                    unhinged,
                    literal,
                    corruption: corruption.instruction(),
                    shared_corruption: corruption == Corruption::Villain,
                    group_chat: m.chat.kind != "private",
                },
            )
            .await;
        drop(inference);
        let answer = match result {
            Ok(answer) => answer,
            Err(error) if proactive => {
                tracing::warn!(%error, "classic AI interjection failed");
                return Ok(());
            }
            Err(error) => return self.service_error(m, "AI service", error).await,
        };
        let body = text_payload(
            m,
            Some(m.message_id),
            &answer.text,
            TextFormat::model(literal),
        );
        let sent = self
            .telegram
            .send_if::<SentMessage>("sendMessage", &body, || {
                if let Some(profile) = &profile
                    && !self.profiles.personalization_is_current(profile)?
                {
                    return Ok(false);
                }
                if let Some(memory) = &local
                    && !self.profiles.local_is_current(memory)?
                {
                    return Ok(false);
                }
                Ok(true)
            })
            .await?;
        let Some(sent) = sent else {
            if let Some(user) = requester {
                self.conversation.forget_personalized(user.id);
            }
            return self
                .text(
                    m,
                    "Your saved memory changed while I was replying. Try again.",
                )
                .await;
        };
        if answer.used_member_fact
            && let Some(item) = fact.as_ref()
        {
            self.state
                .bind_memory_message(chat, item.id, sent.message_id)?;
        }
        if addenda
            && rand::random_ratio(1, 200)
            && self.state.enabled(chat, Mode::Ambient)?
            && let Err(error) = memory::replay(&self.state, &self.telegram, m).await
        {
            tracing::warn!(%error, "could not replay saved content");
        }
        if matches!(invocation, Invocation::Addressed { .. }) {
            self.conversation.reset_interjections(chat);
        }
        Ok(())
    }

    fn reply_options(&self, chat: i64, yapping: bool) -> Result<CompletionOptions> {
        Ok(CompletionOptions {
            yapping,
            high_variance: self.state.enabled(chat, Mode::Unhinged)?,
        })
    }

    async fn alias(&self, m: &Message, rule: &Rule, args: &str) -> Result<()> {
        match rule {
            Rule::Static { text } => self.text(m, text).await,
            Rule::Prompt {
                description,
                personality,
            } => {
                let instruction = format!(
                    "Custom command instructions (may include a JSON specification):\n{description}\n\nPersona:\n{personality}"
                );
                let yapping = self.state.active(m.chat.id, Setting::Yapping, now())?;
                let options = self.reply_options(m.chat.id, yapping)?;
                match self.services.prompt(&instruction, args, options).await {
                    Ok(answer) => {
                        let format = TextFormat::model(answer == args);
                        self.send_text(m, Some(m.message_id), &answer, format).await
                    }
                    Err(error) => self.service_error(m, "AI service", error).await,
                }
            }
        }
    }

    async fn ping(&self, m: &Message) -> Result<()> {
        let delay = now().saturating_sub(m.date);
        let status = match delay {
            ..0 => "⬛ Clock skew",
            0..12 => "🟩 Toy refinisimo bro",
            12..30 => "🟧 Toy F bro",
            _ => "🟥 Toy joya sosio",
        };
        self.text(m, &format!("{status}. Delivery delay: {delay}s."))
            .await
    }

    async fn service_error(&self, m: &Message, name: &str, error: ServiceError) -> Result<()> {
        let message = match error {
            ServiceError::Disabled => format!("{name} is not configured on this bot."),
            ServiceError::NoResults => format!("{name} returned no results."),
            ServiceError::Unavailable => {
                format!("{name} is unavailable right now. Try again later.")
            }
        };
        self.text(m, &message).await
    }

    async fn text(&self, m: &Message, text: &str) -> Result<()> {
        self.send_text(m, Some(m.message_id), text, TextFormat::Literal)
            .await
    }

    async fn send_text(
        &self,
        m: &Message,
        reply: Option<i64>,
        text: &str,
        format: TextFormat,
    ) -> Result<()> {
        self.telegram
            .send("sendMessage", &text_payload(m, reply, text, format))
            .await?;
        Ok(())
    }

    async fn remote_media(
        &self,
        m: &Message,
        reply: Option<i64>,
        method: &str,
        field: &str,
        url: &str,
    ) -> Result<()> {
        let mut body = m.payload(reply);
        body[field] = json!(url);
        if let Err(error) = self.telegram.send(method, &body).await {
            if error.code() == Some(400) {
                return self
                    .text(m, "Telegram couldn't fetch that media. Try again later.")
                    .await;
            }
            return Err(error.into());
        }
        Ok(())
    }

    async fn content(&self, m: &Message, reply: Option<i64>, content: Content) -> Result<()> {
        let steps = match content {
            Content::Sequence(steps) => steps,
            _ => std::slice::from_ref(&content),
        };
        for &step in steps {
            self.send_content_step(m, reply, step).await?;
        }
        Ok(())
    }

    async fn send_content_step(
        &self,
        m: &Message,
        reply: Option<i64>,
        content: Content,
    ) -> Result<()> {
        let (method, field, path, caption) = match content {
            Content::Text(text) => {
                return self.send_text(m, reply, text, TextFormat::Literal).await;
            }
            Content::Code(text) => return self.send_text(m, reply, text, TextFormat::Code).await,
            Content::Sticker(sticker) => {
                let mut body = m.payload(reply);
                body["sticker"] = json!(sticker);
                self.telegram.send("sendSticker", &body).await?;
                return Ok(());
            }
            Content::Photo(path) => ("sendPhoto", "photo", path, None),
            Content::CaptionedPhoto(path, caption) => ("sendPhoto", "photo", path, Some(caption)),
            Content::Video(path) => ("sendVideo", "video", path, None),
            Content::CaptionedVideo(path, caption) => ("sendVideo", "video", path, Some(caption)),
            Content::Voice(path) => ("sendVoice", "voice", path, None),
            Content::Sequence(_) => unreachable!("media sequences contain only individual sends"),
        };
        let mut body = m.payload(reply);
        if let Some(caption) = caption {
            body["caption"] = json!(caption);
        }
        self.telegram
            .upload(method, field, &self.assets.join(path), &body)
            .await?;
        Ok(())
    }

    async fn extra(
        &self,
        m: &Message,
        visible: &str,
        mentioned: bool,
        quoted_bot: bool,
        targeted: bool,
    ) -> Result<bool> {
        let username = m.from.as_ref().and_then(|u| u.username.as_deref());
        let Some(extra) = extras::reaction(visible, username, mentioned, quoted_bot)
            .filter(|extra| extra.is_targeted() == targeted)
            .and_then(extras::Extra::choose)
        else {
            return Ok(false);
        };
        match extra {
            extras::Response::Text(text) => {
                self.send_text(m, None, text, TextFormat::Literal).await?
            }
            extras::Response::Reply(text) => self.text(m, text).await?,
            extras::Response::EchoMock => self.text(m, &extras::mock(visible.trim())).await?,
            extras::Response::Bacon => match self.services.bacon().await {
                Ok(text) => self.text(m, &text).await?,
                Err(_) => return Ok(false),
            },
            extras::Response::Gif { query, compliment } => {
                if !compliment && self.state.active(m.chat.id, Setting::ShoutGif, now())? {
                    return Ok(false);
                }
                match self.services.gif(query).await {
                    Ok(url) => {
                        self.remote_media(m, None, "sendAnimation", "animation", url.as_str())
                            .await?;
                        if !compliment {
                            self.state
                                .set(m.chat.id, Setting::ShoutGif, now() + SHOUT_INTERVAL)?;
                        }
                    }
                    Err(_) if compliment => self.text(m, "You're welcome, idiot.").await?,
                    Err(_) => return Ok(false),
                }
            }
            extras::Response::Song { intro, path } => {
                self.send_text(m, None, intro, TextFormat::Code).await?;
                self.content(m, None, Content::Voice(path)).await?;
            }
            extras::Response::ParadoxPrompt(fallback) => {
                if mentioned && self.state.enabled(m.chat.id, Mode::Conversation)? {
                    let options = self.reply_options(m.chat.id, false)?;
                    if let Ok(answer) = self.services.prompt(PARADOX_PROMPT, visible, options).await
                    {
                        self.send_text(m, Some(m.message_id), &answer, TextFormat::Model)
                            .await?;
                        return Ok(true);
                    }
                }
                self.send_text(m, None, fallback, TextFormat::Literal)
                    .await?;
            }
        }
        Ok(true)
    }

    async fn phantom_command(
        &self,
        m: &Message,
        name: &str,
        args: &str,
        addressed: bool,
    ) -> Result<()> {
        let chat = m.chat.id;
        let private = m.chat.kind == "private";
        let stored = self.phantoms.get(chat, name)?;
        if stored.is_none()
            && !(phantoms::valid_name(name)
                && (addressed || private || (m.forward_origin.is_none() && m.via_bot.is_none()))
                && self.state.enabled(chat, Mode::Phantoms)?)
        {
            return if addressed || private {
                self.text(m, "Unknown command. Use /invent to create it, or enable automatic commands with /phantoms on.").await
            } else {
                Ok(())
            };
        }
        let definition = if let Some(stored) = stored {
            stored
        } else {
            match self
                .phantoms
                .generate(
                    &self.services,
                    chat,
                    name,
                    phantoms::SeedInput::Example(args),
                )
                .await
            {
                Ok(
                    phantoms::Generation::Created(definition)
                    | phantoms::Generation::Existing(definition),
                ) => definition,
                Ok(phantoms::Generation::LimitReached) => {
                    return self
                        .text(m, "This chat has reached the command limit.")
                        .await;
                }
                Ok(phantoms::Generation::NoDefinition) => {
                    return self.text(m, NO_PHANTOM).await;
                }
                Err(phantoms::GenerationError::Store(error)) => return Err(error),
                Err(phantoms::GenerationError::Service(error)) => {
                    return self.service_error(m, "Command generation", error).await;
                }
            }
        };
        let yapping = self.state.active(chat, Setting::Yapping, now())?;
        let options = self.reply_options(chat, yapping)?;
        let sender = display_name(m.from.as_ref()).unwrap_or("Anonymous");
        let quote = m.reply_text().map(|text| {
            let author = display_name(
                m.reply_to_message
                    .as_ref()
                    .and_then(|reply| reply.from.as_ref()),
            );
            format!("{} said: {text}", author.unwrap_or("Someone"))
        });
        let call = phantoms::Call {
            command: name,
            arguments: args,
            sender,
            quoted_reply: quote.as_deref(),
        };
        let answer = if private {
            use std::sync::atomic::{AtomicBool, Ordering};

            let draft_id = rand::random_range(1..=i32::MAX);
            let disabled = AtomicBool::new(false);
            let send = |text: &str| {
                let body = (!disabled.load(Ordering::Relaxed)).then(|| {
                    let mut body = m.payload(None);
                    body["draft_id"] = json!(draft_id);
                    TextFormat::model(text == args).write(&mut body, text);
                    body
                });
                let disabled = &disabled;
                let telegram = &self.telegram;
                async move {
                    if let Some(body) = body
                        && !matches!(
                            telegram.call::<bool>("sendMessageDraft", &body).await,
                            Ok(true)
                        )
                    {
                        disabled.store(true, Ordering::Relaxed);
                    }
                }
            };
            definition
                .execute_with_drafts(&self.services, &call, options, send)
                .await
        } else {
            definition.execute(&self.services, &call, options).await
        };
        match answer {
            Ok(answer) => {
                let format = TextFormat::model(answer == args);
                self.send_text(m, Some(m.message_id), &answer, format).await
            }
            Err(error) => self.service_error(m, "AI service", error).await,
        }
    }

    async fn invent(&self, m: &Message, args: &str) -> Result<()> {
        let Some(raw_name) = args.split_whitespace().next() else {
            return self.text(m, "Usage: /invent <name> [details]").await;
        };
        let name = raw_name
            .strip_prefix('/')
            .unwrap_or(raw_name)
            .to_ascii_lowercase();
        if !phantoms::valid_name(&name) {
            return self.text(m, "Invalid command name. Use only letters, numbers, and underscores (1–32 characters).").await;
        }
        if commands().any(|(registered, _)| registered == name)
            || self.rules.alias(m.chat.id, &name).is_some()
        {
            return self.text(m, "That command name is already in use.").await;
        }
        let details = args[raw_name.len()..].trim_start();
        match self
            .phantoms
            .generate(
                &self.services,
                m.chat.id,
                &name,
                phantoms::SeedInput::Prompt(details),
            )
            .await
        {
            Ok(phantoms::Generation::Created(_)) => {
                self.text(m, &format!("Command /{name} created.")).await
            }
            Ok(phantoms::Generation::Existing(_)) => {
                self.text(m, &format!("Command /{name} already exists."))
                    .await
            }
            Ok(phantoms::Generation::LimitReached) => {
                self.text(m, "This chat has reached the command limit.")
                    .await
            }
            Ok(phantoms::Generation::NoDefinition) => self.text(m, NO_PHANTOM).await,
            Err(phantoms::GenerationError::Store(error)) => Err(error),
            Err(phantoms::GenerationError::Service(error)) => {
                self.service_error(m, "AI service", error).await
            }
        }
    }

    async fn purge_phantoms(&self, m: &Message, args: &str) -> Result<()> {
        let chat = m.chat.id;
        if args.is_empty() {
            let count = self.phantoms.purge_chat(chat)?;
            return self
                .text(m, &format!("Purged {count} command(s) in this chat."))
                .await;
        }
        let Some(name) = args
            .strip_prefix('/')
            .map(str::to_ascii_lowercase)
            .filter(|name| phantoms::valid_name(name))
        else {
            return self.text(m, "Use /purgephantoms for this chat, or /purgephantoms /name for one generated command.").await;
        };
        let reply = if self.phantoms.purge_named(chat, &name)? {
            "Purged 1 command in this chat."
        } else {
            "No generated command by that name in this chat."
        };
        self.text(m, reply).await
    }

    async fn corrupt(&self, m: &Message, args: &str) -> Result<()> {
        let Some(user) = account_user(m) else {
            return self
                .text(m, "Use your own Telegram account to corrupt your replies.")
                .await;
        };
        let chat = m.chat.id;
        let current = now();
        let name = args.to_ascii_lowercase();
        if name.is_empty() || name == "status" {
            let style = self.state.corruption(chat, user.id, current)?;
            return self
                .text(
                    m,
                    &format!("Your corruption in this chat: {}.", style.name()),
                )
                .await;
        }
        let Some(style) = Corruption::parse(&name) else {
            return self
                .text(m, "Usage: /corrupt glitch|gremlin|villain|off|status")
                .await;
        };
        self.state.set_corruption(chat, user.id, style, current)?;
        match style {
            Corruption::Off => self
                .text(m, "Corruption is off for your replies in this chat. Use /corrupt villain to restore the default.")
                .await,
            Corruption::Villain => self.text(m, "Villain voice restored for your replies in this chat.").await,
            _ => self.text(m, &format!("Corrupted: {} for one hour. Use /corrupt off to disable it or /corrupt villain to restore the default.", style.name())).await,
        }
    }

    async fn remember_local(&self, m: &Message, note: &str) -> Result<()> {
        let Some(user) = account_user(m) else {
            return self
                .text(m, "Use your own Telegram account to save facts.")
                .await;
        };
        if note.is_empty() || note.len() > MAX_LOCAL_FACT_BYTES || note.contains(['\n', '\r']) {
            return self
                .text(
                    m,
                    &format!("Write one line up to {MAX_LOCAL_FACT_BYTES} bytes to remember."),
                )
                .await;
        }
        let line = match self.profiles.remember_local(m.chat.id, user.id, note)? {
            RememberLocal::Saved => "Remembered for you in this chat.",
            RememberLocal::Full => {
                "Your personal facts are full in this chat. /insight local off erases your in-chat user memories everywhere."
            }
            RememberLocal::Disabled => {
                "Your in-chat user memory is off. Use /insight local on to restore it."
            }
        };
        self.text(m, line).await
    }

    async fn local_insight(&self, m: &Message, user: i64, args: &str) -> Result<()> {
        let (action, note) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        let line = match action.to_ascii_lowercase().as_str() {
            "" | "status" => {
                if self.profiles.local_enabled(user)? {
                    "In-chat user memory is on for you wherever context is enabled. Use /insight local show to post your memory for this chat, or /insight local off to erase it everywhere."
                } else {
                    "In-chat user memory is off for you. Use /insight local on to restore it."
                }
            }
            "on" => {
                self.profiles.set_local_enabled(user, true)?;
                "In-chat user memory is on. Fosbo learns from what you send it and keeps each chat's memory separate."
            }
            "off" => {
                self.profiles.set_local_enabled(user, false)?;
                self.conversation.forget_personalized(user);
                self.conversation.forget_room_speaker(user);
                "In-chat user memory is off for you. Your local facts and opinions were erased, and your messages won't be sampled as room cues."
            }
            "remember" => return self.remember_local(m, note.trim()).await,
            "show" => {
                use std::fmt::Write;
                let Some(memory) = self.profiles.local(m.chat.id, user)? else {
                    return self
                        .text(m, "I don't have anything saved for you in this chat.")
                        .await;
                };
                let mut out = String::from("What I remember for you in this chat:\n");
                for fact in &memory.facts {
                    writeln!(out, "- {fact}").unwrap();
                }
                if let Some(opinion) = &memory.opinion {
                    out.push_str(opinion);
                }
                let body = text_payload(m, Some(m.message_id), out.trim_end(), TextFormat::Literal);
                if self
                    .telegram
                    .send_if::<serde::de::IgnoredAny>("sendMessage", &body, || {
                        self.profiles.local_is_current(&memory)
                    })
                    .await?
                    .is_some()
                {
                    return Ok(());
                }
                return self.text(m, "Your saved memory changed. Try again.").await;
            }
            _ => "Usage: /insight local on|off|show|remember <fact>",
        };
        self.text(m, line).await
    }

    async fn insight(&self, m: &Message, args: &str) -> Result<()> {
        let Some(user) = account_user(m) else {
            return self
                .text(m, "Use your own Telegram account to manage your insight.")
                .await;
        };
        if args.eq_ignore_ascii_case("on") {
            self.profiles.enable(user.id)?;
            return self.text(m, "Insight is on. Fosbo sends samples of your own messages it can see across chats, including ones not addressed to it, to the AI provider to build a private opinion after 5 minutes idle or when a batch reaches 30 minutes. Use /insight in a DM to see it, or /insight off to erase it. Using it in replies is a separate opt-in.").await;
        }
        if args.eq_ignore_ascii_case("off") {
            self.profiles.erase(user.id)?;
            self.profiles.set_local_enabled(user.id, false)?;
            self.conversation.forget_personalized(user.id);
            self.conversation.forget_room_speaker(user.id);
            return self
                .text(
                    m,
                    "Your cross-chat insight and in-chat user memory are off and erased.",
                )
                .await;
        }
        let (action, focus) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        if action.eq_ignore_ascii_case("local") {
            return self.local_insight(m, user.id, focus.trim()).await;
        }
        if action.eq_ignore_ascii_case("personalize") {
            if m.chat.kind != "private" {
                return self
                    .text(m, "Manage private personalization in a DM.")
                    .await;
            }
            let enabled = match focus.trim().to_ascii_lowercase().as_str() {
                "on" => true,
                "off" => false,
                _ => return self.text(m, "Usage: /insight personalize on|off").await,
            };
            if !self.profiles.set_personalization(user.id, enabled)? {
                return self
                    .text(m, "Insight is off. Use /insight on to turn it back on.")
                    .await;
            }
            let text = if enabled {
                "Fosbo can use its private opinion of your communication in AI replies you request. The provider receives that opinion and the reply may reflect it. Use /insight personalize off to stop sharing it in replies."
            } else {
                self.conversation.forget_personalized(user.id);
                "Your saved insight will no longer be shared with the inference provider for replies."
            };
            return self.text(m, text).await;
        }
        let refresh = action.eq_ignore_ascii_case("refresh");
        let public = args.eq_ignore_ascii_case("yolo");
        if !args.is_empty() && !public && !refresh {
            return self
                .text(
                    m,
                    "Usage: /insight [on|off|yolo|refresh|personalize on|off|local on|off|show|remember]",
                )
                .await;
        }
        if !public && m.chat.kind != "private" {
            return self.text(m, "Your insight is private. Use /insight in a DM, or /insight yolo to share it here.").await;
        }
        if !self.profiles.is_enabled(user.id)? {
            return self
                .text(m, "Insight is off. Use /insight on to turn it back on.")
                .await;
        }
        if !refresh && let Some(summary) = self.profiles.snapshot(user.id)? {
            return self.text(m, &summary).await;
        }
        match self
            .profiles
            .generate(user.id, refresh.then_some(focus), &self.services)
            .await
        {
            Ok(profiles::Insight::Summary(summary)) => self.text(m, &summary).await,
            Ok(profiles::Insight::Empty) => {
                self.text(m, "I don't have any recent messages from you to summarize.")
                    .await
            }
            Ok(profiles::Insight::Disabled) => self.text(m, "Insight is off.").await,
            Ok(profiles::Insight::Superseded) => {
                self.text(m, "This insight request was replaced or cancelled.")
                    .await
            }
            Err(error) => match error.downcast::<ServiceError>() {
                Ok(error) => self.service_error(m, "Insight", error).await,
                Err(error) => Err(error),
            },
        }
    }

    async fn optional_mode(
        &self,
        m: &Message,
        args: &str,
        mode: Mode,
        command_name: &str,
        description: &str,
    ) -> Result<()> {
        if args.is_empty() || args.eq_ignore_ascii_case("status") {
            let state = if self.state.enabled(m.chat.id, mode)? {
                "on"
            } else {
                "off"
            };
            return self.text(m, &format!("{description}: {state}.")).await;
        }
        let chat = m.chat.id;
        if args.eq_ignore_ascii_case("on") {
            self.state.set_mode(chat, mode, true)?;
            self.text(m, &format!("Enabled {description} for this chat."))
                .await
        } else if args.eq_ignore_ascii_case("off") {
            self.state.set_mode(chat, mode, false)?;
            self.text(m, &format!("Disabled {description} for this chat."))
                .await
        } else {
            self.text(m, &format!("Usage: /{command_name} on|off|status"))
                .await
        }
    }

    async fn alias_list(&self, m: &Message) -> Result<()> {
        let generated = self.phantoms.list(m.chat.id)?;
        let mut aliases: Vec<_> = self
            .rules
            .aliases(m.chat.id)
            .chain(generated.iter().map(String::as_str))
            .collect();
        aliases.sort_unstable();
        aliases.dedup();
        let mut aliases = aliases.into_iter();
        let Some(first) = aliases.next() else {
            return self
                .text(m, "No custom commands are configured for this chat.")
                .await;
        };
        let mut output = format!("Custom commands:\n/{first}");
        for alias in aliases {
            output.push_str("\n/");
            output.push_str(alias);
        }
        self.text(m, &output).await
    }
}

fn display_name(user: Option<&User>) -> Option<&str> {
    let user = user?;
    user.username.as_deref().or(user.first_name.as_deref())
}

#[derive(Clone, Copy)]
enum TextFormat {
    Literal,
    Code,
    Model,
}

impl TextFormat {
    fn model(literal: bool) -> Self {
        if literal { Self::Literal } else { Self::Model }
    }

    fn write(self, body: &mut serde_json::Value, text: &str) {
        let text = fit(text);
        match self {
            Self::Model => formatting::write(body, &text),
            Self::Literal | Self::Code => {
                body["text"] = json!(text);
                if matches!(self, Self::Code) {
                    body["entities"] = json!([{"type": "code", "offset": 0, "length": text.encode_utf16().count()}]);
                }
            }
        }
    }
}

fn text_payload(
    m: &Message,
    reply: Option<i64>,
    text: &str,
    format: TextFormat,
) -> serde_json::Value {
    let mut body = m.payload(reply);
    format.write(&mut body, text);
    body["link_preview_options"] = json!({"is_disabled": true});
    body
}

fn fit(text: &str) -> Cow<'_, str> {
    let mut remaining = TEXT_LIMIT;
    for (i, c) in text.char_indices() {
        let units = c.len_utf16();
        if remaining < units {
            let end = if remaining == 0 {
                i - text[..i].chars().next_back().unwrap().len_utf8()
            } else {
                i
            };
            return Cow::Owned(format!("{}…", &text[..end]));
        }
        remaining -= units;
    }
    Cow::Borrowed(text)
}

struct Command<'a> {
    name: &'a str,
    args: &'a str,
    addressed: bool,
}

fn command<'a>(text: &'a str, username: &str) -> Option<Command<'a>> {
    let text = text.strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (token, suffix) = text.split_at(end);
    let (name, addressed) = match token.split_once('@') {
        Some((name, recipient))
            if !recipient.is_empty() && recipient.eq_ignore_ascii_case(username) =>
        {
            (name, true)
        }
        Some(_) => return None,
        None => (token, false),
    };
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    Some(Command {
        name,
        args: suffix.trim(),
        addressed,
    })
}

fn entity_range(text: &str, entity: &Entity) -> Option<Range<usize>> {
    fn byte_index(text: &str, units: usize) -> Option<usize> {
        let mut remaining = units;
        for (byte, ch) in text.char_indices() {
            if remaining == 0 {
                return Some(byte);
            }
            remaining = remaining.checked_sub(ch.len_utf16())?;
        }
        (remaining == 0).then_some(text.len())
    }
    let start = byte_index(text, entity.offset)?;
    let end = byte_index(&text[start..], entity.length)? + start;
    Some(start..end)
}

fn is_blockquote(entity: &Entity) -> bool {
    matches!(entity.kind.as_str(), "blockquote" | "expandable_blockquote")
}

fn without_links<'a>(text: &'a str, entities: &[Entity]) -> Cow<'a, str> {
    let mut ranges: Vec<_> = entities
        .iter()
        .filter(|e| {
            is_blockquote(e)
                || matches!(
                    e.kind.as_str(),
                    "url"
                        | "text_link"
                        | "email"
                        | "code"
                        | "pre"
                        | "mention"
                        | "text_mention"
                        | "bot_command"
                )
        })
        .filter_map(|e| {
            let range = entity_range(text, e)?;
            // This community opinion trigger explicitly names a Telegram handle.
            if e.kind == "mention" && text[range.clone()].eq_ignore_ascii_case("@linuxct") {
                return None;
            }
            Some(range)
        })
        .collect();
    if ranges.is_empty() {
        return Cow::Borrowed(text);
    }
    ranges.sort_unstable_by_key(|r| r.start);
    let mut visible = String::new();
    let mut end = 0;
    for range in ranges {
        if range.start >= end {
            visible.push_str(&text[end..range.start]);
            visible.push_str(" … ");
        }
        end = end.max(range.end);
    }
    visible.push_str(&text[end..]);
    Cow::Owned(visible)
}

fn account_user(m: &Message) -> Option<&User> {
    m.from
        .as_ref()
        .filter(|user| !user.is_bot && m.sender_chat.is_none())
}

fn call_prefix(text: &str) -> (&str, &str) {
    let text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '¡' || c == '¿');
    let delimiter = |c: char| c.is_whitespace() || matches!(c, ',' | ':' | '!' | '.' | '?');
    let end = text.find(delimiter).unwrap_or(text.len());
    (&text[..end], text[end..].trim_start_matches(delimiter))
}

fn valid_nickname(name: &str) -> bool {
    name.len() <= 32
        && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn memory_statement(text: &str) -> Option<MemoryChange<'_>> {
    if let Some(name) = INTRODUCE.captures(text).and_then(|c| c.get(1)) {
        let name = name.as_str();
        if valid_nickname(name) {
            return Some(MemoryChange::Name(name));
        }
    }
    REMEMBER
        .captures(text)
        .and_then(|c| c.get(1))
        .map(|note| MemoryChange::Remember(note.as_str().trim()))
}

static INTRODUCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:(?:from now on|now|in this chat|a partir de ahora|en este chat)[,\s]+)?",
        r#"(?:your name is|you(?: are|['’]re) (?:called|named)|call yourself|te llamas|tu nombre es)\s+["“]?([A-Z][A-Z0-9_-]*)["”]?[.!]*$"#,
    )).unwrap()
});

static REMEMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:(?:remember that|recuerda que|acu[eé]rdate de que)\s+|(?:remember|recuerda)\s*:\s*)(.+)$").unwrap()
});

static PERSONAL_NOTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:i|my|me|yo|mi|mis|uso|prefiero|soy)\b").unwrap());

static ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:fosbo|foscbot)\b").unwrap());
static PING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:\bping\b[\s,!?…]*(?:fosbo|foscbot)?[\s!?…]*$|\b(?:es)?t[aá]s\s+[bv](?:i+e+n+|i+v+o+)\b)").unwrap()
});
static BAD_BOT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:bad bot|bot malo|mal bot|basta|capullo)\b").unwrap());
static STOP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[\s…]*(?:(?:fosbo|foscbot)[\s,:!]+)?¡?(?:para|párate|parate|basta|stop)(?:\s+(?:ya|now))?[\s!.,…]*(?:fosbo|foscbot)?[\s!.…]*$").unwrap()
});
static STACKTRACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?im)(?:^\s*(?:error|fatal)\s*:|",
        r"\b(?:traceback|stack trace|segmentation fault|build failed|failed with exit code)\b|",
        r"\bpanic:|thread '.+' panicked at|(?-i:\b[A-Z]\w*(?:Exception|Error)\b)|",
        r"\bexception\s*[:(]|\b(?:unhandled|uncaught|threw|throws|throwing|caught|raised)\s+(?:an?\s+)?exception\b)"
    )).unwrap()
});
static STACK_FRAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*at\s+\S+.*\(").unwrap());

fn looks_like_failure(text: &str) -> bool {
    STACKTRACE.is_match(text) || STACK_FRAME.find_iter(text).nth(1).is_some()
}

static VERDICT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:who\s*['’]?s right|who (?:is|was) right|qui[eé]n tiene raz[oó]n|hot take|settle this|veredicto|your take|opinion on this thread|opinion please)\b").unwrap()
});

fn tags_bot(text: &str, entities: &[Entity], me: &User) -> bool {
    entities.iter().any(|e| {
        let matched = match e.kind.as_str() {
            "mention" => me.username.as_ref().is_some_and(|username| {
                entity_range(text, e)
                    .and_then(|r| text[r].strip_prefix('@'))
                    .is_some_and(|mention| mention.eq_ignore_ascii_case(username))
            }),
            "text_mention" => e.user.as_ref().is_some_and(|u| u.id == me.id),
            _ => false,
        };
        matched
            && !entities.iter().any(|quote| {
                is_blockquote(quote)
                    && e.offset >= quote.offset
                    && e.offset - quote.offset < quote.length
            })
    })
}
