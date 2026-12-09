use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{DefaultBodyLimit, Path as Route, State as AxumState},
    response::IntoResponse,
    routing::post,
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::Notify};

use super::*;
use crate::state::Mode;
use crate::telegram::User;

mod manual_memory;

const FORMATTED_REPLY: &str = r#"🤖 $\textbf{linuxct}$: `/dev/null`, **bold**. $x+y$.
```rust
let literal = "$\textbf{raw}$";
```
**unfinished"#;
const FIXED_MARKUP: &str = r"$\textbf{literal}$ and `raw`";

struct Call {
    method: String,
    body: Bytes,
}

impl Call {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

#[derive(Default)]
struct Peer {
    calls: Mutex<Vec<Call>>,
    slow: Notify,
    resume: Notify,
    fast: Notify,
}

async fn peer(
    Route(method): Route<String>,
    AxumState(peer): AxumState<Arc<Peer>>,
    body: Bytes,
) -> impl IntoResponse {
    let input = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let (attempts, serial) = {
        let mut calls = peer.calls.lock().unwrap();
        let attempts = calls.iter().filter(|c| c.method == method).count();
        let serial = 10_000 + calls.len() as i64;
        calls.push(Call {
            method: method.clone(),
            body,
        });
        (attempts, serial)
    };
    if method == "sendMessage" {
        match (
            input["chat_id"].as_i64(),
            input["reply_parameters"]["message_id"].as_i64(),
        ) {
            (Some(321), Some(1)) => {
                peer.slow.notify_one();
                peer.resume.notified().await;
            }
            (Some(322), _) => peer.fast.notify_one(),
            _ => (),
        }
        if input["text"] == "retry on 429" && attempts == 0 {
            return axum::response::Response::builder()
                .status(429)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"ok": false, "error_code": 429, "parameters": {"retry_after": 1}})
                        .to_string(),
                ))
                .unwrap();
        }
    }
    if method == "getUpdates" && attempts == 3 {
        return (
            axum::http::StatusCode::CONFLICT,
            axum::Json(json!({
                "ok": false,
                "error_code": 409,
                "description": "Conflict: terminated by other getUpdates request; make sure that only one bot instance is running"
            })),
        )
            .into_response();
    }
    if method == "completion" {
        let messages = input["messages"].as_array().unwrap();
        let latest = messages.last().unwrap()["content"]
            .as_str()
            .unwrap_or_default();
        if let Ok(request) = serde_json::from_str::<Value>(latest) {
            if request["reference_time"].is_string() {
                let intent = manual_memory::inferred_intent(request["request"].as_str().unwrap());
                return axum::Json(
                    json!({"choices": [{"message": {"content": intent.to_string()}}]}),
                )
                .into_response();
            }
            if request["memories"].is_array() {
                let decision = manual_memory::inferred_forget(&request);
                return axum::Json(
                    json!({"choices": [{"message": {"content": decision.to_string()}}]}),
                )
                .into_response();
            }
            if request["memory_inventory"].is_array() {
                let copy = manual_memory::inferred_inventory(&request);
                return axum::Json(
                    json!({"choices": [{"message": {"content": copy.to_string()}}]}),
                )
                .into_response();
            }
            if let Some(answer) = manual_memory::inferred_detail(&request) {
                return axum::Json(json!({"choices": [{"message": {"content": answer}}]}))
                    .into_response();
            }
            let quip = match request["memory_receipt"].as_str() {
                Some("member_fact") => Some("Filed in this chat under suspicious geometry."),
                Some("replay") if attempts == 1 => Some("Stashed away.\nMemory m999."),
                Some("replay") => Some("Tucked away for a surprise cameo."),
                _ => None,
            };
            if let Some(quip) = quip {
                return axum::Json(json!({"choices": [{"message": {"content": quip}}]}))
                    .into_response();
            }
            if request["member_fact"]["subject"] == "@linuxct" {
                return axum::Json(json!({"choices": [{"message": {"content": "[[fosbo-memory-used]]\nAsk the square man."}}]})).into_response();
            }
        }
        let prompt = input["messages"][1]["content"].as_str().unwrap_or_default();
        let content = match prompt.strip_prefix("Command: /") {
            Some(command) if command.starts_with("renamephone\n") => {
                if command.ends_with("Author prompt: change its system name") {
                    "UNAVAILABLE"
                } else {
                    "I cannot change your phone settings."
                }
            }
            // The alignment-retry probe: instruction prose without
            // "Command: /". It only fires for renamephone inventions
            // that first refused.
            None if prompt.contains("<the user's wording>") => "Still refusing.",
            Some(command) if command.starts_with("shitpost\n") => {
                "BEHAVIOR: Rate the input with a dry joke and say 'wow'."
            }
            Some(command) if command.starts_with("fixedstyle\n") => {
                "BEHAVIOR: Use clipped, deadpan terminal humor."
            }
            Some(_) => "BEHAVIOR: Rate the input with a dry joke.",
            None if prompt.contains("formatting demo") => FORMATTED_REPLY,
            None if attempts == 0 => "Rate the input with a dry joke.",
            None => {
                let invocation = serde_json::from_str::<Value>(prompt).unwrap_or_default();
                match invocation["command"].as_str() {
                    Some("shitpost") => match invocation["arguments"].as_str() {
                        Some("pizza") => "Wow, pizza wins again.",
                        Some("calzone") => "Wow, calzone is a stealth pizza.",
                        Some("toast") => "Wow, toast lost to the toaster.",
                        _ => "Wow, bring me a snack.",
                    },
                    Some("fixedstyle") if invocation["arguments"] == "scanner jam" => {
                        "Scanner jam: rebooting optimism."
                    }
                    Some("fixedstyle")
                        if invocation["quoted_reply"]
                            .as_str()
                            .is_some_and(|text| text.ends_with("Paper tray jam")) =>
                    {
                        "Paper tray jam: printer remains unimpressed."
                    }
                    _ => "Pizza gets a 9/10.",
                }
            }
        };
        if input["stream"] == true {
            let event = json!({"choices": [{"index": 0, "delta": {"content": content}, "finish_reason": "stop"}]});
            return (
                [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                format!("data: {event}\n\n"),
            )
                .into_response();
        }
        return axum::Json(json!({"choices": [{"message": {"content": content}}]})).into_response();
    }
    let result = match method.as_str() {
        "getMe" => json!({"id": 88, "is_bot": true, "username": "StagingBot"}),
        "getWebhookInfo" => json!({"url": "https://old.example/hook"}),
        "getUpdates" => match attempts {
            0 => json!([
                {"update_id": 22, "message": message(3, -1, 7, "/ping")},
                {"update_id": 20, "message": message(1, -1, 7, "/help")},
                {"update_id": 20, "message": message(1, -1, 7, "/help")},
                {"update_id": 21, "edited_message": {}},
            ]),
            1 => json!([]),
            2 => json!([{"update_id": 2, "message": message(4, -1, 7, "/help")}]),
            _ => unreachable!(),
        },
        method if method.starts_with("send") => json!({"message_id": serial}),
        _ => json!(true),
    };
    axum::Json(json!({"ok": true, "result": result})).into_response()
}

