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
        "remember that this person runs the radio" => {
            json!({"type":"fact", "subject":"@permafrost", "fact":"runs the radio"})
        }
        "remind me sometime" => json!({"type":"clarify"}),
        "remind me on 30 February" => json!({
            "type":"reminder", "text":"An impossible reminder.",
            "when":{"type":"date", "month":2, "day":30, "annual":false},
        }),
        other => panic!("unexpected memory interpretation: {other}"),
    }
}

pub(super) fn inferred_inventory(request: &Value) -> Value {
    if request["question"] == "Show me what's saved" {
        return json!({"opening": "A suspicious extra drawer!", "entries": [["m999", "A fake memory"]]});
    }
    let entries: Vec<_> = request["memory_inventory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let detail = row["detail"].as_str().unwrap();
            let copy = match detail {
                "" => "I answer to that in this corner of the internet.".to_owned(),
                "The printer is haunted." => {
                    "The printer's haunting is still on the books.".to_owned()
                }
                "is the square man" => {
                    "Our resident square man remains in the geometry files.".to_owned()
                }
                "Check the oven." => "I've penciled in an oven inspection.".to_owned(),
                "The other chat collects rubber ducks." if request["language"] == "Spanish" => {
                    "Los patitos de goma ya tienen su propio cajón.".to_owned()
                }
                "Sticker" => "A sticker awaits its dramatic comeback.".to_owned(),
                other => format!("Filed under: {other}"),
            };
            json!([row["id"], copy])
        })
        .collect();
    json!({"opening": "The memory drawer creaked open.", "entries": entries})
}

pub(super) fn inferred_forget(request: &Value) -> Value {
    let memories = request["memories"].as_array().unwrap();
    assert!(
        memories
            .iter()
            .all(|row| row["detail"] != "The other chat collects rubber ducks.")
    );
    let matching = |detail| memories.iter().find(|row| row["detail"] == detail).unwrap();
    match request["request"].as_str().unwrap() {
        "I don't need the oven reminder anymore" => {
            json!({"type": "delete", "id": matching("Check the oven.")["id"]})
        }
        "Take that off the list, please" => {
            assert_eq!(
                request["reply_memory"],
                matching("The printer is haunted.")["id"]
            );
            json!({"type": "delete", "id": request["reply_memory"]})
        }
        "get rid of the saved birthday" => json!({"type": "delete", "id": "m999"}),
        "drop note m99 from the list" => {
            json!({"type": "delete", "id": matching("The printer is haunted.")["id"]})
        }
        "don't delete the printer note" => json!({"type": "ignore"}),
        other => panic!("unexpected forget interpretation: {other}"),
    }
}

