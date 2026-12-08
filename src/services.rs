use std::{env, fmt, future::Future, time::Duration};

use anyhow::{Result, anyhow};
use reqwest::{Client, RequestBuilder, Response, Url, header::HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{
    sync::{Semaphore, SemaphorePermit, mpsc},
    time::{Instant, timeout},
};

use crate::improv::{Improv, Mood, REPLY_WORDING};
use crate::telegram::formatting;

const AI_TIMEOUT: Duration = Duration::from_secs(20);
const AI_CONCURRENT: usize = 4;
// FOSC's Gemma endpoint rejects temperatures over 2.0.
const GEMMA_BANTER_TEMPERATURE: f32 = 2.0;
const DRAFT_INTERVAL: Duration = Duration::from_millis(500);
const DRAFT_TIMEOUT: Duration = Duration::from_millis(400);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(5);
const JSON_LIMIT: usize = 256 * 1024;
const TEXT_LIMIT: usize = 4 * 1024;
pub(crate) const AI_INPUT_LIMIT: usize = 8 * 1024;
const AI_INSTRUCTION_LIMIT: usize = 8 * 1024;
const OPENAI_DEFAULT_BASE: &str = "https://api.openai.com/v1";
const GIPHY_SEARCH: &str = "https://api.giphy.com/v1/gifs/search";
const INSPIRO_GENERATE: &str = "https://inspirobot.me/api?generate=true";
const YESNO_FORCE_NO: &str = "https://yesno.wtf/api?force=no";
const INSULT_GENERATE: &str = "https://evilinsult.com/generate_insult.php?lang=en";
const BACON_IPSUM: &str = "https://baconipsum.com/api/?type=all-meat&sentences=1&format=json";

pub(crate) struct Services {
    client: Client,
    ai: Option<AiConfig>,
    ai_slots: Semaphore,
    giphy_key: Option<String>,
}

pub(crate) struct Inference<'a> {
    client: &'a Client,
    config: &'a AiConfig,
    _slot: SemaphorePermit<'a>,
}

#[derive(Clone, Copy)]
pub(crate) struct CompletionOptions {
    pub(crate) yapping: bool,
    pub(crate) high_variance: bool,
}

impl CompletionOptions {
    pub(crate) const fn standard(yapping: bool) -> Self {
        Self {
            yapping,
            high_variance: false,
        }
    }
}

struct AiConfig {
    endpoint: Url,
    openai: bool,
    authorization: HeaderValue,
    model: String,
    reasoning_effort: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ServiceError {
    Disabled,
    NoResults,
    Unavailable,
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Disabled => "service is not configured",
            Self::NoResults => "service returned no results",
            Self::Unavailable => "service is unavailable",
        })
    }
}

impl std::error::Error for ServiceError {}

impl Services {
    pub(crate) fn from_env(client: Client) -> Result<Self> {
        Ok(Self {
            client,
            ai: AiConfig::from_env()?,
            ai_slots: Semaphore::new(AI_CONCURRENT),
            giphy_key: optional_env("GIPHY_API_KEY")?
                .map(|key| token(key, "GIPHY_API_KEY"))
                .transpose()?,
        })
    }

    #[cfg(test)]
    pub(crate) fn unconfigured(client: Client) -> Self {
        Self {
            client,
            ai: None,
            ai_slots: Semaphore::new(AI_CONCURRENT),
            giphy_key: None,
        }
    }

    pub(crate) fn configured(&self) -> bool {
        self.ai.is_some()
    }