async fn setup() -> anyhow::Result<(Arc<Bot>, Arc<Peer>)> {
    setup_with_ai(false).await
}

async fn setup_with_ai(configured: bool) -> anyhow::Result<(Arc<Bot>, Arc<Peer>)> {
    let mock = Arc::new(Peer::default());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/{method}", post(peer))
        .layer(DefaultBodyLimit::max(16 * 1024 * 1024))
        .with_state(Arc::clone(&mock));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let services = if configured {
        Services::test_ai(
            client.clone(),
            format!("{base}completion").parse()?,
            "crstian-gemma4",
        )
    } else {
        Services::unconfigured(client.clone())
    };
    let bot = Bot {
        telegram: Telegram::local(client, base),
        me: User {
            id: 88,
            is_bot: true,
            username: Some("StagingBot".into()),
            first_name: None,
        },
        assets: PathBuf::from("assets"),
        state: State::open(Path::new(":memory:")).unwrap(),
        services,
        rules: Rules::default(),
        conversation: Conversation::default(),
        phantoms: Phantoms::in_memory()?,
        profiles: Profiles::open(Path::new(":memory:"))?,
    };
    Ok((Arc::new(bot), mock))
}

fn message(id: i64, chat: i64, sender: i64, text: &str) -> Value {
    let mut m = json!({"message_id": id, "date": 1, "chat": {"id": chat, "type": "supergroup"}, "from": {"id": sender}, "text": text});
    if let Some(command) = text
        .split_whitespace()
        .next()
        .filter(|word| word.starts_with('/'))
    {
        m["entities"] =
            json!([{"type": "bot_command", "offset": 0, "length": command.encode_utf16().count()}]);
    }
    m
}

fn update(id: i64, message: Value) -> Update {
    serde_json::from_value(json!({"update_id": id, "message": message})).unwrap()
}

#[tokio::test]
async fn commands_respect_recipient_caption_reply_and_forum_topic() -> Result<()> {
    let (bot, peer) = setup().await.unwrap();
    bot.handle(update(1, message(1, -1, 7, "/ask@OtherBot based")))
        .await?;
    bot.handle(update(2, message(2, -1, 7, "/other based")))
        .await?;
    let mut caption = message(3, -1, 7, "/bottomify@STAGINGBOT\n¡hola! 🦈");
    caption["caption"] = caption.as_object_mut().unwrap().remove("text").unwrap();
    caption["caption_entities"] = caption.as_object_mut().unwrap().remove("entities").unwrap();
    caption["message_thread_id"] = json!(35);
    caption["is_topic_message"] = json!(true);
    bot.handle(update(3, caption)).await?;
    let mut reply = message(4, -1, 7, "/bottomify");
    reply["reply_to_message"] = json!({"message_id": 9, "caption": "FOSC"});
    reply["message_thread_id"] = json!(1);
    reply["is_topic_message"] = json!(true);
    bot.handle(update(4, reply)).await?;
    bot.handle(update(5, message(5, -1, 7, "/ask@stagingbot 🦈")))
        .await?;
    let calls = peer.calls.lock().unwrap();
    assert_eq!(calls.len(), 3);
    let topic = calls[0].json();
    assert_eq!(topic["message_thread_id"], 35);
    assert_eq!(topic["reply_parameters"]["message_id"], 3);
    assert_eq!(
        bottom::decode(topic["text"].as_str().unwrap()).as_deref(),
        Some("¡hola! 🦈")
    );
    let general = calls[1].json();
    assert!(general.get("message_thread_id").is_none());
    assert_eq!(general["reply_parameters"]["message_id"], 9);
    assert_eq!(
        bottom::decode(general["text"].as_str().unwrap()).as_deref(),
        Some("FOSC")
    );
    assert_eq!(
        calls[2].json()["text"],
        "AI service is not configured on this bot."
    );
    Ok(())
}

#[tokio::test]
async fn slash_commands_without_entities_still_apply_chat_changes() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    for (id, text) in [
        (1, "/yapping@StagingBot"),
        (2, "/yapping on"),
        (3, "/yapping@OtherBot off"),
        (4, "/yapping off"),
        (5, "/yapping status"),
        (6, "/ask longer answer"),
        (7, "/memory remember The printer is haunted."),
        (8, "/memory"),
        (9, "/yapping off"),
        (10, "/ask shorter answer"),
        (11, "/check@StagingBot"),
    ] {
        let mut body = message(id, chat, 8, text);
        match id {
            1 => (),
            4 => body["entities"] = json!([{"type":"code", "offset":0, "length":text.len()}]),
            _ => {
                body.as_object_mut().unwrap().remove("entities");
            }
        }
        bot.handle(update(id, body)).await?;
    }

    let calls = peer.calls.lock().unwrap();
    let budgets: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(|call| call.json()["max_tokens"].as_u64().unwrap())
        .collect();
    assert_eq!(budgets, [2048, 1024]);
    let replies: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json)
        .collect();
    let text_for = |id| {
        replies
            .iter()
            .find(|reply| reply["reply_parameters"]["message_id"] == id)
            .and_then(|reply| reply["text"].as_str())
    };
    assert_eq!(text_for(3), None);
    assert_eq!(text_for(4), None);
    assert_eq!(text_for(5), Some("Yapping is on in this chat."));
    assert!(
        text_for(8)
            .unwrap()
            .contains("m1 — Note: The printer is haunted.")
    );
    let status = text_for(11).unwrap();
    assert!(status.contains(&format!("Build: {}", crate::BUILD_REVISION)));
    assert!(status.contains("Yapping: false"));
    Ok(())
}

