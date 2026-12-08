use std::fs;

use chrono::DateTime;

use super::{Peer, message, setup, setup_with_ai, topic_update, update};
use crate::{
    intelligence::{ReplyContext, Scope, Style},
    memory::{self, MemberFact},
    state::{Mode, State, memory::Kind},
    telegram::Message,
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(super) fn inferred_intent(request: &str) -> Value {
    match request {
        "remember that game night is Thursday." => {
            json!({"type":"note", "text":"Game night is Thursday."})
        }
        "remember the birthday for @linuxct on 26 September" => json!({
            "type":"reminder", "text":"Happy birthday, @linuxct!",
            "when":{"type":"date", "month":9, "day":26, "annual":true},
        }),
        "remind me to check the oven in a few minutes" => json!({
            "type":"reminder", "text":"Check the oven.", "when":{"type":"after", "seconds":180},
        }),
        "Recuérdame renovar el pase en un par de días" => json!({
            "type":"reminder", "text":"Renovar el pase.", "when":{"type":"after", "seconds":172800},
        }),
        "remind me to check the dryer on 30 September 2027 at 20:15 +05:30" => json!({
            "type":"reminder", "text":"Check the dryer.",
            "when":{"type":"date", "year":2027, "month":9, "day":30, "time":"20:15", "zone":"+05:30", "annual":false},
        }),
        "remember @linuxct is the square man" => {
            json!({"type":"fact", "subject":"@linuxct", "fact":"is the square man"})
        }
        "remind me sometime" => json!({"type":"clarify"}),
        "remind me on 30 February" => json!({
            "type":"reminder", "text":"An impossible reminder.",
            "when":{"type":"date", "month":2, "day":30, "annual":false},
        }),
        other => panic!("unexpected memory interpretation: {other}"),
    }
}

fn timestamp(date: &str) -> i64 {
    DateTime::parse_from_rfc3339(date).unwrap().timestamp()
}

fn find_send(peer: &Peer, method: &str, field: &str, value: &str) -> (i64, Value) {
    peer.calls
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .find_map(|(index, call)| {
            if call.method != method {
                return None;
            }
            let body = call.json();
            (body[field] == value).then_some((10_000 + index as i64, body))
        })
        .expect("expected Telegram send")
}

fn last_send(peer: &Peer) -> (i64, Value) {
    peer.calls
        .lock()
        .unwrap()
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, call)| {
            (call.method == "sendMessage").then(|| (10_000 + index as i64, call.json()))
        })
        .expect("expected Telegram reply")
}

fn forgetting(id: i64, chat: i64, reply_chat: i64, target: i64) -> Value {
    let mut m = message(id, chat, 8, "Fosbo, forget about this");
    m["reply_to_message"] = json!({"message_id":target, "chat":{"id":reply_chat,"type":"supergroup"}, "from":{"id":88,"is_bot":true}});
    m
}

struct Database(PathBuf);