pub(super) fn inferred_detail(request: &Value) -> Option<String> {
    let question = request["request"].as_str()?;
    let question = question.to_ascii_lowercase();
    let role = if question.ends_with("who am i") || question.ends_with("¿quién soy?") {
        Some("speaker")
    } else if question.ends_with("who is this?") || question.ends_with("tell me about them") {
        Some("quote_author")
    } else {
        None
    };
    if let Some(role) = role {
        let label = (request["memory_subject"] == role)
            .then(|| request[role].as_str())
            .flatten();
        let found = label.and_then(|label| {
            let label = label.trim_start_matches('@');
            request["recalled_memories"].as_array()?.iter().find(|row| {
                row["label"].as_str().is_some_and(|name| {
                    name.strip_prefix("Member fact (")
                        .and_then(|name| name.strip_suffix(')'))
                        .is_some_and(|name| {
                            name.trim_start_matches('@').eq_ignore_ascii_case(label)
                        })
                }) || (row["label"] == "Note"
                    && row["detail"]
                        .as_str()
                        .is_some_and(|note| note.starts_with(label)))
            })
        });
        return Some(found.map_or_else(
            || "I don't have that saved here.".into(),
            |row| {
                format!(
                    "[[fosbo-memory-used:{}]]\n{}",
                    row["id"].as_str().unwrap(),
                    row["detail"].as_str().unwrap()
                )
            },
        ));
    }
    let extract: fn(&Value) -> Option<&str> = if question.ends_with("what are your pronouns?")
        || question.contains("third-person forms")
    {
        |entry| {
            entry["detail"]
                .as_str()?
                .split_once("pronouns are ")
                .map(|(_, value)| value)
        }
    } else if question.ends_with("what is the oven reminder?") {
        |entry| {
            (entry["detail"] == "Check the oven.")
                .then(|| entry["label"].as_str())
                .flatten()
        }
    } else if question.ends_with("what did you save about @linuxct?")
        || question.ends_with("who is linuxct?")
    {
        |entry| {
            entry["label"]
                .as_str()?
                .ends_with("linuxct)")
                .then(|| entry["detail"].as_str())
                .flatten()
        }
    } else {
        return None;
    };
    let used = request["recalled_memories"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|entry| Some((entry["id"].as_str()?, extract(entry)?)));
    Some(match used {
        Some((id, value)) => format!("[[fosbo-memory-used:{id}]]\n{value}"),
        None => "I don't have that saved here.".into(),
    })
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

#[tokio::test]
async fn natural_memory_recall_retells_only_the_current_chat_inventory() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, other, topic) = (-430, -431, 14);
    bot.state.set_nickname(chat, "Chafa")?;
    bot.state.remember_note(chat, "The printer is haunted.")?;
    bot.state
        .remember_note(other, "The other chat collects rubber ducks.")?;
    bot.profiles
        .remember_local(chat, 7, "I keep a spare key in the red toolbox.")?;
    bot.handle(update(
        1,
        message(1, chat, 7, "Chafa, remember @linuxct is the square man"),
    ))
    .await?;
    let mut reminder = message(
        2,
        chat,
        7,
        "Fosbo, remind me to check the oven in a few minutes",
    );
    reminder["date"] = json!(timestamp("2027-09-25T18:15:00Z"));
    bot.handle(update(2, reminder)).await?;
    let mut save = message(3, chat, 7, "Fosbo, save this");
    save["reply_to_message"] =
        json!({"message_id":50, "sticker":{"file_id":"inventory-file-secret"}});
    bot.handle(update(3, save)).await?;

    bot.handle(topic_update(
        4,
        chat,
        8,
        topic,
        "Fosbo, what are your memories?",
    ))
    .await?;
    let (sent, reply) = last_send(&peer);
    assert_eq!(reply["message_thread_id"], topic);
    let text = reply["text"].as_str().unwrap();
    for line in [
        "The memory drawer creaked open.",
        "name — Nickname (Chafa): I answer to that in this corner of the internet.",
        "m1 — Note: The printer's haunting is still on the books.",
        "m3 — Member fact (@linuxct): Our resident square man remains in the geometry files.",
        "m4 — Reminder (2027-09-25 18:18:00 +00:00 UTC): I've penciled in an oven inspection.",
        "m5 — Replay: A sticker awaits its dramatic comeback.",
    ] {
        assert!(text.contains(line), "missing {line:?} from {text:?}");
    }
    let mut follow = message(5, chat, 8, "Show me what's saved");
    follow["reply_to_message"] = json!({"message_id":sent, "from":{"id":88,"is_bot":true}});
    bot.handle(update(5, follow)).await?;
    let fallback = last_send(&peer).1;
    let fallback = fallback["text"].as_str().unwrap();
    assert!(fallback.contains("m3 — Member fact (@linuxct): is the square man"));
    assert!(fallback.contains("m5 — Replay: Sticker"));
    assert!(!fallback.contains("m999"));

    bot.handle(update(
        6,
        message(6, other, 7, "Fosbo, ¿qué tienes guardado?"),
    ))
    .await?;
    let reply = last_send(&peer).1;
    let reply = reply["text"].as_str().unwrap();
    assert!(reply.contains("patitos de goma"));
    assert!(!reply.contains("square man"));
    let inventories: Vec<Value> = peer
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.method == "completion")
        .filter_map(|call| {
            let body = call.json();
            let input: Value =
                serde_json::from_str(body["messages"].as_array()?.last()?["content"].as_str()?)
                    .ok()?;
            input["memory_inventory"].is_array().then_some(input)
        })
        .collect();
    let [same_chat, _, other_chat] = inventories.as_slice() else {
        panic!("expected three inventory requests");
    };
    let same_chat = same_chat.to_string();
    for secret in ["red toolbox", "rubber ducks", "inventory-file-secret"] {
        assert!(!same_chat.contains(secret));
    }
    assert!(!other_chat.to_string().contains("@linuxct"));

    bot.state.set_mode(chat, Mode::Conversation, false)?;
    bot.handle(update(
        7,
        message(7, chat, 8, "Chafa, what do you remember?"),
    ))
    .await?;
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .starts_with("Chat context is off.")
    );
    bot.handle(update(8, message(8, chat, 8, "/memory items")))
        .await?;
    assert!(last_send(&peer).1["text"].as_str().unwrap().starts_with(
        "Saved memories in this chat (page 1):\nname — Nickname (Chafa)\nm5 — Replay: Sticker"
    ));

    bot.state.set_mode(chat, Mode::Conversation, true)?;
    for number in 0..8 {
        let saved = json!({"kind":"text", "text":format!("Saved line {number}")});
        bot.state
            .save_item(chat, None, Kind::Replay, &saved.to_string(), None)?;
    }
    bot.handle(update(
        9,
        message(9, chat, 8, "Fosbo, list your saved memories"),
    ))
    .await?;
    let page = last_send(&peer).1;
    let page = page["text"].as_str().unwrap();
    assert!(page.contains("m4 — Reminder"));
    assert!(!page.contains("m3 — Member fact"));
    assert!(page.ends_with("More saved items: /memory items 2"));
    Ok(())
}