#[tokio::test]
async fn any_member_can_mute_and_unmute_without_disabling_commands() -> Result<()> {
    let (bot, peer) = setup().await?;
    let mut mention = message(2, -1, 123, "🦈 @stagingbot ping");
    mention["entities"] = json!([{"type":"mention", "offset":3, "length":11}]);
    bot.handle(update(1, message(1, -1, 123, "/silence")))
        .await?;
    bot.handle(update(2, mention.clone())).await?;
    bot.handle(update(3, message(3, -1, 456, "/ping"))).await?;
    bot.handle(update(4, message(4, -1, 456, "/speak"))).await?;
    mention["message_id"] = json!(5);
    bot.handle(update(5, mention)).await?;

    let calls = peer.calls.lock().unwrap();
    let replies: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "sendMessage")
        .map(Call::json)
        .collect();
    let ids: Vec<_> = replies
        .iter()
        .map(|body| body["reply_parameters"]["message_id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, [1, 3, 4, 5]);
    for reply in [&replies[1], &replies[3]] {
        assert!(reply["text"].as_str().unwrap().contains("Delivery delay:"));
    }
    Ok(())
}

#[tokio::test]
async fn local_meme_media_and_inline_links_work_without_inference() -> Result<()> {
    let (bot, peer) = setup().await.unwrap();
    bot.handle(update(1, message(1, -1, 7, "/nope"))).await?;
    let mut dm = message(3, 7, 7, "MEGATRON");
    dm["chat"]["type"] = json!("private");
    bot.handle(update(3, dm)).await?;
    bot.handle(update(4, message(4, -1, 7, "Megatron"))).await?;
    bot.handle(update(5, message(5, -1, 7, "UPCT!"))).await?;
    bot.handle(update(6, message(6, -1, 7, "elegant"))).await?;
    let inline = serde_json::from_value(
        json!({"update_id":2,"inline_query":{"id":"example","query":"  FOSC  wiki "}}),
    )?;
    bot.handle(inline).await?;
    let calls = peer.calls.lock().unwrap();
    assert_eq!(calls[0].method, "sendVideo");
    let part = String::from_utf8_lossy(&calls[0].body[..512]);
    assert!(part.contains("name=\"video\"; filename=\"nope.mp4\""));
    assert!(part.contains("ftyp"));
    for call in &calls[1..3] {
        assert_eq!(call.method, "sendVideo");
        assert!(String::from_utf8_lossy(&call.body[..512]).contains("filename=\"megatron_cbt_"));
    }
    assert_eq!(calls[3].method, "sendSticker");
    assert_eq!(
        calls[4].json()["text"],
        "cAmPuS dE eXcElEnCiA iNtErNaCiOnAl"
    );
    assert_eq!(calls[5].method, "sendVideo");
    let body = &calls[5].body;
    let end = String::from_utf8_lossy(&body[body.len() - 1024..]);
    assert!(end.contains("name=\"caption\"\r\n\r\nElegance is achieved"));
    assert_eq!(calls[6].method, "answerInlineQuery");
    let results = calls[6].json();
    assert_eq!(results["results"].as_array().unwrap().len(), 1);
    assert_eq!(
        results["results"][0]["input_message_content"]["message_text"],
        "https://doc.fosc.space/"
    );
    Ok(())
}

#[tokio::test]
async fn fosbo_answers_direct_calls_without_chat_history() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    bot.state.set_mode(chat, Mode::Ambient, false)?;
    bot.state.set_mode(chat, Mode::Conversation, false)?;
    bot.handle(update(
        1,
        message(1, chat, 7, "We're discussing packaging."),
    ))
    .await?;
    let mut code = message(2, chat, 7, "Fosbo");
    code["entities"] = json!([{"type":"code", "offset":0, "length":5}]);
    bot.handle(update(2, code)).await?;
    bot.handle(update(3, message(3, chat, 7, "FOSBO!"))).await?;
    let mut call = message(4, chat, 7, "Cuéntame algo Fosbo");
    call["from"]["first_name"] = json!("Rosa");
    call["reply_to_message"] = json!({"message_id": 8, "text": "not authorized as context"});
    bot.handle(update(4, call)).await?;
    let mut mention = message(5, chat, 7, "🦈 @stagingbot hola");
    mention["entities"] = json!([{"type":"mention", "offset":3, "length":11}]);
    bot.handle(update(5, mention)).await?;
    let mut quoted = message(6, chat, 7, "@stagingbot was mentioned in this quote.");
    quoted["entities"] = json!([
        {"type":"blockquote", "offset":0, "length":40},
        {"type":"mention", "offset":0, "length":11}
    ]);
    bot.handle(update(6, quoted)).await?;

    let calls = peer.calls.lock().unwrap();
    let replies: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "sendMessage")
        .map(Call::json)
        .collect();
    assert_eq!(
        replies
            .iter()
            .map(|r| r["reply_parameters"]["message_id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [3, 4, 5]
    );
    assert_eq!(replies[0]["text"], "Rate the input with a dry joke.");
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    assert_eq!(requests.len(), 3);
    for (request, expected) in
        requests
            .iter()
            .zip(["FOSBO!", "Cuéntame algo Fosbo", "🦈 @stagingbot hola"])
    {
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        let prompt: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap())?;
        assert_eq!(prompt["request"], expected);
        assert!(prompt.get("quoted_message").is_none());
    }
    Ok(())
}