    pub(crate) async fn inference(&self) -> Result<Inference<'_>, ServiceError> {
        let config = self.ai.as_ref().ok_or(ServiceError::Disabled)?;
        // Tokio grants slots in waiter order. The update dispatcher bounds the
        // number of waiters and keeps successive turns in the same chat ordered.
        let slot = self.ai_slots.acquire().await.expect("AI slots remain open");
        Ok(Inference {
            client: &self.client,
            config,
            _slot: slot,
        })
    }

    // Chat-facing replies without conversation history.
    pub(crate) async fn prompt(
        &self,
        instruction: &str,
        input: &str,
        options: CompletionOptions,
    ) -> Result<String, ServiceError> {
        let inference = self.inference().await?;
        let instruction = prompt_instruction(instruction, options, true);
        inference
            .complete(&prompt_messages(&instruction, input), options)
            .await
    }

    pub(crate) async fn prompt_with_drafts<Fut>(
        &self,
        instruction: &str,
        input: &str,
        options: CompletionOptions,
        draft: impl FnMut(&str) -> Fut + Send,
    ) -> Result<String, ServiceError>
    where
        Fut: Future<Output = ()> + Send,
    {
        let inference = self.inference().await?;
        let instruction = prompt_instruction(instruction, options, true);
        let request =
            inference.completion_request(&prompt_messages(&instruction, input), options, true);
        // Draft delivery must not slow provider reads or build up a backlog.
        let (drafts, pending) = mpsc::channel(1);
        let read = async move {
            let _inference = inference;
            read_completion_stream(request, answer_limit(options.yapping), drafts).await
        };
        let (answer, ()) = tokio::join!(read, send_drafts(pending, draft));
        answer
    }

    #[cfg(test)]
    pub(crate) fn test_ai(client: Client, endpoint: Url, model: &str) -> Self {
        Self {
            client,
            ai: Some(AiConfig {
                openai: is_openai(&endpoint),
                endpoint,
                authorization: HeaderValue::from_static("Bearer mock-key"),
                model: model.into(),
                reasoning_effort: None,
            }),
            ai_slots: Semaphore::new(AI_CONCURRENT),
            giphy_key: None,
        }
    }

    pub(crate) async fn gif(&self, query: &str) -> Result<Url, ServiceError> {
        let key = self.giphy_key.as_deref().ok_or(ServiceError::Disabled)?;
        let mut endpoint = Url::parse(GIPHY_SEARCH).expect("valid Giphy endpoint");
        endpoint
            .query_pairs_mut()
            .extend_pairs([("api_key", key), ("q", query), ("limit", "10")]);
        let response: GiphyResponse =
            read_json(self.client.get(endpoint).timeout(MEDIA_TIMEOUT)).await?;
        response.first_video()
    }

    pub(crate) async fn quote(&self) -> Result<Url, ServiceError> {
        let response = read_text(self.client.get(INSPIRO_GENERATE).timeout(MEDIA_TIMEOUT)).await?;
        media_url(&response, |host| host == "generated.inspirobot.me")
    }

    pub(crate) async fn no(&self) -> Result<Url, ServiceError> {
        let response: Decision =
            read_json(self.client.get(YESNO_FORCE_NO).timeout(MEDIA_TIMEOUT)).await?;
        if response.answer != "no" {
            return Err(ServiceError::Unavailable);
        }
        media_url(&response.image, |host| host == "yesno.wtf")
    }

    pub(crate) async fn insult(&self) -> Result<String, ServiceError> {
        read_text(self.client.get(INSULT_GENERATE).timeout(MEDIA_TIMEOUT)).await
    }

    pub(crate) async fn bacon(&self) -> Result<String, ServiceError> {
        let paragraphs: Vec<String> =
            read_json(self.client.get(BACON_IPSUM).timeout(MEDIA_TIMEOUT)).await?;
        paragraphs
            .into_iter()
            .find(|line| !line.trim().is_empty())
            .ok_or(ServiceError::NoResults)
    }
}

impl<'config> Inference<'config> {
    pub(crate) async fn prompt(
        &self,
        instruction: &str,
        input: &str,
        options: CompletionOptions,
    ) -> Result<String, ServiceError> {
        let instruction = prompt_instruction(instruction, options, false);
        self.complete(&prompt_messages(&instruction, input), options)
            .await
    }

    // Serialize the borrowed history immediately, before the caller releases
    // its memory lock. Holding this lease is what allows the request to run.
    pub(crate) fn complete<'a>(
        &'a self,
        messages: &[CompletionMessage<'_>],
        options: CompletionOptions,
    ) -> impl Future<Output = Result<String, ServiceError>> + use<'config, 'a> {
        let limit = answer_limit(options.yapping);
        let request = self.completion_request(messages, options, false);
        async move {
            let response: ChatResponse = read_json(request).await?;
            let mut answer = response.answer()?;
            limit_answer(&mut answer, limit);
            Ok(answer)
        }
    }

