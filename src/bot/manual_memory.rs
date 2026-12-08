use anyhow::Result;

use super::{
    Bot, MemoryChange, TextFormat, account_user, call_prefix, memory_statement, now, text_payload,
    valid_nickname,
};
use crate::{
    memory::{self, Action, Receipt, Request},
    state::{
        Mode,
        memory::{Capture, LIMIT, Pending},
    },
    telegram::{Message, SentMessage},
};

impl Bot {
    pub(crate) async fn run_reminders(&self) -> Result<()> {
        memory::run_scheduler(&self.state, &self.telegram, now).await
    }

    pub(super) fn memory_call<'a>(&self, m: &Message, text: &'a str) -> Result<Option<&'a str>> {
        let (lead, rest) = call_prefix(text);
        let (name, tail) = if ["hey", "oye", "hola", "ey"]
            .iter()
            .any(|greeting| lead.eq_ignore_ascii_case(greeting))
        {
            call_prefix(rest)
        } else {
            (lead, rest)
        };
        if ["fosbo", "foscbot"]
            .iter()
            .any(|alias| name.eq_ignore_ascii_case(alias))
            || name.strip_prefix('@').is_some_and(|handle| {
                self.me
                    .username
                    .as_deref()
                    .is_some_and(|bot| handle.eq_ignore_ascii_case(bot))
            })
            || (lead != name
                && valid_nickname(name)
                && self.state.nickname_matches(m.chat.id, name)?)
        {
            return Ok(Some(tail));
        }
        Ok(None)
    }

    pub(super) async fn manual_memory(&self, m: &Message, request: Request<'_>) -> Result<bool> {
        let user = account_user(m);
        if user.is_none() && !m.anonymous_admin() {
            self.text(m, "A chat member needs to make that memory request.")
                .await?;
            return Ok(true);
        }
        let direct = match request {
            Request::Forget => {
                self.forget_manual_memory(m, None).await?;
                return Ok(true);
            }
            Request::Recall(question) => {
                if self.state.enabled(m.chat.id, Mode::Conversation)? {
                    let reply =
                        memory::recall(&self.state, &self.services, m.chat.id, question).await?;
                    self.text(m, &reply).await?;
                } else {
                    self.text(m, "Chat context is off. Use /memory or /memory items to see what I've saved here.").await?;
                }
                return Ok(true);
            }
            Request::Save(text) => memory::save(m, text)?,
            Request::Infer(request) => {
                memory::interpret(&self.state, &self.services, m, request).await?
            }
        };
        match direct {
            Action::Store(entry) => {
                if let Some(user) = user {
                    self.state
                        .cancel_pending_save(m.chat.id, m.thread(), user.id)?;
                }
                if let Some(id) = entry.store(&self.state, m)? {
                    self.memory_receipt(m, id, &entry.receipt).await?;
                } else {
                    self.memory_full(m).await?;
                }
            }
            Action::QueueSave => {
                let Some(user) = user else {
                    self.text(
                        m,
                        "Reply directly to the item to save it as an anonymous admin.",
                    )
                    .await?;
                    return Ok(true);
                };
                let at = now();
                self.state.queue_save(
                    Pending {
                        chat: m.chat.id,
                        thread: m.thread(),
                        user: user.id,
                        after_id: m.message_id,
                        expires_at: at + 5 * 60,
                    },
                    at,
                )?;
                self.text(m, "Reply here with the text or media, or send it in this topic within five minutes, and I'll save it.").await?;
            }
            Action::LegacyNote(note) => {
                let note = if let Request::Infer(request) = request
                    && let Some(MemoryChange::Remember(original)) = memory_statement(request)
                {
                    original
                } else {
                    note.trim()
                };
                self.change_memory(m, MemoryChange::Remember(note)).await?;
            }
            Action::Say(message) => self.text(m, message).await?,
            Action::Unavailable(error) => self.service_error(m, "Memory inference", error).await?,
            Action::Ignore => return Ok(false),
        }
        Ok(true)
    }

    pub(super) async fn capture_manual_memory(&self, m: &Message) -> Result<bool> {
        let Some(user) = account_user(m).filter(|_| m.via_bot.is_none()) else {
            return Ok(false);
        };
        if m.text.is_none() && m.sticker.is_none() && !m.media.has_file() {
            return Ok(false);
        }
        match memory::capture(&self.state, m, user.id, now())? {
            Capture::Inactive => return Ok(false),
            Capture::Full => self.memory_full(m).await?,
            Capture::Saved(id) => self.memory_receipt(m, id, &Receipt::Replay).await?,
        }
        Ok(true)
    }

    async fn memory_receipt(&self, m: &Message, id: i64, receipt: &Receipt) -> Result<()> {
        let confirmation = receipt.confirmation(&self.services).await;
        let body = text_payload(
            m,
            Some(m.message_id),
            &format!("{confirmation}\nMemory m{id}. Reply ‘Fosbo, forget this’ to remove it."),
            TextFormat::Literal,
        );
        let sent: SentMessage = self.telegram.send_result("sendMessage", &body).await?;
        self.state
            .bind_memory_message(m.chat.id, id, sent.message_id)
    }

    async fn memory_full(&self, m: &Message) -> Result<()> {
        self.text(m, &format!("This chat has room for {LIMIT} manual memories. Use /memory items and /memory forget m<number> to make room.")).await
    }

    pub(super) async fn forget_manual_memory(&self, m: &Message, id: Option<i64>) -> Result<()> {
        let deleted = if let Some(id) = id {
            self.state.forget_item(m.chat.id, id)?
        } else {
            let reply_to = m
                .same_chat_reply()
                .map(|reply| reply.message_id)
                .or_else(|| {
                    m.same_chat_external_reply()
                        .and_then(|reply| reply.message_id)
                });
            let Some(message) = reply_to else {
                return self.text(m, "Reply to a memory or reminder from this chat, or use /memory forget m<number>.").await;
            };
            self.state.forget_item_by_reply(m.chat.id, message)?
        };
        let line = if deleted {
            self.conversation.clear_chat(m.chat.id);
            "Deleted that memory in this chat."
        } else {
            "That message isn't linked to a saved memory in this chat. Use /memory items to check."
        };
        self.text(m, line).await
    }
}