impl Drop for Database {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[tokio::test]
async fn reminders_keep_time_and_destination_after_restart_and_can_be_forgotten_by_reply()
-> Result<()> {
    let (mut bot, peer) = setup_with_ai(true).await?;
    let db = Database(std::env::temp_dir().join(format!(
        "fosbo-reminders-{:016x}.sqlite3",
        rand::random::<u64>()
    )));
    Arc::get_mut(&mut bot).unwrap().state = State::open(&db.0)?;
    let (chat, other, topic) = (-400, -401, 26);
    let at = timestamp("2027-09-25T18:15:00Z");
    bot.handle(update(
        1,
        message(1, chat, 7, "/memory timezone Europe/Madrid"),
    ))
    .await?;
    for (id, text) in [
        (
            2,
            "Fosbo, remember the birthday for @linuxct on 26 September",
        ),
        (3, "Fosbo, remind me to check the oven in a few minutes"),
        (4, "Fosbo, Recuérdame renovar el pase en un par de días"),
        (
            5,
            "Fosbo, remind me to check the dryer on 30 September 2027 at 20:15 +05:30",
        ),
        (6, "Fosbo, remind me sometime"),
        (7, "Fosbo, remind me on 30 February"),
    ] {
        let mut m = message(id, chat, 7, text);
        m["date"] = json!(at);
        m["message_thread_id"] = json!(topic);
        m["is_topic_message"] = json!(true);
        bot.handle(update(id, m)).await?;
    }
    find_send(
        &peer,
        "sendMessage",
        "text",
        concat!(
            "Reminder set for 2027-09-26 09:00:00 +02:00 Europe/Madrid (yearly): Happy birthday, @linuxct!\n",
            "Memory m1. Reply ‘Fosbo, forget this’ to remove it.",
        ),
    );
    let telegram = bot.telegram.clone();
    drop(bot);
    let state = Arc::new(State::open(&db.0)?);
    assert!(state.list_items(other, 0, 10)?.is_empty());
    assert_eq!(state.list_items(chat, 0, 10)?.len(), 4);
    // Change the default: previously saved occurrences should stay in Madrid.
    state.set_memory_timezone(chat, "UTC")?;

    let first = state.next_reminder()?.unwrap();
    assert_eq!(first.ready_at, Some(at + 180));
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let worker_state = Arc::clone(&state);
    let worker_telegram = telegram.clone();
    let worker = tokio::spawn(async move {
        memory::run_scheduler(&worker_state, &worker_telegram, || {
            at + 179 + start.elapsed().as_secs() as i64
        })
        .await
    });
    tokio::task::yield_now().await;
    assert!(
        peer.calls
            .lock()
            .unwrap()
            .iter()
            .all(|call| call.json()["text"] != "Check the oven.")
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(2), async {
        while state.next_reminder().unwrap().unwrap().id == first.id {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    let (_, delivered) = find_send(&peer, "sendMessage", "text", "Check the oven.");
    assert_eq!(delivered["chat_id"], chat);
    assert_eq!(delivered["message_thread_id"], topic);
    worker.abort();
    assert!(worker.await.unwrap_err().is_cancelled());
    let mut state = Arc::into_inner(state).unwrap();

    let birthday = timestamp("2027-09-26T07:00:00Z");
    for (due, text) in [
        (birthday, "Happy birthday, @linuxct!"),
        (at + 172800, "Renovar el pase."),
        (timestamp("2027-09-30T14:45:00Z"), "Check the dryer."),
    ] {
        let item = state.next_reminder()?.unwrap();
        assert_eq!(item.ready_at, Some(due));
        memory::deliver_reminder(&state, &telegram, &item, || due).await?;
        let (_, delivery) = find_send(&peer, "sendMessage", "text", text);
        assert_eq!(delivery["chat_id"], chat);
        assert_eq!(delivery["message_thread_id"], topic);
        assert!(delivery.get("reply_parameters").is_none());
    }
    let (sent_id, _) = find_send(&peer, "sendMessage", "text", "Happy birthday, @linuxct!");
    let annual = state.next_reminder()?.unwrap();
    assert_eq!(annual.ready_at, Some(timestamp("2028-09-26T07:00:00Z")));
    assert!(!state.forget_item(other, annual.id)?);
    assert!(!state.forget_item_by_reply(other, sent_id)?);

    let (mut bot, peer) = setup().await?;
    // This peer never delivered the reminder: resolving a reply must only need the database.
    std::mem::swap(&mut Arc::get_mut(&mut bot).unwrap().state, &mut state);
    bot.handle(update(8, forgetting(8, other, chat, sent_id)))
        .await?;
    assert!(bot.state.next_reminder()?.is_some());
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .contains("from this chat")
    );
    bot.handle(update(9, forgetting(9, chat, chat, sent_id)))
        .await?;
    assert!(bot.state.next_reminder()?.is_none());
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted that memory in this chat."
    );
    Ok(())
}

#[tokio::test]
async fn member_fact_is_optional_in_context_and_forgetting_its_receipt_erases_it() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, other) = (-410, -411);
    let mut m = message(1, chat, 7, "Fosbo, remember @linuxct is the square man");
    m["from"]["username"] = json!("mix_lp");
    bot.handle(update(1, m)).await?;
    let (receipt, sent) = last_send(&peer);
    assert_eq!(
        sent["text"],
        "Filed in this chat under suspicious geometry.\n@linuxct — is the square man\nMemory m1. Reply ‘Fosbo, forget this’ to remove it."
    );
    assert!(bot.state.sample_item(other, Kind::Fact)?.is_none());
    let item = bot.state.sample_item(chat, Kind::Fact)?.unwrap();
    let fact = MemberFact::load(&item)?;
    let inference = bot.services.inference().await?;
    let scope = Some(Scope {
        chat_id: chat,
        thread_id: None,
    });
    let answer = bot
        .conversation
        .reply(
            &inference,
            scope,
            "Who should I ask?",
            Style::Concise,
            ReplyContext {
                member_fact: Some(&fact),
                ..ReplyContext::default()
            },
        )
        .await?;
    assert_eq!(answer.text, "Ask the square man.");
    assert!(answer.used_member_fact);
    // The suggestion and the answer that used it don't become standing dialogue instructions.
    let next = bot
        .conversation
        .reply(
            &inference,
            scope,
            "What's the weather?",
            Style::Concise,
            ReplyContext::default(),
        )
        .await?;
    assert!(!next.used_member_fact);
    bot.conversation
        .reply(
            &inference,
            Some(Scope {
                chat_id: other,
                thread_id: None,
            }),
            "Who should I ask here?",
            Style::Concise,
            ReplyContext {
                member_fact: Some(&fact),
                ..ReplyContext::default()
            },
        )
        .await?;
    let prompts = peer
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.method == "completion")
        .map(|c| c.json())
        .collect::<Vec<_>>();
    assert_eq!(prompts[3]["messages"].as_array().unwrap().len(), 2);
    assert!(!prompts[3].to_string().contains("square man"));
    assert!(!prompts[4].to_string().contains("square man"));
    bot.handle(update(
        2,
        message(2, other, 8, &format!("/memory forget m{}", item.id)),
    ))
    .await?;
    assert!(bot.state.sample_item(chat, Kind::Fact)?.is_some());
    bot.handle(update(3, forgetting(3, chat, chat, receipt)))
        .await?;
    assert!(bot.state.sample_item(chat, Kind::Fact)?.is_none());
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted that memory in this chat."
    );
    Ok(())
}