#[tokio::test]
async fn forgetting_unified_memories_changes_the_next_recall() -> Result<()> {
    let (mut bot, peer) = setup_with_ai(true).await?;
    let db = Database(std::env::temp_dir().join(format!(
        "fosbo-forget-{:016x}.sqlite3",
        rand::random::<u64>()
    )));
    let (chat, other) = (-440, -441);
    {
        let legacy = rusqlite::Connection::open(&db.0)?;
        legacy.execute_batch(
            "CREATE TABLE chat_memory (
                chat_id INTEGER NOT NULL, slot INTEGER NOT NULL, text TEXT NOT NULL,
                PRIMARY KEY (chat_id, slot)
            ) STRICT, WITHOUT ROWID;
            INSERT INTO chat_memory VALUES
                (-440, 1, 'Game night is on Thursday.'),
                (-441, 1, 'The other chat collects rubber ducks.');",
        )?;
    }
    Arc::get_mut(&mut bot).unwrap().state = State::open(&db.0)?;
    let legacy_note = bot.state.memory(chat)?.notes[0].0;
    bot.handle(update(
        1,
        message(1, chat, 7, "Fosbo, save this: The rehearsal is at six."),
    ))
    .await?;
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .contains("Memory m3.")
    );
    let mut remind = message(
        2,
        chat,
        7,
        "Fosbo, remind me to check the oven in a few minutes",
    );
    remind["date"] = json!(timestamp("2027-09-25T18:15:00Z"));
    bot.handle(update(2, remind)).await?;
    bot.handle(update(3, message(3, other, 8, "foscbot forget note m3")))
        .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "That memory isn't saved in this chat. Use /memory to check."
    );

    bot.handle(update(
        4,
        message(4, chat, 8, "fosbo what are your memories?"),
    ))
    .await?;
    let (listing, before) = last_send(&peer);
    let before = before["text"].as_str().unwrap();
    assert!(before.contains("Game night is on Thursday"));
    assert!(before.contains("m3 — Replay"));

    let mut deletion = message(5, chat, 8, "foscbot forget note m3");
    deletion["reply_to_message"] =
        json!({"message_id": listing, "from": {"id": 88, "is_bot": true}});
    bot.handle(update(5, deletion)).await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted memory m3 in this chat."
    );
    bot.handle(update(6, message(6, chat, 8, "foscbot forget note 1")))
        .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        format!("Deleted memory m{legacy_note} in this chat.")
    );

    bot.handle(update(
        7,
        message(7, chat, 7, "/memory remember The printer is haunted."),
    ))
    .await?;
    let (receipt, _) = last_send(&peer);
    for (id, text) in [
        (8, "Fosbo, don't delete the printer note"),
        (9, "Fosbo, get rid of the saved birthday"),
        (10, "Fosbo, drop note m99 from the list"),
    ] {
        bot.handle(update(id, message(id, chat, 8, text))).await?;
        assert!(
            bot.state
                .memory(chat)?
                .notes
                .iter()
                .any(|(_, detail)| detail == "The printer is haunted.")
        );
    }
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .starts_with("I couldn't identify")
    );

    let mut reply = message(11, chat, 8, "Take that off the list, please");
    reply["reply_to_message"] = json!({"message_id": receipt, "from": {"id": 88, "is_bot": true}});
    bot.handle(update(11, reply)).await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted memory m5 in this chat."
    );
    bot.handle(update(
        12,
        message(12, chat, 8, "Fosbo, I don't need the oven reminder anymore"),
    ))
    .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted memory m4 in this chat."
    );
    assert!(bot.state.next_reminder()?.is_none());
    bot.handle(update(
        13,
        message(13, chat, 8, "Fosbo, what are your memories?"),
    ))
    .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "My memory drawer for this chat is empty."
    );
    bot.handle(update(14, message(14, other, 8, "/memory")))
        .await?;
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .contains("The other chat collects rubber ducks.")
    );
    Ok(())
}