    fn completion_request(
        &self,
        messages: &[CompletionMessage<'_>],
        options: CompletionOptions,
        stream: bool,
    ) -> RequestBuilder {
        let ai = self.config;
        let tokens = if options.yapping { 2048 } else { 1024 };
        let temperature = (options.high_variance
            && ai.model.rsplit('/').next().is_some_and(|name| {
                name.split('-').any(|part| {
                    part.get(.."gemma".len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("gemma"))
                })
            }))
        .then_some(GEMMA_BANTER_TEMPERATURE);
        let request = self
            .client
            .post(ai.endpoint.clone())
            .header(reqwest::header::AUTHORIZATION, ai.authorization.clone())
            .timeout(AI_TIMEOUT)
            .json(&CompletionRequest {
                model: &ai.model,
                messages,
                max_completion_tokens: ai.openai.then_some(tokens),
                max_tokens: (!ai.openai).then_some(tokens),
                reasoning_effort: ai.reasoning_effort.as_deref(),
                temperature,
                // This is not a general no-retention guarantee. Other
                // providers may reject (or ignore) the OpenAI-specific flag.
                store: ai.openai.then_some(false),
                stream: stream.then_some(true),
            });
        if stream {
            request.header(reqwest::header::ACCEPT, "text/event-stream")
        } else {
            request
        }
    }
}

impl AiConfig {
    fn from_env() -> Result<Option<Self>> {
        let key = optional_env("OPENAI_API_KEY")?;
        let model = optional_env("OPENAI_MODEL")?;
        let base = optional_env("OPENAI_BASE_URL")?;
        let reasoning_effort = optional_env("OPENAI_REASONING_EFFORT")?;
        if key.is_none() && model.is_none() && base.is_none() && reasoning_effort.is_none() {
            return Ok(None);
        }

        let key = token(
            key.ok_or_else(|| anyhow!("OPENAI_API_KEY is required to configure AI"))?,
            "OPENAI_API_KEY",
        )?;
        let model = model.ok_or_else(|| anyhow!("OPENAI_MODEL is required to configure AI"))?;
        let endpoint = completion_endpoint(base.as_deref().unwrap_or(OPENAI_DEFAULT_BASE))?;
        if let Some(effort) = reasoning_effort.as_deref()
            && !matches!(
                effort,
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
            )
        {
            return Err(anyhow!(
                "OPENAI_REASONING_EFFORT must be none, minimal, low, medium, high, or xhigh"
            ));
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| anyhow!("OPENAI_API_KEY is invalid"))?;
        authorization.set_sensitive(true);
        Ok(Some(Self {
            openai: is_openai(&endpoint),
            endpoint,
            authorization,
            model,
            reasoning_effort,
        }))
    }
}

fn is_openai(endpoint: &Url) -> bool {
    endpoint.scheme() == "https"
        && endpoint.host_str() == Some("api.openai.com")
        && endpoint.port_or_known_default() == Some(443)
}

fn optional_env(name: &str) -> Result<Option<String>> {
    match env::var(name) {
        Ok(value)
            if !value.is_empty()
                && value.trim() == value
                && !value.chars().any(char::is_control) =>
        {
            Ok(Some(value))
        }
        Err(env::VarError::NotPresent) => Ok(None),
        _ => Err(anyhow!(
            "{name} must be a non-empty UTF-8 value without control characters or surrounding whitespace"
        )),
    }
}

fn token(value: String, name: &str) -> Result<String> {
    if !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(anyhow!("{name} must be an ASCII token without whitespace"));
    }
    Ok(value)
}

fn completion_endpoint(base: &str) -> Result<Url> {
    let mut url = https_url(base)
        .filter(|url| url.query().is_none())
        .ok_or_else(|| {
            anyhow!(
                "OPENAI_BASE_URL must be an HTTPS base URL without credentials, a query, or a fragment"
            )
        })?;
    url.path_segments_mut()
        .expect("an HTTPS URL has path segments")
        .pop_if_empty()
        .extend(["chat", "completions"]);
    Ok(url)
}