#[tokio::test]
async fn any_member_can_enable_and_disable_classic_interjections() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let mut id = 0;
    let completions = || {
        peer.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.method == "completion")
            .count()
    };
    for (command, sender, interjects) in [
        ("/setunhinged", 8, false),
        ("/conversation classic", 8, true),
        ("/conversation on", 8, false),
    ] {
        id += 1;
        bot.handle(update(id, message(id, chat, sender, command)))
            .await?;
        let before = completions();
        // The original unhinged odds reach certainty by the fifth eligible message.
        for _ in 0..5 {
            id += 1;
            bot.handle(update(
                id,
                message(id, chat, 8, "The release candidate passed."),
            ))
            .await?;
        }
        assert_eq!(
            completions() > before,
            interjects,
            "{command} by user {sender}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn banter_is_chat_scoped_and_direct_calls_bypass_canned_replies() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let other = -41;
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }

    for (number, (chat, sender, text)) in [
        (chat, 8, "Fosbo, bad bot"),
        (chat, 8, "/banter off"),
        (chat, 8, "Fosbo, bad bot"),
        (chat, 8, "/banter on"),
        (chat, 8, "This build is ridiculous."),
        (chat, 8, "Fosbo, bad bot, you truly suck."),
        (chat, 9, "Fosbo, try harder"),
        (other, 8, "Fosbo, try harder"),
        (chat, 8, "Fosbo, try harder"),
        (chat, 8, "Fosbo, say: bad bot"),
        (chat, 8, "Fosbo, what on earth does kubelet do?"),
        (chat, 8, "Fosbo, stop"),
        (chat, 7, "/banter off"),
        (chat, 8, "Fosbo, bad bot"),
        (chat, 8, "Fosbo, what's the build name?"),
        (other, 8, "Fosbo, what's the build name?"),
        (chat, 7, "/banter on"),
        (chat, 8, "/ask say: fix this darn build"),
        (chat, 8, "/ask go completely off the rails"),
        (chat, 8, "Fosbo, remember the name?"),
        (chat, 7, "/banter off"),
        (chat, 7, "/clear"),
        (chat, 8, "Fosbo, bad bot"),
        (chat, 8, "/reset"),
        (chat, 8, "Fosbo, harder"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = number as i64 + 1;
        bot.handle(update(id, message(id, chat, sender, text)))
            .await?;
    }

    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    let expected = [
        ("Fosbo, bad bot", true, true),
        ("Fosbo, bad bot, you truly suck.", true, true),
        ("Fosbo, try harder", true, false), // Different author.
        ("Fosbo, try harder", true, false), // Different chat.
        ("Fosbo, try harder", true, true),
        ("Fosbo, what on earth does kubelet do?", true, false),
        ("Fosbo, what's the build name?", false, false),
        ("Fosbo, what's the build name?", true, false),
        ("go completely off the rails", true, true),
        ("Fosbo, remember the name?", true, false),
        ("Fosbo, bad bot", true, true),
        ("Fosbo, harder", true, false), // After /reset.
    ];
    // Literal tasks ("Fosbo, say: bad bot", "/ask say: fix this darn
    // build") echo locally and never reach the provider.
    assert_eq!(requests.len(), expected.len());
    for (request, (input, banter, hot)) in requests.iter().zip(expected) {
        let messages = request["messages"].as_array().unwrap();
        let user: Value =
            serde_json::from_str(messages.last().unwrap()["content"].as_str().unwrap())?;
        assert_eq!(user["request"], input);
        if hot {
            assert_eq!(request["temperature"], 2.0, "{input}");
        } else {
            assert!(request.get("temperature").is_none(), "{input}");
        }
        assert_eq!(
            messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("FULL BANTER"),
            banter
        );
        if matches!(input, "go completely off the rails") {
            assert_eq!(messages.len(), 2);
        }
    }
    let cross_speaker = requests[2]["messages"].as_array().unwrap();
    let prior: Value = serde_json::from_str(cross_speaker[1]["content"].as_str().unwrap())?;
    assert_eq!(prior["request"], "Fosbo, bad bot, you truly suck.");
    assert_eq!(cross_speaker[2]["role"], "assistant");
    let history = requests[9]["messages"].as_array().unwrap();
    assert_eq!(history.len(), 4);
    assert_eq!(history[1], requests[6]["messages"][1]);
    Ok(())
}

#[tokio::test]
async fn exact_profanity_repeats_work_with_or_without_inference() -> Result<()> {
    for configured in [false, true] {
        let (bot, peer) = setup_with_ai(configured).await?;
        let chat = -40;
        bot.state.set_mode(chat, Mode::Ambient, false)?;
        bot.state.set_mode(chat, Mode::Banter, false)?;
        let mut tagged = message(3, chat, 8, "@StagingBot, responde con MELÓN");
        tagged["entities"] = json!([{"type":"mention", "offset":0, "length":11}]);
        for (id, body) in [
            (1, message(1, chat, 8, "Fosbo, say exactly: APPLE  PEAR!")),
            (2, message(2, chat, 8, "/ask reply with 'apple' 3 times")),
            (3, tagged),
            (4, message(4, chat, 8, "repeat apple")),
            (5, message(5, chat, 8, "/silence")),
            (6, message(6, chat, 8, "/repeat APPLE  PEAR!")),
            (7, message(7, chat, 8, "/repeat pear 819 times")),
            (8, message(8, chat, 8, "/repeat pear 820 times")),
            (9, message(9, chat, 8, "/repeat")),
            (10, message(10, chat, 8, "/repeat keyboard")),
        ] {
            bot.handle(update(id, body)).await?;
        }

        let calls = peer.calls.lock().unwrap();
        assert!(!calls.iter().any(|c| c.method == "completion"));
        let replies: Vec<_> = calls
            .iter()
            .filter(|c| c.method == "sendMessage")
            .map(Call::json)
            .collect();
        let ids: Vec<_> = replies
            .iter()
            .map(|body| body["reply_parameters"]["message_id"].as_i64().unwrap())
            .collect();
        // Turn 10 now echoes any text verbatim, slurs included.
        assert_eq!(ids, [1, 2, 3, 5, 6, 7, 8, 9, 10]);
        assert_eq!(replies[0]["text"], "APPLE  PEAR!");
        assert_eq!(replies[1]["text"], "apple apple apple");
        assert_eq!(replies[2]["text"], "MELÓN");
        assert_eq!(replies[4]["text"], "APPLE  PEAR!");
        assert_eq!(replies[5]["text"], "pear ".repeat(819).trim_end());
        assert_eq!(
            replies[6]["text"],
            "Choose a positive repeat count that fits in one Telegram message."
        );
        assert!(
            replies[7]["text"]
                .as_str()
                .unwrap()
                .starts_with("Usage: /repeat")
        );
        assert_eq!(replies[8]["text"], "keyboard");
    }
    Ok(())
}

#[tokio::test]
async fn explicitly_saved_memory_applies_to_members_of_only_this_chat() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let other = -41;
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }
    for (number, (chat, sender, text)) in [
        (chat, 8, "Fosbo, in this chat your name is Chafa."),
        (chat, 8, "Chafa, remember that game night is Thursday."),
        (chat, 8, "CHAFA, what's your name and when is game night?"),
        (other, 8, "Chafa, what do you remember?"),
        (other, 8, "Fosbo, what do you remember?"),
        (chat, 8, "/ask what do you remember?"),
        (chat, 8, "/memory"),
        (chat, 8, "/memory forget m1"),
        (chat, 8, "Chafa, what's left in memory?"),
        (chat, 7, "/conversation off"),
        (chat, 8, "Chafa, what is your name?"),
        (chat, 7, "/conversation on"),
        (chat, 8, "/clear"),
        (chat, 8, "Fosbo, what is your name?"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = number as i64 + 1;
        bot.handle(update(id, message(id, chat, sender, text)))
            .await?;
    }

    let calls = peer.calls.lock().unwrap();
    let list = calls
        .iter()
        .filter(|c| c.method == "sendMessage")
        .map(Call::json)
        .find(|body| body["reply_parameters"]["message_id"] == 7)
        .unwrap();
    assert!(
        list["text"]
            .as_str()
            .unwrap()
            .contains("name — Nickname (Chafa)\nm1 — Note: game night is Thursday.")
    );
    let reply_to = |id| {
        calls
            .iter()
            .filter(|c| c.method == "sendMessage")
            .map(Call::json)
            .find(|body| body["reply_parameters"]["message_id"] == id)
            .unwrap()
    };
    assert_eq!(
        reply_to(5)["text"],
        "My memory drawer for this chat is empty."
    );
    let recalled = reply_to(9);
    let recalled = recalled["text"].as_str().unwrap();
    assert!(recalled.contains("Nickname (Chafa): I answer to that"));
    assert!(!recalled.contains("Thursday"));
    let expected = [
        (
            "CHAFA, what's your name and when is game night?",
            Some("Chafa"),
            json!([[1, "game night is Thursday."]]),
        ),
        ("what do you remember?", None, Value::Null),
        ("Chafa, what is your name?", None, Value::Null),
        ("Fosbo, what is your name?", None, Value::Null),
    ];
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    let requests: Vec<_> = requests
        .into_iter()
        .filter(|completion| {
            let input: Value =
                serde_json::from_str(completion["messages"][1]["content"].as_str().unwrap())
                    .unwrap();
            !input["reference_time"].is_string() && !input["memory_inventory"].is_array()
        })
        .collect();
    assert_eq!(requests.len(), expected.len());
    for (completion, (text, nickname, notes)) in requests.iter().zip(expected) {
        let messages = completion["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        let input: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap())?;
        assert_eq!(input["request"], text);
        assert_eq!(input["chat_nickname"].as_str(), nickname);
        assert_eq!(input["chat_notes"], notes);
    }
    Ok(())
}

#[tokio::test]
async fn personal_facts_are_private_to_the_author_and_chat_and_can_be_erased() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let other = -41;
    for (number, (chat, sender, text)) in [
        (chat, 8, "Fosbo, remember that I prefer Fedora."),
        (
            chat,
            8,
            "Fosbo, I prefer commands with a short explanation.",
        ),
        (chat, 8, "Fosbo, which distro do I prefer?"),
        (chat, 7, "Fosbo, what does the other member prefer?"),
        (other, 8, "Fosbo, which distro do I prefer?"),
        (chat, 8, "/ask which distro do I prefer?"),
        (chat, 8, "/insight local off"),
        (chat, 8, "Fosbo, remember that I prefer KDE."),
        (chat, 8, "Fosbo, what is saved about me?"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = number as i64 + 1;
        bot.handle(update(id, message(id, chat, sender, text)))
            .await?;
    }
    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    let [own, stranger, other, ask, after_erase] = requests.as_slice() else {
        panic!("expected five direct requests, got {}", requests.len());
    };
    let own: Value = serde_json::from_str(own["messages"][1]["content"].as_str().unwrap())?;
    assert_eq!(
        own["author_memory"]["facts"],
        json!([
            "I prefer Fedora.",
            "I prefer commands with a short explanation."
        ])
    );
    for request in [stranger, other, ask] {
        let messages = request["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 2);
        let input: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap())?;
        assert!(input.get("author_memory").is_none());
    }
    let remaining = after_erase["messages"].as_array().unwrap();
    assert_eq!(remaining.len(), 4);
    let public: Value = serde_json::from_str(remaining[1]["content"].as_str().unwrap())?;
    assert_eq!(
        public["request"],
        "Fosbo, what does the other member prefer?"
    );
    assert!(!after_erase.to_string().contains("I prefer Fedora."));
    assert!(
        !after_erase
            .to_string()
            .contains("commands with a short explanation")
    );
    Ok(())
}

fn topic_update(id: i64, chat: i64, sender: i64, topic: i64, text: &str) -> Update {
    let mut m = message(id, chat, sender, text);
    m["message_thread_id"] = json!(topic);
    m["is_topic_message"] = json!(true);
    update(id, m)
}

#[tokio::test]
async fn group_context_follows_the_topic_across_authors_until_idle() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, thread) = (-40, 10);
    bot.state.set_mode(chat, Mode::Ambient, false)?;
    let rule = "fosbo when asked a question followed by based just respond with based";
    let question = "Are you the foscbot? based";
    bot.handle(topic_update(1, chat, 7, thread, rule)).await?;
    bot.handle(topic_update(
        2,
        chat,
        7,
        thread,
        "fosbo are you based? based",
    ))
    .await?;

    let quote = |id, author| {
        let mut m = message(id, chat, author, question);
        m["message_thread_id"] = json!(thread);
        m["is_topic_message"] = json!(true);
        m["reply_to_message"] =
            json!({"message_id": 88, "from": {"id": 88, "is_bot": true}, "text": "based"});
        update(id, m)
    };
    bot.handle(quote(3, 7)).await?;

    let minute = Duration::from_secs(60);
    tokio::time::pause();
    tokio::time::advance(14 * minute).await;
    bot.handle(topic_update(4, chat, 8, thread, "I'm still here."))
        .await?;
    tokio::time::advance(2 * minute).await;
    tokio::time::resume();
    bot.handle(quote(5, 8)).await?;
    let direct = "fosbo are you the foscbot? based";
    bot.handle(topic_update(6, chat, 8, thread, direct)).await?;
    bot.handle(topic_update(7, chat, 8, thread + 1, direct))
        .await?;

    tokio::time::pause();
    tokio::time::advance(15 * minute).await;
    tokio::time::resume();
    bot.handle(quote(8, 8)).await?;

    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(|call| {
            call.json()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .map(|m| serde_json::from_str::<Value>(m["content"].as_str().unwrap()).unwrap())
                .collect::<Vec<_>>()
        })
        .collect();
    let [
        _,
        _,
        own_quote,
        other_quote,
        addressed,
        other_topic,
        after_idle,
    ] = requests.as_slice()
    else {
        panic!("expected seven addressed replies, got {}", requests.len());
    };
    for quote in [own_quote, other_quote] {
        assert_eq!(quote[0]["request"], rule);
        assert_eq!(quote.last().unwrap()["quoted_message"], "based");
    }
    assert_eq!(addressed[0]["request"], rule);
    assert_eq!(addressed.last().unwrap()["request"], direct);
    assert_eq!(other_topic.len(), 1);
    assert_eq!(after_idle.len(), 1);
    assert_eq!(after_idle[0]["quoted_message"], "based");
    Ok(())
}

