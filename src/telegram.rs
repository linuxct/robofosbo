pub(crate) mod formatting;

use std::{future::Future, path::Path, time::Duration};

use reqwest::{Client, RequestBuilder, multipart};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub(crate) const POLL_SECONDS: u64 = 25;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub(crate) struct Telegram {
    client: Client,
    base: String,
}

#[derive(Debug)]
pub(crate) enum Error {
    Transport,
    Response,
    Api {
        code: u16,
        retry_after: Option<u64>,
        hint: Option<&'static str>,
    },
    Asset(std::io::Error),
}

impl Error {
    pub(crate) fn code(&self) -> Option<u16> {
        match self {
            Self::Api { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub(crate) fn retry_after(&self) -> Option<u64> {
        match self {
            Self::Api {
                code: 429,
                retry_after,
                ..
            } => *retry_after,
            _ => None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport => f.write_str("Telegram request failed"),
            Self::Response => f.write_str("Telegram returned an invalid response"),
            Self::Api { code, hint, .. } => {
                write!(f, "Telegram Bot API error {code}")?;
                if let Some(hint) = hint {
                    write!(f, ": {hint}")?;
                }
                Ok(())
            }
            Self::Asset(error) => write!(f, "could not open media asset: {error}"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Deserialize)]
struct Envelope<T> {
    ok: bool,
    result: Option<T>,
    error_code: Option<u16>,
    description: Option<String>,
    parameters: Option<Parameters>,
}

#[derive(Deserialize)]
struct Parameters {
    retry_after: Option<u64>,
}

impl Telegram {
    pub(crate) fn new(client: Client, token: &str) -> Self {
        Self {
            client,
            base: format!("https://api.telegram.org/bot{token}/"),
        }
    }

    #[cfg(test)]
    pub(crate) fn local(client: Client, base: String) -> Self {
        Self { client, base }
    }

    fn request(&self, method: &str) -> RequestBuilder {
        self.client
            .post(format!("{}{method}", self.base))
            .timeout(REQUEST_TIMEOUT)
    }

    async fn execute<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, Error> {
        let response = request.send().await.map_err(|_| Error::Transport)?;
        let status = response.status();
        let body = response.json::<Envelope<T>>().await;
        match body {
            Ok(body) if body.ok && status.is_success() => body.result.ok_or(Error::Response),
            Ok(body) if !body.ok => {
                let code = body.error_code.unwrap_or(status.as_u16());
                // Never echo arbitrary remote descriptions into logs.
                let hint = match (code, body.description.as_deref()) {
                    (409, Some(description))
                        if description.contains("other getUpdates request") =>
                    {
                        Some("another process is polling this bot token; stop the other poller")
                    }
                    (409, Some(description)) if description.contains("webhook is active") => {
                        Some("a webhook is active; stop the webhook deployment before cutover")
                    }
                    _ => None,
                };
                Err(Error::Api {
                    code,
                    retry_after: body.parameters.and_then(|p| p.retry_after),
                    hint,
                })
            }
            _ if !status.is_success() => Err(Error::Api {
                code: status.as_u16(),
                retry_after: None,
                hint: None,
            }),
            _ => Err(Error::Response),
        }
    }

    pub(crate) async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &Value,
    ) -> Result<T, Error> {
        Self::execute(self.request(method).json(body)).await
    }

    pub(crate) async fn poll(&self, offset: Option<i64>) -> Result<Vec<Value>, Error> {
        let mut body = json!({
            "timeout": POLL_SECONDS,
            "limit": 32,
            "allowed_updates": ["message", "inline_query"],
        });
        if let Some(offset) = offset {
            body["offset"] = json!(offset);
        }
        Self::execute(
            self.request("getUpdates")
                .timeout(Duration::from_secs(POLL_SECONDS + 10))
                .json(&body),
        )
        .await
    }

    pub(crate) async fn send(&self, method: &str, body: &Value) -> Result<(), Error> {
        self.send_result::<serde::de::IgnoredAny>(method, body)
            .await
            .map(drop)
    }

    pub(crate) async fn send_result<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &Value,
    ) -> Result<T, Error> {
        retry_rate_limit(|| self.call(method, body)).await
    }

    pub(crate) async fn send_if<T: DeserializeOwned>(
        &self,
        method: &str,
        body: &Value,
        current: impl Fn() -> anyhow::Result<bool>,
    ) -> anyhow::Result<Option<T>> {
        retry_rate_limit(|| async {
            match current() {
                Ok(true) => self.call(method, body).await.map(|sent| Ok(Some(sent))),
                Ok(false) => Ok(Ok(None)),
                Err(error) => Ok(Err(error)),
            }
        })
        .await?
    }

    pub(crate) async fn upload(
        &self,
        method: &str,
        field: &'static str,
        path: &Path,
        body: &Value,
    ) -> Result<(), Error> {
        retry_rate_limit(|| async {
            let part = multipart::Part::file(path).await.map_err(Error::Asset)?;
            let mut form = multipart::Form::new().part(field, part);
            for (key, value) in body.as_object().expect("message payload is an object") {
                let part = value
                    .as_str()
                    .map_or_else(|| value.to_string(), str::to_owned);
                form = form.text(key.clone(), part);
            }
            Self::execute::<serde::de::IgnoredAny>(
                self.request(method).timeout(UPLOAD_TIMEOUT).multipart(form),
            )
            .await
        })
        .await
        .map(drop)
    }
}

// A 429 confirms Telegram did not send the message. Transport errors are ambiguous;
// retrying those can produce duplicates.
async fn retry_rate_limit<T, F: Future<Output = Result<T, Error>>>(
    mut call: impl FnMut() -> F,
) -> Result<T, Error> {
    match call().await {
        Err(error) if matches!(error.retry_after(), Some(0..=5)) => {
            tokio::time::sleep(Duration::from_secs(error.retry_after().unwrap().max(1))).await;
            call().await
        }
        result => result,
    }
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Update {
    pub(crate) update_id: i64,
    pub(crate) message: Option<Message>,
    pub(crate) inline_query: Option<InlineQuery>,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct InlineQuery {
    pub(crate) id: String,
    pub(crate) query: String,
}

#[derive(Deserialize)]
pub(crate) struct BotIdentity {
    #[serde(flatten)]
    pub(crate) user: User,
    #[serde(default)]
    pub(crate) can_read_all_group_messages: bool,
    #[serde(default)]
    pub(crate) supports_inline_queries: bool,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct User {
    pub(crate) id: i64,
    #[serde(default)]
    pub(crate) is_bot: bool,
    pub(crate) username: Option<String>,
    pub(crate) first_name: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Chat {
    pub(crate) id: i64,
    #[serde(rename = "type")]
    pub(crate) kind: String,
}

#[derive(Deserialize)]
pub(crate) struct SentMessage {
    pub(crate) message_id: i64,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Message {
    pub(crate) message_id: i64,
    pub(crate) message_thread_id: Option<i64>,
    #[serde(default)]
    pub(crate) is_topic_message: bool,
    #[serde(default)]
    pub(crate) is_automatic_forward: bool,
    pub(crate) forward_origin: Option<ForwardOrigin>,
    pub(crate) date: i64,
    pub(crate) from: Option<User>,
    pub(crate) via_bot: Option<User>,
    pub(crate) chat: Chat,
    pub(crate) sender_chat: Option<Chat>,
    pub(crate) text: Option<String>,
    pub(crate) caption: Option<String>,
    #[serde(default)]
    pub(crate) entities: Vec<Entity>,
    #[serde(default)]
    pub(crate) caption_entities: Vec<Entity>,
    pub(crate) reply_to_message: Option<Reply>,
    pub(crate) quote: Option<TextQuote>,
    pub(crate) external_reply: Option<ExternalReply>,
    #[serde(default)]
    pub(crate) has_protected_content: bool,
    #[serde(flatten)]
    pub(crate) media: Media,
    pub(crate) sticker: Option<Sticker>,
    pub(crate) migrate_to_chat_id: Option<i64>,
    pub(crate) migrate_from_chat_id: Option<i64>,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct ForwardOrigin {}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Reply {
    pub(crate) message_id: i64,
    pub(crate) chat: Option<Chat>,
    pub(crate) from: Option<User>,
    pub(crate) text: Option<String>,
    pub(crate) caption: Option<String>,
    pub(crate) sticker: Option<Sticker>,
    #[serde(default)]
    pub(crate) has_protected_content: bool,
    #[serde(flatten)]
    pub(crate) media: Media,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct ExternalReply {
    pub(crate) chat: Option<Chat>,
    pub(crate) message_id: Option<i64>,
    pub(crate) origin: Option<ExternalOrigin>,
    pub(crate) sticker: Option<Sticker>,
    #[serde(default)]
    pub(crate) has_protected_content: bool,
    #[serde(flatten)]
    pub(crate) media: Media,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct ExternalOrigin {
    pub(crate) sender_user: Option<User>,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct TextQuote {
    pub(crate) text: String,
}

#[derive(Default, Deserialize, serde::Serialize)]
pub(crate) struct Media {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) photo: Vec<File>,
    pub(crate) animation: Option<File>,
    pub(crate) video: Option<File>,
    pub(crate) video_note: Option<File>,
    pub(crate) audio: Option<File>,
    pub(crate) voice: Option<File>,
    pub(crate) document: Option<File>,
}

impl Media {
    pub(crate) fn has_file(&self) -> bool {
        !self.photo.is_empty()
            || self.animation.is_some()
            || self.video.is_some()
            || self.video_note.is_some()
            || self.audio.is_some()
            || self.voice.is_some()
            || self.document.is_some()
    }
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct File {
    pub(crate) file_id: String,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Sticker {
    pub(crate) set_name: Option<String>,
    pub(crate) emoji: Option<String>,
    pub(crate) file_id: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
pub(crate) struct Entity {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) offset: usize,
    pub(crate) length: usize,
    pub(crate) user: Option<User>,
}

#[derive(Deserialize)]
pub(crate) struct WebhookInfo {
    pub(crate) url: String,
}

impl Message {
    pub(crate) fn chat_upgrade(&self) -> Option<(i64, i64)> {
        self.migrate_to_chat_id
            .map(|to| (self.chat.id, to))
            .or_else(|| self.migrate_from_chat_id.map(|from| (from, self.chat.id)))
    }

    pub(crate) fn anonymous_admin(&self) -> bool {
        matches!(self.chat.kind.as_str(), "group" | "supergroup")
            && self
                .sender_chat
                .as_ref()
                .is_some_and(|sender| sender.id == self.chat.id)
    }

    pub(crate) fn text_and_entities(&self) -> (&str, &[Entity]) {
        if let Some(text) = &self.text {
            (text, &self.entities)
        } else {
            (
                self.caption.as_deref().unwrap_or_default(),
                &self.caption_entities,
            )
        }
    }

    pub(crate) fn thread(&self) -> Option<i64> {
        self.message_thread_id
            .filter(|&thread| (self.is_topic_message && thread != 1) || self.chat.kind == "private")
    }

    pub(crate) fn same_chat_reply(&self) -> Option<&Reply> {
        self.reply_to_message.as_ref().filter(|reply| {
            reply
                .chat
                .as_ref()
                .is_none_or(|chat| chat.id == self.chat.id)
        })
    }

    pub(crate) fn same_chat_external_reply(&self) -> Option<&ExternalReply> {
        self.external_reply.as_ref().filter(|reply| {
            reply
                .chat
                .as_ref()
                .is_some_and(|chat| chat.id == self.chat.id)
        })
    }

    pub(crate) fn same_chat_reply_user(&self) -> Option<&User> {
        self.same_chat_reply()
            .and_then(|reply| reply.from.as_ref())
            .or_else(|| {
                self.same_chat_external_reply()?
                    .origin
                    .as_ref()?
                    .sender_user
                    .as_ref()
            })
    }

    pub(crate) fn reply_text(&self) -> Option<&str> {
        let reply = self.reply_to_message.as_ref()?;
        reply.text.as_deref().or(reply.caption.as_deref())
    }

    pub(crate) fn payload(&self, reply_to: Option<i64>) -> Value {
        message_payload(self.chat.id, self.thread(), reply_to)
    }
}

pub(crate) fn message_payload(chat: i64, thread: Option<i64>, reply_to: Option<i64>) -> Value {
    let mut body = json!({"chat_id": chat});
    if let Some(message_id) = reply_to {
        body["reply_parameters"] =
            json!({"message_id": message_id, "allow_sending_without_reply": true});
    }
    if let Some(thread) = thread {
        body["message_thread_id"] = json!(thread);
    }
    body
}