fn https_url(value: &str) -> Option<Url> {
    let (scheme, rest) = value.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    url.fragment().is_none().then_some(url)
}

fn media_url(value: &str, allowed_host: impl FnOnce(&str) -> bool) -> Result<Url, ServiceError> {
    https_url(value)
        .filter(|url| url.port().is_none() && url.host_str().is_some_and(allowed_host))
        .ok_or(ServiceError::Unavailable)
}

fn is_giphy_media(host: &str) -> bool {
    host.strip_prefix("media")
        .and_then(|host| host.strip_suffix(".giphy.com"))
        .is_some_and(|number| number.bytes().all(|byte| byte.is_ascii_digit()))
}

async fn read_completion_stream(
    request: RequestBuilder,
    limit: usize,
    drafts: mpsc::Sender<String>,
) -> Result<String, ServiceError> {
    let mut response = send_request(request, JSON_LIMIT).await?;
    let mut stream = EventStream::default();
    let mut remaining = JSON_LIMIT;
    let mut answer = String::new();
    let mut visible_end = 0;
    let mut visible_units = 0;
    let mut next_draft = Instant::now();
    let finish_reason = 'stream: loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|_| ServiceError::Unavailable)?
            .ok_or(ServiceError::Unavailable)?;
        if chunk.len() > remaining {
            return Err(ServiceError::Unavailable);
        }
        remaining -= chunk.len();
        let mut bytes = chunk.as_ref();
        while let Some(event) = stream.next_event(&mut bytes) {
            if event == b"[DONE]" {
                break 'stream None;
            }
            if event.is_empty() {
                stream.data.clear();
                continue;
            }
            let completion: ChatChunk =
                serde_json::from_slice(event).map_err(|_| ServiceError::Unavailable)?;
            stream.data.clear();
            let Some(choice) = completion
                .choices
                .into_iter()
                .find(|choice| choice.index == 0)
            else {
                continue;
            };
            if let Some(text) = choice.delta.and_then(|delta| delta.content) {
                let text = if answer.is_empty() {
                    text.trim_start()
                } else {
                    &text
                };
                let new_visible = text.trim_end().len();
                let end = answer.len() + new_visible;
                answer.push_str(text);
                if new_visible != 0 {
                    visible_units += answer[visible_end..end].encode_utf16().count();
                    visible_end = end;
                    if visible_units > limit {
                        break 'stream None;
                    }
                    let now = Instant::now();
                    if now >= next_draft
                        && let Ok(draft) = drafts.try_reserve()
                    {
                        draft.send(answer[..visible_end].to_owned());
                        next_draft = now + DRAFT_INTERVAL;
                    }
                }
            }
            if let Some(reason) = choice.finish_reason {
                break 'stream Some(reason);
            }
        }
    };
    if visible_end == 0 {
        return Err(no_answer(finish_reason));
    }
    answer.truncate(visible_end);
    if visible_units > limit {
        limit_answer(&mut answer, limit);
    }
    Ok(answer)
}

async fn send_drafts<Fut>(mut pending: mpsc::Receiver<String>, mut draft: impl FnMut(&str) -> Fut)
where
    Fut: Future<Output = ()>,
{
    while let Some(text) = pending.recv().await {
        let _ = timeout(DRAFT_TIMEOUT, draft(&text)).await;
    }
}

// Frame SSE as bytes: a transport chunk can end mid-line or mid-character.
#[derive(Default)]
struct EventStream {
    line: Vec<u8>,
    data: Vec<u8>,
    skip_lf: bool,
    seen_line: bool,
}