#[tokio::test]
async fn targeted_questions_recall_saved_text_outside_recent_history_only_in_that_chat()
-> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, other) = (-440, -441);
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }
    bot.handle(update(
        1,
        message(1, chat, 7, "Foscbot say your pronouns are L/MAO"),
    ))
    .await?;
    let (said_id, said) = last_send(&peer);
    assert_eq!(said["text"], "your pronouns are L/MAO");
    let mut remember = message(2, chat, 7, "Foscbot, remember this");
    remember["reply_to_message"] =
        json!({"message_id": said_id, "text": said["text"], "from": {"id": 88, "is_bot": true}});
    bot.handle(update(2, remember)).await?;
    bot.handle(update(
        3,
        message(3, other, 8, "Fosbo, save this: Your pronouns are ze/zir"),
    ))
    .await?;
    bot.handle(update(4, message(4, chat, 7, "/reset"))).await?;
    bot.handle(topic_update(
        5,
        chat,
        8,
        41,
        "Fosbo, which third-person forms fit you?",
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "L/MAO");

    // Newer unrelated entries push the saved line off the first inventory page.
    for number in 0..12 {
        let payload = json!({"kind": "attachment", "media": "photo", "file_id": format!("archive-file-{number}"), "caption": null});
        bot.state
            .save_item(chat, None, Kind::Replay, &payload.to_string(), None)?;
    }
    let mut reminder = message(
        6,
        chat,
        7,
        "Fosbo, remind me to check the oven in a few minutes",
    );
    reminder["date"] = json!(timestamp("2027-09-25T18:15:00Z"));
    bot.handle(update(6, reminder)).await?;
    bot.handle(update(
        7,
        message(7, chat, 7, "Fosbo, remember @linuxct is the square man"),
    ))
    .await?;
    bot.handle(update(
        8,
        message(8, chat, 8, "Fosbo, what is the oven reminder?"),
    ))
    .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Reminder (2027-09-25 18:18:00 +00:00 UTC)"
    );
    bot.handle(update(
        9,
        message(9, chat, 8, "Fosbo, what did you save about @linuxct?"),
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "is the square man");

    let mut question = message(10, chat, 9, "What are your pronouns?");
    question["reply_to_message"] =
        json!({"message_id": said_id, "from": {"id": 88, "is_bot": true}});
    bot.handle(update(10, question)).await?;
    let (answer_id, answer) = last_send(&peer);
    assert_eq!(answer["text"], "L/MAO");
    bot.handle(update(
        11,
        message(11, other, 9, "Fosbo, what are your pronouns?"),
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "ze/zir");
    bot.handle(update(
        12,
        message(12, chat, 9, "/ask what are your pronouns?"),
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    bot.state.set_mode(chat, Mode::Conversation, false)?;
    bot.handle(update(
        13,
        message(13, chat, 9, "Fosbo, what are your pronouns?"),
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    bot.state.set_mode(chat, Mode::Conversation, true)?;
    bot.handle(update(14, forgetting(14, chat, chat, answer_id)))
        .await?;
    assert_eq!(
        last_send(&peer).1["text"],
        "Deleted that memory in this chat."
    );
    bot.handle(update(
        15,
        message(15, chat, 9, "Fosbo, what are your pronouns?"),
    ))
    .await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    for call in peer
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| call.method == "completion")
    {
        assert!(
            !call.json()["messages"]
                .to_string()
                .contains("archive-file-")
        );
    }
    Ok(())
}

#[tokio::test]
async fn member_questions_resolve_the_speaker_or_telegram_reply_author() -> Result<()> {
    let (bot, peer) = setup_with_ai(true).await?;
    let (chat, other) = (-450, -451);
    for chat in [chat, other] {
        bot.state.set_mode(chat, Mode::Ambient, false)?;
    }
    let linuxct = json!({"id":770001, "username":"LINUXCT", "first_name":"linuxct"});
    let original = json!({"id":770002, "username":"permafrost", "first_name":"Iris"});
    let renamed = json!({"id":770002, "username":"sunbeam", "first_name":"Iris"});
    let reused = json!({"id":770003, "username":"permafrost", "first_name":"Jade"});
    let ines = json!({"id":770004, "first_name":"Inés"});
    let legacy = json!({"subject":"linuxct", "fact":"is the squareman"});
    bot.state
        .save_item(chat, None, Kind::Fact, &legacy.to_string(), None)?;
    bot.state
        .remember_note(chat, "Inés keeps the copper ledger.")?;
    bot.profiles
        .remember_local(chat, 770001, "I keep a spare key in the orange toolbox.")?;

    let who = |id, chat, user: &Value, text| {
        let mut m = message(id, chat, 7, text);
        m["from"] = user.clone();
        m
    };
    let reply = |chat, user: &Value| json!({"message_id":50, "chat":{"id":chat,"type":"supergroup"}, "from":user});
    let mut save = who(
        1,
        chat,
        &linuxct,
        "Fosbo, remember that this person runs the radio",
    );
    save["reply_to_message"] = reply(chat, &original);
    bot.handle(update(1, save)).await?;
    assert!(
        last_send(&peer).1["text"]
            .as_str()
            .unwrap()
            .contains("@permafrost — runs the radio")
    );
    bot.handle(update(2, message(2, chat, 8, "/reset"))).await?;

    let mut ask_self = who(3, chat, &linuxct, "Fosbo, who am I");
    ask_self["reply_to_message"] = reply(chat, &renamed);
    bot.handle(update(3, ask_self)).await?;
    assert_eq!(last_send(&peer).1["text"], "is the squareman");

    let mut ask_quote = who(4, chat, &renamed, "Fosbo, tell me about them");
    ask_quote["reply_to_message"] = reply(chat, &linuxct);
    bot.handle(update(4, ask_quote)).await?;
    assert_eq!(last_send(&peer).1["text"], "is the squareman");
    let target_prompt = peer
        .calls
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|call| call.method == "completion")
        .unwrap()
        .json();
    assert!(
        !target_prompt["messages"]
            .to_string()
            .contains("orange toolbox")
    );

    let mut ask_named = who(5, chat, &ines, "Fosbo, who is linuxct?");
    ask_named["reply_to_message"] = reply(chat, &renamed);
    bot.handle(update(5, ask_named)).await?;
    assert_eq!(last_send(&peer).1["text"], "is the squareman");
    bot.handle(update(6, who(6, chat, &ines, "Fosbo, ¿quién soy?")))
        .await?;
    assert_eq!(last_send(&peer).1["text"], "Inés keeps the copper ledger.");

    let mut via_topic_quote = who(7, chat, &linuxct, "Fosbo, who is this?");
    via_topic_quote["external_reply"] = json!({"message_id":51,"chat":{"id":chat,"type":"supergroup"},"origin":{"type":"user","sender_user":renamed}});
    bot.handle(update(7, via_topic_quote)).await?;
    assert_eq!(last_send(&peer).1["text"], "runs the radio");

    let mut reused_handle = who(8, chat, &linuxct, "Fosbo, who is this?");
    reused_handle["reply_to_message"] = reply(chat, &reused);
    bot.handle(update(8, reused_handle)).await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    let mut cross_chat = who(9, other, &linuxct, "Fosbo, who is this?");
    cross_chat["reply_to_message"] = reply(chat, &renamed);
    bot.handle(update(9, cross_chat)).await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    bot.handle(update(10, who(10, other, &linuxct, "Fosbo, who am I")))
        .await?;
    assert_eq!(last_send(&peer).1["text"], "I don't have that saved here.");
    assert!(
        peer.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call.method == "completion")
            .all(|call| {
                let messages = call.json()["messages"].to_string();
                !messages.contains("770002") && !messages.contains("subject_id")
            })
    );
    Ok(())
}