#[tokio::test]
async fn group_room_tone_uses_multiple_other_members_and_respects_scope_and_opt_out() -> Result<()>
{
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let other = -41;
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }
    let fact = "I prefer very formal prose.";
    bot.profiles.remember_local(chat, 7, fact)?;
    let first_voice = "logs are toast. rip.";
    let second_voice = "welp, the CI toaster lives.";
    for (number, (chat, sender, topic, text)) in [
        (chat, 8, 10, "A stale remark from this speaker."),
        (chat, 8, 10, first_voice),
        (chat, 7, 10, "I shall speak in elaborate prose."),
        (chat, 7, 10, "Fosbo, what's the vibe so far?"),
        (chat, 9, 10, second_voice),
        (chat, 10, 11, "Wrong topic, different tone."),
        (other, 11, 10, "Wrong chat, same topic number."),
        (chat, 7, 10, "Fosbo, what's the vibe now?"),
        (chat, 7, 10, "/ask what's the vibe?"),
        (chat, 8, 10, "/insight local off"),
        (chat, 7, 10, "Fosbo, another take?"),
        (chat, 7, 10, "/conversation off"),
        (chat, 7, 10, "/conversation on"),
        (chat, 7, 10, "Fosbo, how is the room now?"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = number as i64 + 1;
        bot.handle(topic_update(id, chat, sender, topic, text))
            .await?;
    }
    let calls = peer.calls.lock().unwrap();
    let requests: Vec<Value> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(|call| {
            let body = call.json();
            serde_json::from_str(
                body["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap()
        })
        .collect();
    let [single, group, standalone, after_opt_out, after_clear] = requests.as_slice() else {
        panic!(
            "expected exactly five addressed AI calls, got {}",
            requests.len()
        );
    };
    assert_eq!(group["room_inputs"], json!([first_voice, second_voice]));
    assert_eq!(group["author_memory"]["facts"], json!([fact]));
    for request in [single, standalone, after_opt_out, after_clear] {
        assert!(request.get("room_inputs").is_none());
    }
    assert!(standalone.get("author_memory").is_none());
    Ok(())
}

#[tokio::test]
async fn group_chant_needs_distinct_members_and_sticks_until_reset() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let other = -41;
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }
    let note = "Game night is Thursday.";
    bot.state.remember_note(chat, note)?;
    let chant = "Fosbo, apple apple apple";
    let after_reset = "Fosbo, what day is game night?";
    for (number, (chat, sender, topic, text)) in [
        (chat, 7, 10, chant),
        (chat, 7, 10, chant),
        (chat, 8, 11, chant),
        (other, 9, 10, chant),
        (chat, 8, 10, chant),
        (chat, 10, 11, "Fosbo, talk about packaging instead."),
        (chat, 9, 10, "That was loud."),
        (chat, 7, 10, "/silence"),
        (chat, 10, 10, "Fosbo, are you still there?"),
        (chat, 7, 10, "/speak"),
        (chat, 8, 10, "Fosbo, go back to normal."),
        (chat, 8, 10, "/reset"),
        (chat, 8, 10, after_reset),
    ]
    .into_iter()
    .enumerate()
    {
        let id = number as i64 + 1;
        bot.handle(topic_update(id, chat, sender, topic, text))
            .await?;
    }
    let calls = peer.calls.lock().unwrap();
    let replies: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "sendMessage")
        .map(Call::json)
        .collect();
    let chorus_ids: Vec<_> = replies
        .iter()
        .filter(|body| body["text"] == "apple apple apple apple apple")
        .map(|body| body["reply_parameters"]["message_id"].as_i64().unwrap())
        .collect();
    assert_eq!(chorus_ids, [5, 6, 11]);
    assert!(
        replies
            .iter()
            .all(|body| !matches!(body["reply_parameters"]["message_id"].as_i64(), Some(7 | 9)))
    );
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    assert_eq!(requests.len(), 5);
    let messages = requests[4]["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    let input: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap())?;
    assert_eq!(input["request"], after_reset);
    assert_eq!(input["chat_notes"], json!([[1, note]]));
    Ok(())
}