impl EventStream {
    fn next_event(&mut self, bytes: &mut &[u8]) -> Option<&[u8]> {
        while !bytes.is_empty() {
            if std::mem::take(&mut self.skip_lf) && bytes[0] == b'\n' {
                *bytes = &bytes[1..];
                continue;
            }
            let Some(end) = bytes.iter().position(|byte| matches!(byte, b'\r' | b'\n')) else {
                self.line.extend_from_slice(bytes);
                *bytes = &[];
                break;
            };
            let (start, rest) = bytes.split_at(end);
            self.skip_lf = rest[0] == b'\r';
            *bytes = &rest[1..];
            let line = if self.line.is_empty() {
                start
            } else {
                self.line.extend_from_slice(start);
                &self.line
            };
            let line = if std::mem::replace(&mut self.seen_line, true) {
                line
            } else {
                line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line)
            };
            if line.is_empty() && !self.data.is_empty() {
                self.line.clear();
                return Some(&self.data[..self.data.len() - 1]);
            }
            let (field, value) =
                line.iter()
                    .position(|&byte| byte == b':')
                    .map_or((line, &[][..]), |colon| {
                        let value = &line[colon + 1..];
                        (&line[..colon], value.strip_prefix(b" ").unwrap_or(value))
                    });
            if field == b"data" {
                self.data.extend_from_slice(value);
                self.data.push(b'\n');
            }
            self.line.clear();
        }
        None
    }
}

async fn send_request(request: RequestBuilder, limit: usize) -> Result<Response, ServiceError> {
    // Do not preserve reqwest errors: they can contain full URLs, including API keys.
    let response = request
        .send()
        .await
        .map_err(|_| ServiceError::Unavailable)?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|length| length > limit as u64)
    {
        return Err(ServiceError::Unavailable);
    }
    Ok(response)
}

async fn read_body(request: RequestBuilder, limit: usize) -> Result<Vec<u8>, ServiceError> {
    let mut response = send_request(request, limit).await?;
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| ServiceError::Unavailable)?
    {
        if chunk.len() > limit - body.len() {
            return Err(ServiceError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn read_json<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, ServiceError> {
    serde_json::from_slice(&read_body(request, JSON_LIMIT).await?)
        .map_err(|_| ServiceError::Unavailable)
}

async fn read_text(request: RequestBuilder) -> Result<String, ServiceError> {
    let text = String::from_utf8(read_body(request, TEXT_LIMIT).await?)
        .map_err(|_| ServiceError::Unavailable)?;
    nonempty_text(text)
}

fn nonempty_text(mut text: String) -> Result<String, ServiceError> {
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    if start >= end {
        return Err(ServiceError::NoResults);
    }
    text.truncate(end);
    text.replace_range(..start, "");
    Ok(text)
}

pub(crate) fn byte_prefix(text: &str, max_bytes: usize) -> &str {
    &text[..text.floor_char_boundary(max_bytes)]
}

fn prompt_instruction(instruction: &str, options: CompletionOptions, chat_reply: bool) -> String {
    let length = if options.yapping {
        "Be detailed only where useful."
    } else {
        "Keep the answer brief."
    };
    let (reply_format, wording) = if chat_reply {
        (formatting::PROMPT, REPLY_WORDING)
    } else {
        ("Use plain text.", "")
    };
    let mood = (chat_reply && options.high_variance).then_some(Mood::Unhinged);
    let improv = Improv::pick(mood, None);
    let task_prefix = if mood.is_some() {
        "\n\nThe following task takes priority over the style above:\n"
    } else {
        ""
    };
    format!(
        "{improv}{task_prefix}{}\n\n{length} {reply_format} {wording}",
        byte_prefix(instruction, AI_INSTRUCTION_LIMIT)
    )
}

fn prompt_messages<'a>(instruction: &'a str, input: &'a str) -> [CompletionMessage<'a>; 2] {
    [
        CompletionMessage::system(instruction),
        CompletionMessage::user(byte_prefix(input, AI_INPUT_LIMIT)),
    ]
}

fn answer_limit(yapping: bool) -> usize {
    if yapping { 3500 } else { 350 }
}

fn limit_answer(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    // Count UTF-16 units conservatively for the Telegram boundary. Leave
    // space for an ellipsis only if the answer actually needs shortening.
    let mut units = 0;
    let mut ellipsis_at = 0;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units < limit {
            ellipsis_at = index + ch.len_utf8();
        } else if units > limit {
            text.truncate(text[..ellipsis_at].trim_end().len());
            text.push('…');
            return;
        }
    }
}

#[derive(Serialize)]
struct CompletionRequest<'a> {
    model: &'a str,
    messages: &'a [CompletionMessage<'a>],
    #[serde(skip_serializing_if = "Option::is_none")]
    max_completion_tokens: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