#[tokio::test]
async fn saved_text_and_telegram_files_replay_only_in_the_saving_chat() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, other, thread) = (-420, -421, 10);
    for id in [chat, other] {
        bot.state.set_mode(id, Mode::Ambient, false)?;
    }
    bot.handle(topic_update(
        1,
        chat,
        7,
        thread,
        "Hey Foscbot \"save this\"",
    ))
    .await?;
    bot.handle(topic_update(2, chat, 8, thread, "Not the requester"))
        .await?;
    bot.handle(topic_update(3, other, 7, thread, "Not the chat"))
        .await?;
    bot.handle(topic_update(4, chat, 7, thread + 1, "Not the topic"))
        .await?;
    assert!(bot.state.sample_item(chat, Kind::Replay)?.is_none());
    bot.handle(topic_update(5, chat, 7, thread, "Saved **exactly**"))
        .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Tucked away for a surprise cameo.\nMemory m1. Reply ‘Fosbo, forget this’ to remove it."
    );
    bot.handle(topic_update(6, chat, 7, thread, "Not a second capture"))
        .await?;
    assert_eq!(bot.state.list_items(chat, 0, 10)?.len(), 1);
    let following: Message = topic_update(7, chat, 9, thread, "Fosbo, what now?")
        .message
        .unwrap();
    let elsewhere: Message = topic_update(7, other, 9, thread, "Fosbo, what now?")
        .message
        .unwrap();
    memory::replay(&bot.state, &bot.telegram, &elsewhere).await?;
    assert_ne!(last_send(&peer).1["chat_id"], other);
    memory::replay(&bot.state, &bot.telegram, &following).await?;
    let (replay_id, replay) = last_send(&peer);
    assert_eq!(replay["text"], "Saved **exactly**");
    assert_eq!(replay["message_thread_id"], thread);
    bot.handle(update(8, forgetting(8, chat, chat, replay_id)))
        .await?;
    assert!(bot.state.sample_item(chat, Kind::Replay)?.is_none());

    for (i, (kind, method)) in [
        ("sticker", "sendSticker"),
        ("animation", "sendAnimation"),
        ("video", "sendVideo"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = (i as i64) * 2 + 9;
        let token = format!("test-file-{kind}");
        let mut m = message(id, chat, 7, "Fosbo, save this");
        let mut replied_to = json!({"message_id":500+i, "from":{"id":9}});
        replied_to[kind] = json!({"file_id":token});
        m["reply_to_message"] = replied_to;
        bot.handle(update(id, m)).await?;
        if i == 0 {
            assert_eq!(
                last_send(&peer).1["text"],
                "Saved for an occasional replay.\nMemory m2. Reply ‘Fosbo, forget this’ to remove it."
            );
        }
        memory::replay(&bot.state, &bot.telegram, &following).await?;
        let (sent_id, body) = find_send(&peer, method, kind, &token);
        assert_eq!(body["chat_id"], chat);
        bot.handle(update(id + 1, forgetting(id + 1, chat, chat, sent_id)))
            .await?;
        assert!(bot.state.sample_item(chat, Kind::Replay)?.is_none());
    }
    let mut protected = message(20, chat, 7, "Fosbo, save this");
    protected["reply_to_message"] =
        json!({"message_id":501, "has_protected_content":true, "text":"Do not replay"});
    bot.handle(update(20, protected)).await?;
    let mut external = message(21, chat, 7, "Fosbo, save this");
    external["external_reply"] = json!({"message_id":502, "chat":{"id":other,"type":"supergroup"}, "video":{"file_id":"foreign"}});
    bot.handle(update(21, external)).await?;
    assert!(bot.state.list_items(chat, 0, 10)?.is_empty());
    assert!(bot.state.list_items(other, 0, 10)?.is_empty());

    let mut quoted = message(22, chat, 7, "Fosbo, save this");
    quoted["reply_to_message"] =
        json!({"message_id":503, "text":"The whole thing includes only this bit and this too."});
    quoted["quote"] = json!({"text":"only this bit"});
    bot.handle(update(22, quoted)).await?;
    memory::replay(&bot.state, &bot.telegram, &following).await?;
    assert_eq!(last_send(&peer).1["text"], "only this bit");
    for call in peer
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.method == "completion")
    {
        let messages = call.json()["messages"].to_string();
        assert!(!messages.contains("test-file-"));
        assert!(!messages.contains("Saved **exactly**"));
        assert!(!messages.contains("only this bit"));
    }
    Ok(())
}