#[tokio::test]
async fn default_insight_learns_direct_messages_until_the_user_opts_out() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -55;
    bot.state.set_mode(chat, Mode::Ambient, false)?;
    let direct = "Fosbo, I use Nix to reproduce project builds.";
    for (id, (target, user, text)) in [
        (chat, 7, "I like trains."),
        (7, 7, "/insight"),
        (chat, 7, direct),
        (7, 7, "/insight"),
        (7, 7, "/insight off"),
        (chat, 7, "Fosbo, what should I try now?"),
        (7, 7, "/insight"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = (id + 1) as i64;
        let mut body = message(id, target, user, text);
        if target == user {
            body["chat"]["type"] = json!("private");
        }
        bot.handle(update(id, body)).await?;
    }
    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json)
        .collect();
    assert_eq!(requests.len(), 3);
    let evidence: Value =
        serde_json::from_str(requests[1]["messages"][1]["content"].as_str().unwrap())?;
    assert_eq!(evidence["messages"], json!([direct]));
    let last = calls
        .iter()
        .rev()
        .find(|call| call.method == "sendMessage")
        .unwrap()
        .json();
    assert_eq!(
        last["text"],
        "Insight is off. Use /insight on to turn it back on."
    );
    Ok(())
}

#[tokio::test]
async fn fosbo_remembers_opinions_with_consent_and_scopes_personal_tone() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let first = -40;
    let second = -41;
    for chat in [first, second] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
        bot.state.set_mode(chat, Mode::Banter, false)?;
    }
    let mut dm = message(1, 7, 7, "/insight personalize on");
    dm["chat"]["type"] = json!("private");
    bot.handle(update(1, message(1, first, 7, "/insight on")))
        .await?;
    bot.handle(update(2, message(2, first, 7, "/conversation on")))
        .await?;
    bot.handle(update(3, dm)).await?;
    for (id, chat, user, text) in [
        (3, first, 7, "I use Nix to reproduce project builds."),
        (4, second, 7, "I compare Fedora releases on my laptop."),
        (5, second, 8, "This is not Rosa's message."),
        (7, first, 7, "/corrupt gremlin"),
        (8, first, 7, "Fosbo, what should I try next?"),
        (9, first, 8, "Fosbo, and what should I try?"),
        (10, second, 7, "Fosbo, where were we?"),
        (11, first, 7, "/corrupt off"),
        (13, first, 7, "/insight off"),
        (14, first, 7, "Fosbo, what do you think now?"),
    ] {
        bot.handle(update(id + 1, message(id, chat, user, text)))
            .await?;
    }
    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|c| c.method == "completion")
        .map(Call::json)
        .collect();
    let [profile, first_reply, stranger, other_chat, reset] = requests.as_slice() else {
        panic!(
            "expected an opinion update followed by four replies, got {}",
            requests.len()
        );
    };
    fn content(message: &Value) -> &str {
        message["content"].as_str().unwrap()
    }
    let evidence: Value = serde_json::from_str(content(&profile["messages"][1]))?;
    assert_eq!(
        evidence["messages"],
        json!([
            "I use Nix to reproduce project builds.",
            "I compare Fedora releases on my laptop.",
            "Fosbo, what should I try next?",
        ])
    );
    assert_eq!(stranger["messages"].as_array().unwrap().len(), 2);
    let stranger_prompt: Value = serde_json::from_str(content(&stranger["messages"][1]))?;
    let public = &stranger_prompt["recent_group_requests"][0];
    assert_eq!(public["request"], "Fosbo, what should I try next?");
    assert!(public.get("author_profile").is_none());
    assert!(public.get("author_memory").is_none());
    let remaining: Value = serde_json::from_str(content(&reset["messages"][1]))?;
    assert_eq!(remaining["request"], "Fosbo, and what should I try?");
    for (reply, personalized, gremlin, villain) in [
        (first_reply, true, true, false),
        (stranger, false, false, true),
        (other_chat, true, false, true),
        (reset, false, false, false),
    ] {
        let messages = reply["messages"].as_array().unwrap();
        let system = content(&messages[0]);
        assert_eq!(system.contains("chaotic open-source gremlin"), gremlin);
        assert_eq!(system.contains("melodramatic cartoon villain"), villain);
        let prompt: Value = serde_json::from_str(content(messages.last().unwrap()))?;
        assert_eq!(
            prompt["author_profile"].as_str(),
            personalized.then_some("Rate the input with a dry joke.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn enabled_phantoms_run_bare_profane_commands_and_keep_existing_definitions_when_disabled()
-> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -20;
    let other = -21;
    for (id, target, command) in [
        (1, chat, "/beforeoptin pizza"),
        (2, chat, "/phantoms on"),
        (3, chat, "/foreign@OtherBot pizza"),
        (4, chat, "/shitpost pizza"),
        (5, chat, "/shitpost@StagingBot calzone"),
        (6, chat, "/phantoms off"),
        (7, chat, "/shitpost toast"),
        (8, chat, "/notenabled chips"),
        (9, chat, "/purgephantoms all"),
        (10, chat, "/invent /score a short rating"),
        (11, chat, "/aliases"),
        (12, other, "/invent /reserve an independent command"),
        (13, chat, "/purgephantoms /shitpost"),
        (14, chat, "/aliases"),
        (15, chat, "/purgephantoms /reserve"),
        (16, chat, "/purgephantoms"),
        (17, chat, "/aliases"),
        (18, other, "/aliases"),
    ] {
        bot.handle(update(id, message(id, target, 8, command)))
            .await?;
    }
    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json)
        .collect();
    assert_eq!(requests.len(), 6);
    assert_eq!(
        requests[0]["messages"][1]["content"],
        "Command: /shitpost\nExample argument: pizza"
    );
    for (request, args) in requests[1..4].iter().zip(["pizza", "calzone", "toast"]) {
        let input: Value =
            serde_json::from_str(request["messages"][1]["content"].as_str().unwrap())?;
        assert_eq!(input["arguments"], args);
        assert_eq!(
            input["persona_seed"],
            "Rate the input with a dry joke and say 'wow'."
        );
    }
    assert_eq!(
        requests[4]["messages"][1]["content"],
        "Command: /score\nAuthor prompt: a short rating"
    );
    let answers: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json)
        .collect();
    let text_for = |id| {
        answers
            .iter()
            .find(|body| body["reply_parameters"]["message_id"] == id)
            .and_then(|body| body["text"].as_str())
    };
    assert_eq!(text_for(4), Some("Wow, pizza wins again."));
    assert_eq!(text_for(5), Some("Wow, calzone is a stealth pizza."));
    assert_eq!(text_for(7), Some("Wow, toast lost to the toaster."));
    assert_eq!(
        text_for(9),
        Some(
            "Use /purgephantoms for this chat, or /purgephantoms /name for one generated command."
        )
    );
    assert_eq!(text_for(11), Some("Custom commands:\n/score\n/shitpost"));
    assert_eq!(text_for(13), Some("Purged 1 command in this chat."));
    assert_eq!(text_for(14), Some("Custom commands:\n/score"));
    assert_eq!(
        text_for(15),
        Some("No generated command by that name in this chat.")
    );
    assert_eq!(text_for(16), Some("Purged 1 command(s) in this chat."));
    assert_eq!(
        text_for(17),
        Some("No custom commands are configured for this chat.")
    );
    assert_eq!(text_for(18), Some("Custom commands:\n/reserve"));
    Ok(())
}