#[derive(Serialize)]
pub(crate) struct CompletionMessage<'a> {
    role: &'static str,
    content: &'a str,
}

impl<'a> CompletionMessage<'a> {
    pub(crate) fn system(content: &'a str) -> Self {
        Self {
            role: "system",
            content,
        }
    }

    pub(crate) fn user(content: &'a str) -> Self {
        Self {
            role: "user",
            content,
        }
    }

    pub(crate) fn assistant(content: &'a str) -> Self {
        Self {
            role: "assistant",
            content,
        }
    }
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

impl ChatResponse {
    fn answer(self) -> Result<String, ServiceError> {
        let choice = self
            .choices
            .into_iter()
            .next()
            .ok_or(ServiceError::NoResults)?;
        choice
            .message
            .content
            .ok_or(ServiceError::NoResults)
            .and_then(nonempty_text)
            .map_err(|_| no_answer(choice.finish_reason))
    }
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    finish_reason: Option<FinishReason>,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

#[derive(Deserialize)]
struct ChatChunk {
    choices: Vec<ChatDelta>,
}

#[derive(Deserialize)]
struct ChatDelta {
    #[serde(default)]
    index: usize,
    delta: Option<ChatMessage>,
    finish_reason: Option<FinishReason>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum FinishReason {
    Length,
    #[serde(other)]
    Other,
}

fn no_answer(reason: Option<FinishReason>) -> ServiceError {
    if matches!(reason, Some(FinishReason::Length)) {
        tracing::warn!(
            "AI provider used its completion token budget without producing answer text"
        );
    }
    ServiceError::NoResults
}

#[derive(Deserialize)]
struct GiphyResponse {
    data: Vec<GiphyResult>,
}

impl GiphyResponse {
    fn first_video(self) -> Result<Url, ServiceError> {
        let candidates = self
            .data
            .into_iter()
            .filter_map(|result| result.images?.original?.mp4);
        let mut error = ServiceError::NoResults;
        for candidate in candidates.filter(|candidate| !candidate.is_empty()) {
            match media_url(&candidate, is_giphy_media) {
                Ok(url) => return Ok(url),
                Err(invalid) => error = invalid,
            }
        }
        Err(error)
    }
}

#[derive(Deserialize)]
struct GiphyResult {
    images: Option<GiphyImages>,
}

#[derive(Deserialize)]
struct GiphyImages {
    original: Option<GiphyOriginal>,
}

#[derive(Deserialize)]
struct GiphyOriginal {
    mp4: Option<String>,
}

#[derive(Deserialize)]
struct Decision {
    answer: String,
    image: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openai_base_keeps_provider_path_prefix() {
        for base in [
            "https://gateway.example/openai/v1",
            "https://gateway.example/openai/v1/",
        ] {
            assert_eq!(
                completion_endpoint(base).unwrap().as_str(),
                "https://gateway.example/openai/v1/chat/completions"
            );
        }
    }

    #[test]
    fn openai_base_errors_do_not_echo_credentials() {
        let error =
            completion_endpoint("https://user:example-secret@gateway.example/v1").unwrap_err();
        assert!(!format!("{error:?}").contains("example-secret"));
        assert!(completion_endpoint("http://gateway.example/v1").is_err());
        assert!(completion_endpoint("https://gateway.example/v1?key=example-secret").is_err());
    }

    #[test]
    fn giphy_search_skips_missing_or_untrusted_videos() {
        let response: GiphyResponse = serde_json::from_str(
            r#"{"data":[
                {"images":{"original":{"url":"https://media.giphy.com/a.gif"}}},
                {"images":{"original":{"mp4":"https://media.giphy.com.example.net/b.mp4"}}},
                {"images":{"original":{"mp4":"https://media2.giphy.com/c.mp4"}}}
            ]}"#,
        )
        .unwrap();
        assert_eq!(
            response.first_video().unwrap().as_str(),
            "https://media2.giphy.com/c.mp4"
        );
    }