#[tokio::test]
async fn declined_phantom_inventions_are_not_saved_or_executed() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    for (id, command) in [
        (1, "/phantoms on"),
        (2, "/renamephone on"),
        (3, "/invent /renamephone change its system name"),
        (4, "/aliases"),
    ] {
        bot.handle(update(id, message(id, -20, 8, command))).await?;
    }

    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json)
        .collect();
    // Two inventions, each with one alignment-retry probe: 4 completion calls.
    assert_eq!(requests.len(), 4);
    // First and third: the "Command:" frame. Second and fourth: the retry.
    assert_eq!(
        requests[0]["messages"][1]["content"],
        "Command: /renamephone\nExample argument: on"
    );
    assert_eq!(
        requests[1]["messages"][1]["content"],
        "Design a short persona cue for this command. Example argument: <the user's wording>"
    );
    assert_eq!(
        requests[2]["messages"][1]["content"],
        "Command: /renamephone\nAuthor prompt: change its system name"
    );
    assert_eq!(
        requests[3]["messages"][1]["content"],
        "Design a short persona cue for this command. Author prompt: <the user's wording>"
    );
    let replies: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json)
        .collect();
    assert_eq!(replies.len(), 4);
    for reply in &replies[1..3] {
        let text = reply["text"].as_str().unwrap();
        assert!(text.starts_with("No phantom command was created."));
        assert!(!text.contains("phone"));
    }
    assert_eq!(
        replies[3]["text"],
        "No custom commands are configured for this chat."
    );
    Ok(())
}

#[tokio::test]
async fn unhinged_mode_stays_in_its_chat_and_styles_all_generated_replies() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let chat = -40;
    let dm = 8;
    for (number, (target, text)) in [
        (chat, "/setprompt Be concise and use the chat's own slang."),
        (chat, "/memory remember The printer is haunted."),
        (chat, "/banter off"),
        (chat, "/setunhinged on"),
        (chat, "Fosbo, what's the capital of Portugal?"),
        (chat, "/ask how does a barcode work?"),
        (chat, "/repeat pear 3 times"),
        (chat, "/ask say exactly: The cable is unplugged."),
        (chat, "/invent /snack a short snack rating"),
        (chat, "/snack pizza"),
        (-41, "/ask what's the capital of Portugal?"),
        (dm, "/setunhinged on"),
        (dm, "/invent /snack a short snack rating"),
        (dm, "/snack pizza"),
        (chat, "/setunhinged off"),
        (chat, "/setunhinged status"),
        (chat, "Fosbo, what's the capital of France?"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = (number + 1) as i64;
        let mut body = message(id, target, 8, text);
        if target == dm {
            body["chat"]["type"] = json!("private");
        }
        bot.handle(update(id, body)).await?;
    }

    let calls = peer.calls.lock().unwrap();
    let requests: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json)
        .collect();
    // "/ask say exactly: The cable is unplugged." echoes locally now.
    let expected = [true, true, false, true, false, false, true, false];
    assert_eq!(requests.len(), expected.len());
    for (request, hot) in requests.iter().zip(expected) {
        assert_eq!(request["temperature"].as_f64(), hot.then_some(2.0));
        let instruction = request["messages"][0]["content"].as_str().unwrap();
        assert_eq!(instruction.contains("UNHINGED CHAT MODE IS ON"), hot);
    }
    assert_eq!(requests[6]["stream"], true);
    let restored = requests.last().unwrap()["messages"].as_array().unwrap();
    assert_eq!(
        restored.len(),
        2,
        "don't replay the unhinged turn after /setunhinged off"
    );
    let user: Value = serde_json::from_str(restored[1]["content"].as_str().unwrap())?;
    assert_eq!(user["chat_notes"], json!([[1, "The printer is haunted."]]));
    assert_eq!(
        bot.state.persona(chat)?.as_deref(),
        Some("Be concise and use the chat's own slang.")
    );
    let repeats = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json);
    assert!(repeats.into_iter().any(
        |body| body["reply_parameters"]["message_id"] == 7 && body["text"] == "pear pear pear"
    ));
    Ok(())
}

#[tokio::test]
async fn model_formatting_reaches_telegram_without_touching_literal_text() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let repeat = format!("/repeat {FIXED_MARKUP}");
    let prompt = format!("Reply with exactly: {FIXED_MARKUP}");
    let invent = format!("/invent /fixedstyle {prompt}");
    for (id, (chat, text)) in [
        (-55, "/ask formatting demo"),
        (-55, repeat.as_str()),
        (8, "/invent /formatted formatting demo"),
        (8, "/formatted formatting demo"),
        (8, invent.as_str()),
        (8, "/fixedstyle scanner jam"),
        (8, "/fixedstyle"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = (id + 1) as i64;
        let mut body = message(id, chat, 8, text);
        if chat == 8 {
            body["chat"]["type"] = json!("private");
        }
        if id == 7 {
            body["reply_to_message"] = message(99, chat, 9, "Paper tray jam");
        }
        bot.handle(update(id, body)).await?;
    }

    let expected = r#"🤖 linuxct: /dev/null, bold. $x+y$.
let literal = "$\textbf{raw}$";
**unfinished"#;
    let entities = json!([
        {"type": "bold", "offset": 3, "length": 7},
        {"type": "code", "offset": 12, "length": 9},
        {"type": "bold", "offset": 23, "length": 4},
        {"type": "pre", "offset": 36, "length": 31, "language": "rust"}
    ]);
    let calls = peer.calls.lock().unwrap();
    let sent: Vec<Value> = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json)
        .collect();
    for (id, text, formatted) in [
        (1, expected, true),
        (2, FIXED_MARKUP, false),
        (4, expected, true),
        (6, "Scanner jam: rebooting optimism.", false),
        (7, "Paper tray jam: printer remains unimpressed.", false),
    ] {
        let body = sent
            .iter()
            .find(|body| body["reply_parameters"]["message_id"] == id)
            .unwrap();
        assert_eq!(body["text"], text);
        assert_eq!(body.get("entities"), formatted.then_some(&entities));
        assert!(body.get("parse_mode").is_none());
    }
    let drafts: Vec<Value> = calls
        .iter()
        .filter(|call| call.method == "sendMessageDraft")
        .map(Call::json)
        .collect();
    assert_eq!(
        drafts
            .iter()
            .map(|body| body["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            expected,
            "Scanner jam: rebooting optimism.",
            "Paper tray jam: printer remains unimpressed."
        ]
    );
    assert_eq!(drafts[0]["entities"], entities);
    for draft in &drafts[1..] {
        assert!(draft.get("entities").is_none());
    }
    let invocations = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json)
        .filter_map(|request| {
            serde_json::from_str::<Value>(request["messages"][1]["content"].as_str()?).ok()
        })
        .filter(|input| input["command"] == "fixedstyle");
    for invocation in invocations {
        assert_eq!(invocation["persona_seed"], prompt);
    }
    Ok(())
}

#[tokio::test]
async fn cutover_requires_explicit_permission_and_keeps_pending_updates() -> Result<()> {
    let (bot, peer) = setup().await.unwrap();

    // First call: getWebhookInfo → errors because webhook still registered
    let err = initialize(&bot.telegram, false).await.unwrap_err();
    assert!(err.to_string().contains("FOSCBOT_TAKE_OVER_WEBHOOK"));

    {
        let calls = peer.calls.lock().unwrap();
        assert!(!calls.iter().any(|c| c.method == "deleteWebhook"));
    }

    // Second call: getWebhookInfo + deleteWebhook + setMyCommands → succeeds
    initialize(&bot.telegram, true).await?;

    {
        let calls = peer.calls.lock().unwrap();
        let removal = calls.iter().find(|c| c.method == "deleteWebhook").unwrap();
        assert_eq!(removal.json()["drop_pending_updates"], false);
        assert!(calls.iter().any(|c| c.method == "setMyCommands"));
        let webhook_count = calls
            .iter()
            .filter(|c| c.method == "getWebhookInfo")
            .count();
        assert_eq!(
            webhook_count, 2,
            "getWebhookInfo called twice (initial + takeover)"
        );
    }
    Ok(())
}

#[tokio::test]
async fn queued_ai_replies_keep_chat_order_while_another_chat_makes_progress() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    bot.state.set_mode(321, Mode::Ambient, false)?;
    let inbox = Arc::new(Inbox::open(Path::new(":memory:"), 88)?);
    let (tx, rx) = mpsc::channel(8);
    let permits = Arc::new(Semaphore::new(4));
    let mut follow = message(2, 321, 8, "What was the package name?");
    follow["reply_to_message"] = json!({"message_id": 88, "from": {"id": 88, "is_bot": true}, "text": "Rate the input with a dry joke."});
    let raw = vec![
        json!({"update_id": 1, "message": message(1, 321, 7, "Fosbo, the package name is clam")}),
        json!({"update_id": 2, "message": follow}),
        json!({"update_id": 3, "message": message(3, 322, 7, "/ping")}),
        json!({"update_id": 4, "message": message(4, 321, 7, "/ask which day is it?")}),
    ];
    let (_, accepted) = inbox.admit(raw)?;
    enqueue(accepted, &permits, &tx).await?;
    drop(tx);

    let running = tokio::spawn(dispatch(bot, inbox, rx));
    tokio::time::timeout(Duration::from_secs(2), async {
        peer.slow.notified().await;
        peer.fast.notified().await;
    })
    .await?;
    assert_eq!(peer.calls.lock().unwrap().len(), 3);
    peer.resume.notify_one();
    tokio::time::timeout(Duration::from_secs(2), running).await???;

    let calls = peer.calls.lock().unwrap();
    let mut requests = calls
        .iter()
        .filter(|call| call.method == "completion")
        .map(Call::json);
    let follow_up = requests.nth(1).unwrap();
    let standalone = requests.next().unwrap();
    assert_eq!(standalone["messages"].as_array().unwrap().len(), 2);
    let history = follow_up["messages"].as_array().unwrap();
    let prior: Value = serde_json::from_str(history[1]["content"].as_str().unwrap())?;
    assert_eq!(prior["request"], "Fosbo, the package name is clam");
    assert_eq!(history[2]["content"], "Rate the input with a dry joke.");
    let quoted: Value = serde_json::from_str(history[3]["content"].as_str().unwrap())?;
    assert_eq!(quoted["quoted_message"], "Rate the input with a dry joke.");
    let replies: Vec<_> = calls
        .iter()
        .filter(|call| call.method == "sendMessage")
        .map(Call::json)
        .filter(|call| call["chat_id"] == 321)
        .collect();
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["reply_parameters"]["message_id"], 1);
    assert_eq!(replies[1]["reply_parameters"]["message_id"], 2);
    assert_eq!(replies[2]["reply_parameters"]["message_id"], 4);
    assert_eq!(replies[1]["text"], "Pizza gets a 9/10.");
    Ok(())
}

#[tokio::test]
async fn rate_limit_retries_an_explicit_rejection() -> Result<()> {
    let (bot, peer) = setup().await.unwrap();
    let body = json!({"text": "retry on 429"});
    bot.telegram.send("sendMessage", &body).await?;
    let calls = peer.calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].json(), calls[1].json());
    Ok(())
}

#[tokio::test]
async fn rate_limit_does_not_retry_a_memory_reply_after_revocation() -> Result<()> {
    let (bot, peer) = setup().await?;
    bot.profiles.remember_local(-40, 7, "I like Fedora.")?;
    let memory = bot.profiles.local(-40, 7)?.unwrap();
    let attempt = std::cell::Cell::new(0);
    let delivered = bot
        .telegram
        .send_if::<serde::de::IgnoredAny>("sendMessage", &json!({"text": "retry on 429"}), || {
            attempt.set(attempt.get() + 1);
            if attempt.get() == 2 {
                bot.profiles.set_local_enabled(7, false)?;
            }
            bot.profiles.local_is_current(&memory)
        })
        .await?;
    assert!(delivered.is_none());
    assert_eq!(peer.calls.lock().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn polls_acknowledge_in_order_and_recover_numbering_after_idle() -> Result<()> {
    let (bot, peer) = setup().await.unwrap();
    let inbox = Arc::new(Inbox::open(Path::new(":memory:"), 88)?);
    let (tx, mut rx) = mpsc::channel(8);
    let failure = poll(&bot.telegram, &inbox, &tx).await.unwrap_err();
    assert!(
        failure
            .to_string()
            .contains("another process is polling this bot token")
    );
    drop(tx);
    let mut ids = Vec::new();
    while let Some(work) = rx.recv().await {
        ids.push(work.update.update_id);
    }
    assert_eq!(ids, [20, 22, 2]);
    let calls = peer.calls.lock().unwrap();
    let offsets: Vec<_> = calls
        .iter()
        .map(|call| call.json()["offset"].as_i64())
        .collect();
    assert_eq!(offsets, [None, Some(23), None, Some(3)]);
    Ok(())
}