    #[test]
    fn giphy_distinguishes_empty_results_from_invalid_media() {
        let empty: GiphyResponse = serde_json::from_str(r#"{"data":[]}"#).unwrap();
        let invalid: GiphyResponse = serde_json::from_str(
            r#"{"data":[{"images":{"original":{"mp4":"http://media.giphy.com/a.mp4"}}}]}"#,
        )
        .unwrap();
        assert_eq!(empty.first_video(), Err(ServiceError::NoResults));
        assert_eq!(invalid.first_video(), Err(ServiceError::Unavailable));
    }

    #[test]
    fn media_urls_require_the_expected_https_origin() {
        for url in [
            "https://yesno.wtf:8443/assets/no.gif",
            "https://yesno.wtf@other.invalid/assets/no.gif",
            "https://sub.yesno.wtf/assets/no.gif",
            "https://yesno.wtf/assets/no.gif#fragment",
        ] {
            assert_eq!(
                media_url(url, |host| host == "yesno.wtf"),
                Err(ServiceError::Unavailable)
            );
        }
    }

    #[test]
    fn chat_completion_with_only_a_tool_call_has_no_text_answer() {
        let response: ChatResponse = serde_json::from_str(
            r#"{"choices":[{"message":{"content":null,"tool_calls":[{"id":"call_1"}]}}]}"#,
        )
        .unwrap();
        assert_eq!(response.answer(), Err(ServiceError::NoResults));
    }

    #[tokio::test]
    async fn disabling_reasoning_returns_an_answer_instead_of_only_thoughts() {
        use axum::{Json, Router, http::header, response::IntoResponse, routing::post};
        use serde_json::{Value, json};
        use tokio::net::TcpListener;

        const REPLY: &str = "Some sharks swim to keep water moving over their gills.";
        let app = Router::new().route(
            "/chat/completions",
            post(|Json(request): Json<Value>| async move {
                let (message, reason) = if request["reasoning_effort"] == "none" {
                    (json!({"content": REPLY}), "stop")
                } else {
                    (
                        json!({"content": null, "reasoning_content": "Internal thoughts."}),
                        "length",
                    )
                };
                if request["stream"] == true {
                    let event = json!({"choices": [{"delta": message, "finish_reason": reason}]});
                    return (
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {event}\n\n"),
                    )
                        .into_response();
                }
                Json(json!({"choices": [{"message": message, "finish_reason": reason}]}))
                    .into_response()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/chat/completions", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = Client::builder().no_proxy().build().unwrap();
        let mut services = Services::test_ai(client, endpoint.parse().unwrap(), "mock-model");
        for effort in [None, Some("none")] {
            services.ai.as_mut().unwrap().reasoning_effort = effort.map(str::to_owned);
            let expected = if effort.is_some() {
                Ok(REPLY.to_owned())
            } else {
                Err(ServiceError::NoResults)
            };
            assert_eq!(
                services
                    .prompt(
                        "Answer briefly.",
                        "Why do sharks swim?",
                        CompletionOptions::standard(false)
                    )
                    .await,
                expected
            );
            assert_eq!(
                services
                    .prompt_with_drafts(
                        "Answer briefly.",
                        "Why do sharks swim?",
                        CompletionOptions::standard(false),
                        |_| async {}
                    )
                    .await,
                expected
            );
        }
        server.abort();
    }

    #[test]
    fn sse_recovers_text_split_inside_a_utf8_character() {
        let mut stream = EventStream::default();
        let mut first: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"ol\xc3";
        assert!(stream.next_event(&mut first).is_none());
        let mut second: &[u8] = b"\xa1\"}}]}\r";
        assert!(stream.next_event(&mut second).is_none());
        let mut third: &[u8] = b"\n\r\n";
        let event: ChatChunk =
            serde_json::from_slice(stream.next_event(&mut third).unwrap()).unwrap();
        assert_eq!(
            event
                .choices
                .into_iter()
                .next()
                .unwrap()
                .delta
                .unwrap()
                .content
                .as_deref(),
            Some("olá")
        );
    }
}
