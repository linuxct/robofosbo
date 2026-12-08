use std::{path::Path, sync::Mutex, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, params,
    types::{FromSql, FromSqlError, FromSqlResult, ValueRef},
};
use tokio::sync::Notify;

pub(crate) mod memory;

#[derive(Clone, Copy)]
pub(crate) enum Setting {
    Quiet,
    Yapping,
    Ipad,
    WorksOnMyMachine,
    ShoutGif,
}

impl Setting {
    fn name(self) -> &'static str {
        match self {
            Self::Quiet => "quiet",
            Self::Yapping => "yapping",
            Self::Ipad => "ipad",
            Self::WorksOnMyMachine => "works_on_my_machine",
            Self::ShoutGif => "shout_gif",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Conversation,
    Banter,
    Proactive,
    Unhinged,
    Ambient,
    Phantoms,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Conversation => "quiet_conversation",
            Self::Banter => "quiet_banter",
            Self::Proactive => "proactive_ai",
            Self::Unhinged => "unhinged",
            Self::Ambient => "quiet_ambient",
            Self::Phantoms => "phantoms",
        }
    }

    fn on_by_default(self) -> bool {
        matches!(self, Self::Ambient | Self::Banter | Self::Conversation)
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub(crate) enum Corruption {
    Off,
    Glitch,
    Gremlin,
    Villain,
}

impl Corruption {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "off" => Some(Self::Off),
            "glitch" => Some(Self::Glitch),
            "gremlin" => Some(Self::Gremlin),
            "villain" => Some(Self::Villain),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Glitch => "glitch",
            Self::Gremlin => "gremlin",
            Self::Villain => "villain",
        }
    }

    pub(crate) fn instruction(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Glitch => Some(
                "Sound like a glitched terminal: dry diagnostic humor and occasional fake error messages.",
            ),
            Self::Gremlin => Some(
                "Sound like a chaotic open-source gremlin with a love of technical in-jokes and absurd metaphors.",
            ),
            Self::Villain => Some(
                "For non-literal replies, speak as a melodramatic cartoon villain. Give your answer \
                 a mock-grandiose proclamation, an absurd petty scheme, or a theatrical flourish. \
                 Keep it funny, not a real threat. Do not alter text the user asked you to repeat exactly.",
            ),
        }
    }
}

impl FromSql for Corruption {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::parse(value.as_str()?).ok_or(FromSqlError::InvalidType)
    }
}

#[derive(Clone, Eq, PartialEq, Debug)]
pub(crate) struct LoopWord(Box<str>);

impl LoopWord {
    const MAX_BYTES: usize = 32;

    pub(crate) fn from_chant(text: &str) -> Option<Self> {
        let mut tokens = text
            .split_whitespace()
            .map(|token| token.trim_matches(['!', '.']));
        let first = tokens.next()?;
        let word = Self::normalized(first)?;
        let matches = |token: &str| word.as_str().eq_ignore_ascii_case(token);
        if matches(tokens.next()?) && matches(tokens.next()?) && tokens.all(matches) {
            Some(word)
        } else {
            None
        }
    }

    fn normalized(token: &str) -> Option<Self> {
        if token.is_empty() || token.len() > Self::MAX_BYTES {
            return None;
        }
        Some(Self(token.to_lowercase().into_boxed_str()))
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromSql for LoopWord {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Self::normalized(value.as_str()?).ok_or(FromSqlError::InvalidType)
    }
}

pub(crate) const MAX_CHAT_NOTES: i64 = 12;
pub(crate) const MAX_NOTE_BYTES: usize = 240;

#[derive(Default)]
pub(crate) struct ChatMemory {
    pub(crate) nickname: Option<String>,
    pub(crate) notes: Vec<(i64, String)>,
}

pub(crate) struct State(Mutex<Connection>, Notify);

impl State {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path).context("open bot state database")?;
        db.busy_timeout(Duration::ZERO)?;
        // The memory schema upgrade swaps a referenced table without cascading to its rows.
        db.pragma_update(None, "foreign_keys", false)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_timers (
            chat_id INTEGER NOT NULL,
            setting TEXT NOT NULL,
            until INTEGER NOT NULL,
            PRIMARY KEY (chat_id, setting)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS chat_modes (
            chat_id INTEGER NOT NULL,
            mode TEXT NOT NULL,
            PRIMARY KEY (chat_id, mode)
        ) STRICT;
        CREATE TABLE IF NOT EXISTS chat_persona (
            chat_id INTEGER PRIMARY KEY,
            persona TEXT NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS chat_loop (
            chat_id INTEGER PRIMARY KEY,
            word TEXT NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS chat_corruption (
            chat_id INTEGER NOT NULL,
            user_id INTEGER NOT NULL,
            style TEXT NOT NULL CHECK (style IN ('glitch', 'gremlin', 'villain')),
            until INTEGER NOT NULL,
            PRIMARY KEY (chat_id, user_id)
        ) STRICT, WITHOUT ROWID;
        DROP TABLE IF EXISTS image_subscriptions;
        CREATE INDEX IF NOT EXISTS corruption_expiry ON chat_corruption (until);
        DELETE FROM chat_modes WHERE mode IN ('conversation', 'chat_banter');
        DELETE FROM chat_timers WHERE until <= unixepoch();
        DELETE FROM chat_corruption WHERE until > 0 AND until <= unixepoch();",
        )?;
        memory::create_tables(&tx)?;
        tx.commit()?;
        db.pragma_update(None, "foreign_keys", true)?;
        Ok(Self(Mutex::new(db), Notify::new()))
    }

    pub(crate) fn active(&self, chat: i64, setting: Setting, now: i64) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM chat_timers
            WHERE chat_id = ?1 AND setting = ?2 AND until > ?3)",
            )?
            .query_row(params![chat, setting.name(), now], |row| row.get(0))?)
    }

    pub(crate) fn set(&self, chat: i64, setting: Setting, until: i64) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO chat_timers VALUES (?1, ?2, ?3)
            ON CONFLICT(chat_id, setting) DO UPDATE SET until = excluded.until",
        )?
        .execute(params![chat, setting.name(), until])?;
        Ok(())
    }

    pub(crate) fn clear(&self, chat: i64, setting: Setting, now: i64) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "DELETE FROM chat_timers WHERE chat_id = ?1 AND setting = ?2 AND until > ?3",
            )?
            .execute(params![chat, setting.name(), now])?
            != 0)
    }

    pub(crate) fn enabled(&self, chat: i64, mode: Mode) -> Result<bool> {
        let db = self.0.lock().unwrap();
        let configured: bool = db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM chat_modes WHERE chat_id = ?1 AND mode = ?2)",
            )?
            .query_row(params![chat, mode.name()], |row| row.get(0))?;
        Ok(configured != mode.on_by_default())
    }

    pub(crate) fn persona(&self, chat: i64) -> Result<Option<String>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached("SELECT persona FROM chat_persona WHERE chat_id = ?1")?
            .query_row([chat], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn set_mode(&self, chat: i64, mode: Mode, enabled: bool) -> Result<()> {
        let db = self.0.lock().unwrap();
        let sql = if enabled != mode.on_by_default() {
            "INSERT INTO chat_modes VALUES (?1, ?2) ON CONFLICT DO NOTHING"
        } else {
            "DELETE FROM chat_modes WHERE chat_id = ?1 AND mode = ?2"
        };
        db.prepare_cached(sql)?
            .execute(params![chat, mode.name()])?;
        Ok(())
    }

    pub(crate) fn set_persona(&self, chat: i64, persona: &str) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO chat_persona VALUES (?1, ?2)
            ON CONFLICT(chat_id) DO UPDATE SET persona = excluded.persona",
        )?
        .execute(params![chat, persona])?;
        Ok(())
    }

    pub(crate) fn memory(&self, chat: i64) -> Result<ChatMemory> {
        let db = self.0.lock().unwrap();
        let notes = db
            .prepare_cached(
                "SELECT id, payload FROM memory_items
                WHERE chat_id = ?1 AND kind = 'note' ORDER BY id DESC LIMIT ?2",
            )?
            .query_map(params![chat, MAX_CHAT_NOTES], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ChatMemory {
            nickname: Self::read_nickname(&db, chat)?,
            notes,
        })
    }

    pub(crate) fn nickname(&self, chat: i64) -> Result<Option<String>> {
        Self::read_nickname(&self.0.lock().unwrap(), chat)
    }

    fn read_nickname(db: &Connection, chat: i64) -> Result<Option<String>> {
        Ok(db
            .prepare_cached("SELECT nickname FROM chat_nicknames WHERE chat_id = ?1")?
            .query_row([chat], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn nickname_matches(&self, chat: i64, candidate: &str) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM chat_nicknames
                WHERE chat_id = ?1 AND nickname = ?2 COLLATE NOCASE)",
            )?
            .query_row(params![chat, candidate], |row| row.get(0))?)
    }

    pub(crate) fn set_nickname(&self, chat: i64, nickname: &str) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO chat_nicknames (chat_id, nickname) VALUES (?1, ?2)
            ON CONFLICT(chat_id) DO UPDATE SET nickname = excluded.nickname",
        )?
        .execute(params![chat, nickname])?;
        Ok(())
    }

    pub(crate) fn forget_nickname(&self, chat: i64, expected: Option<&str>) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "DELETE FROM chat_nicknames WHERE chat_id = ?1 AND (?2 IS NULL OR nickname = ?2)",
            )?
            .execute(params![chat, expected])?
            != 0)
    }

    pub(crate) fn loop_word(&self, chat: i64) -> Result<Option<LoopWord>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached("SELECT word FROM chat_loop WHERE chat_id = ?1")?
            .query_row([chat], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn activate_loop(&self, chat: i64, word: LoopWord) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO chat_loop (chat_id, word) VALUES (?1, ?2)
            ON CONFLICT (chat_id) DO NOTHING",
        )?
        .execute(params![chat, word.as_str()])?;
        Ok(())
    }

    pub(crate) fn reset_loop(&self, chat: i64) -> Result<bool> {
        Self::delete_loop(&self.0.lock().unwrap(), chat)
    }

    fn delete_loop(db: &Connection, chat: i64) -> Result<bool> {
        Ok(db
            .prepare_cached("DELETE FROM chat_loop WHERE chat_id = ?1")?
            .execute([chat])?
            != 0)
    }

    pub(crate) fn reset_ai(&self, chat: i64) -> Result<()> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute("DELETE FROM chat_persona WHERE chat_id = ?1", [chat])?;
        tx.execute("DELETE FROM chat_corruption WHERE chat_id = ?1", [chat])?;
        Self::delete_loop(&tx, chat)?;
        tx.execute(
            "DELETE FROM chat_modes WHERE chat_id = ?1 AND mode IN (?2, ?3)",
            params![chat, Mode::Unhinged.name(), Mode::Banter.name()],
        )?;
        memory::reset(&tx, chat)?;
        tx.commit()?;
        self.1.notify_one();
        Ok(())
    }

    pub(crate) fn corruption(&self, chat: i64, user: i64, now: i64) -> Result<Corruption> {
        let db = self.0.lock().unwrap();
        let style = db
            .prepare_cached(
                "SELECT CASE WHEN until = 0 THEN 'off' ELSE style END
                FROM chat_corruption WHERE chat_id = ?1 AND user_id = ?2 AND (until = 0 OR until > ?3)",
            )?
            .query_row(params![chat, user, now], |row| row.get(0))
            .optional()?;
        Ok(style.unwrap_or(Corruption::Villain))
    }

    pub(crate) fn set_corruption(
        &self,
        chat: i64,
        user: i64,
        style: Corruption,
        now: i64,
    ) -> Result<()> {
        let db = self.0.lock().unwrap();
        if style == Corruption::Villain {
            db.prepare_cached("DELETE FROM chat_corruption WHERE chat_id = ?1 AND user_id = ?2")?
                .execute(params![chat, user])?;
            return Ok(());
        }

        // A zero deadline stores a durable opt-out without changing the existing style constraint.
        let (stored_style, until) = if style == Corruption::Off {
            (Corruption::Villain, 0)
        } else {
            (style, now + 3600)
        };
        db.prepare_cached("DELETE FROM chat_corruption WHERE until > 0 AND until <= ?1")?
            .execute([now])?;
        db.prepare_cached(
            "INSERT INTO chat_corruption VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chat_id, user_id) DO UPDATE SET style = excluded.style, until = excluded.until",
        )?
        .execute(params![chat, user, stored_style.name(), until])?;
        Ok(())
    }

    pub(crate) fn migrate(&self, old: i64, new: i64) -> Result<()> {
        if old == new {
            return Ok(());
        }
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "INSERT INTO chat_timers
            SELECT ?1, setting, until FROM chat_timers WHERE chat_id = ?2
            ON CONFLICT(chat_id, setting) DO UPDATE SET until = max(until, excluded.until)",
            params![new, old],
        )?;
        tx.execute("DELETE FROM chat_timers WHERE chat_id = ?1", [old])?;
        tx.execute(
            "INSERT INTO chat_modes SELECT ?1, mode FROM chat_modes WHERE chat_id = ?2
            ON CONFLICT DO NOTHING",
            params![new, old],
        )?;
        tx.execute("DELETE FROM chat_modes WHERE chat_id = ?1", [old])?;
        tx.execute(
            "INSERT INTO chat_persona SELECT ?1, persona FROM chat_persona WHERE chat_id = ?2
            ON CONFLICT DO NOTHING",
            params![new, old],
        )?;
        tx.execute("DELETE FROM chat_persona WHERE chat_id = ?1", [old])?;
        tx.execute(
            "INSERT INTO chat_loop (chat_id, word)
            SELECT ?1, word FROM chat_loop WHERE chat_id = ?2
            ON CONFLICT (chat_id) DO NOTHING",
            params![new, old],
        )?;
        Self::delete_loop(&tx, old)?;
        tx.execute(
            "INSERT INTO chat_corruption
             SELECT ?1, user_id, style, until FROM chat_corruption WHERE chat_id = ?2
             ON CONFLICT (chat_id, user_id) DO UPDATE SET style = excluded.style, until = excluded.until
             WHERE chat_corruption.until != 0 AND (excluded.until = 0 OR excluded.until > chat_corruption.until)",
            params![new, old],
        )?;
        tx.execute("DELETE FROM chat_corruption WHERE chat_id = ?1", [old])?;
        memory::migrate(&tx, old, new)?;
        tx.commit()?;
        self.1.notify_one();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDb(std::path::PathBuf);

    impl TestDb {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "foscbot-state-{:032x}.sqlite",
                rand::random::<u128>()
            )))
        }
    }

    impl Drop for TestDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn timers_are_chat_scoped_expire_at_deadline_and_follow_upgrades() -> Result<()> {
        let state = State::open(Path::new(":memory:"))?;
        let quiet = Setting::Quiet;
        state.set(-42, quiet, 60)?;
        state.set(-10042, quiet, 80)?;
        state.migrate(-42, -10042)?;
        state.migrate(-42, -10042)?;
        assert!(!state.active(-42, quiet, 0)?);
        assert!(!state.active(-10042, Setting::Ipad, 0)?);
        assert!(state.active(-10042, quiet, 79)?);
        assert!(!state.active(-10042, quiet, 80)?);
        assert!(state.clear(-10042, quiet, 79)?);
        assert!(!state.active(-10042, quiet, 79)?);
        Ok(())
    }

    #[test]
    fn ai_policy_defaults_and_chat_opt_outs_survive_reopen_and_upgrade() -> Result<()> {
        let db = TestDb::new();
        {
            let state = State::open(&db.0)?;
            assert!(state.enabled(-1, Mode::Conversation)?);
            assert!(state.enabled(-1, Mode::Banter)?);
            assert!(!state.enabled(-1, Mode::Proactive)?);
            assert_eq!(state.corruption(-1, 7, 100)?, Corruption::Villain);
            state.set_mode(-1, Mode::Conversation, false)?;
            state.set_mode(-1, Mode::Banter, false)?;
            state.set_mode(-1, Mode::Unhinged, true)?;
            state.set_persona(-1, "In character")?;
            state.set_corruption(-1, 7, Corruption::Off, 100)?;
            state
                .0
                .lock()
                .unwrap()
                .execute("INSERT INTO chat_modes VALUES (-3, 'chat_banter')", [])?;
        }
        let state = State::open(&db.0)?;
        assert!(!state.enabled(-1, Mode::Banter)?);
        assert!(state.enabled(-2, Mode::Conversation)?);
        assert!(state.enabled(-2, Mode::Banter)?);
        assert!(state.enabled(-3, Mode::Banter)?);
        assert_eq!(state.corruption(-1, 7, 10_000)?, Corruption::Off);
        assert_eq!(state.corruption(-1, 8, 100)?, Corruption::Villain);
        assert_eq!(state.corruption(-2, 7, 100)?, Corruption::Villain);
        state.set_corruption(-2, 7, Corruption::Gremlin, 101)?;
        state.set_corruption(-1, 8, Corruption::Glitch, 100)?;
        state.set_corruption(-2, 8, Corruption::Gremlin, 99)?;
        state.set_corruption(-1, 9, Corruption::Gremlin, 101)?;
        state.set_corruption(-2, 9, Corruption::Off, 100)?;

        state.migrate(-1, -2)?;
        assert!(state.enabled(-1, Mode::Conversation)?);
        assert!(!state.enabled(-2, Mode::Conversation)?);
        assert!(state.enabled(-2, Mode::Unhinged)?);
        assert!(state.enabled(-1, Mode::Banter)?);
        assert!(!state.enabled(-2, Mode::Banter)?);
        assert_eq!(state.persona(-2)?.as_deref(), Some("In character"));
        assert_eq!(state.corruption(-1, 7, 100)?, Corruption::Villain);
        assert_eq!(state.corruption(-2, 7, 10_000)?, Corruption::Off);
        assert_eq!(state.corruption(-2, 8, 3699)?, Corruption::Glitch);
        assert_eq!(state.corruption(-2, 8, 3700)?, Corruption::Villain);
        assert_eq!(state.corruption(-2, 9, 100)?, Corruption::Off);
        state.set_corruption(-2, 9, Corruption::Villain, 100)?;
        assert_eq!(state.corruption(-2, 9, 100)?, Corruption::Villain);
        state.set_mode(-2, Mode::Conversation, true)?;
        assert!(state.enabled(-2, Mode::Conversation)?);
        state.reset_ai(-2)?;
        assert!(!state.enabled(-2, Mode::Unhinged)?);
        assert!(state.enabled(-2, Mode::Banter)?);
        assert_eq!(state.corruption(-2, 7, 100)?, Corruption::Villain);
        assert_eq!(state.persona(-2)?, None);
        Ok(())
    }

    #[test]
    fn chant_accepts_only_repetitions_of_one_word() {
        assert_eq!(
            LoopWord::from_chant("  !KETTLE! kettle. .Kettle! kettle\n")
                .as_ref()
                .map(|word| word.as_str()),
            Some("kettle")
        );
        for invalid in [
            "kettle kettle",
            "kettle kettle teapot",
            "kettle kettle kettle here",
            "kettle kettle kettle !",
            "kettle kettle kettle?",
        ] {
            assert_eq!(LoopWord::from_chant(invalid), None, "{invalid:?}");
        }
        assert_eq!(
            LoopWord::from_chant("thermometer thermometer thermometer")
                .as_ref()
                .map(|word| word.as_str()),
            Some("thermometer")
        );
    }

    #[test]
    fn loops_survive_reopen_and_migration_until_reset() -> Result<()> {
        let db = TestDb::new();
        let first = LoopWord::from_chant("kettle kettle kettle").unwrap();
        let second = LoopWord::from_chant("teapot teapot teapot").unwrap();
        {
            let state = State::open(&db.0)?;
            state.activate_loop(-1, first.clone())?;
            state.activate_loop(-1, second.clone())?;
            state.activate_loop(-2, second.clone())?;
        }
        let state = State::open(&db.0)?;
        assert_eq!(state.loop_word(-1)?, Some(first.clone()));
        state.migrate(-1, -2)?;
        assert_eq!(state.loop_word(-1)?, None);
        assert_eq!(state.loop_word(-2)?, Some(second.clone()));
        state.migrate(-2, -3)?;
        assert_eq!(state.loop_word(-2)?, None);
        assert_eq!(state.loop_word(-3)?, Some(second.clone()));
        assert!(state.reset_loop(-3)?);
        assert!(!state.reset_loop(-3)?);
        state.activate_loop(-3, first)?;
        state.reset_ai(-3)?;
        assert_eq!(state.loop_word(-3)?, None);
        Ok(())
    }

    #[test]
    fn legacy_memory_upgrade_preserves_ids_deliveries_and_scoped_aliases() -> Result<()> {
        use memory::{Capture, Delivery, Kind};

        let path = TestDb::new();
        {
            let db = open_legacy_memory(&path)?;
            db.execute_batch(
                "INSERT INTO chat_memory VALUES
                    (-1, 0, 'Original'), (-1, 1, 'Old fact'), (-2, 1, 'Different chat');
                INSERT INTO memory_items VALUES
                    (5, -1, 12, 'reminder', '{}', 100, 140),
                    (6, -2, NULL, 'reminder', '{}', NULL, NULL),
                    (99, -1, NULL, 'fact', '{}', NULL, NULL);
                DELETE FROM memory_items WHERE id = 99;
                INSERT INTO memory_messages VALUES (-1, 50, 5), (-2, 50, 6);
                INSERT INTO memory_pending VALUES (-1, 12, 7, 51, 200);",
            )?;
        }

        let state = State::open(&path.0)?;
        assert!(state.nickname_matches(-1, "original")?);
        assert_eq!(state.nickname(-1)?.as_deref(), Some("Original"));
        let old_note = state.sample_item(-1, Kind::Note)?.unwrap();
        let other_note = state.sample_item(-2, Kind::Note)?.unwrap();
        assert!(old_note.id > 99 && other_note.id > 99);
        assert_eq!(old_note.legacy_slot, Some(1));
        assert_eq!(state.remember_note(-1, "Old fact")?, Some(old_note.id));
        assert_eq!(state.memory(-1)?.notes, [(old_note.id, "Old fact".into())]);
        assert_eq!(state.linked_memory_id(-1, 50)?, Some(5));
        assert_eq!(state.linked_memory_id(-2, 50)?, Some(6));
        assert_eq!(state.linked_memory_id(-3, 50)?, None);
        let reminder = state.next_reminder()?.unwrap();
        assert_eq!(
            (
                reminder.id,
                reminder.thread_id,
                reminder.due_at,
                reminder.ready_at
            ),
            (5, Some(12), Some(100), Some(140))
        );
        state.finish_reminder(
            &reminder,
            Delivery::Sent {
                message_id: 53,
                next_due: Some(300),
            },
        )?;
        assert_eq!(state.linked_memory_id(-1, 53)?, Some(5));
        assert_eq!(state.next_reminder()?.unwrap().ready_at, Some(300));
        assert!(matches!(
            state.capture_pending(-1, Some(12), 7, 52, 150, || Some("{}".into()))?,
            Capture::Saved(id) if id > old_note.id.max(other_note.id)
        ));

        assert_eq!(state.forget_legacy_note(-3, 1)?, None);
        assert_eq!(state.forget_legacy_note(-1, 1)?, Some(old_note.id));
        let new_note = state.remember_note(-1, "Replacement")?.unwrap();
        assert!(new_note > old_note.id);
        assert_eq!(state.forget_legacy_note(-1, 1)?, None);
        assert_eq!(
            state.sample_item(-1, Kind::Note)?.unwrap().legacy_slot,
            None
        );
        assert!(state.forget_item_by_reply(-1, 50)?);
        assert_eq!(state.linked_memory_id(-1, 53)?, None);
        assert_eq!(state.linked_memory_id(-2, 50)?, Some(6));
        state.set_nickname(-1, "Replacement nickname")?;
        assert!(!state.forget_nickname(-1, Some("Original"))?);
        assert!(state.forget_nickname(-1, Some("Replacement nickname"))?);
        drop(state);

        let state = State::open(&path.0)?;
        assert_eq!(state.nickname(-1)?, None);
        assert_eq!(state.memory(-1)?.notes, [(new_note, "Replacement".into())]);
        assert_eq!(state.forget_legacy_note(-1, 1)?, None);
        assert_eq!(state.forget_legacy_note(-2, 1)?, Some(other_note.id));
        assert_eq!(state.linked_memory_id(-1, 50)?, None);
        assert_eq!(state.linked_memory_id(-2, 50)?, Some(6));
        Ok(())
    }

    #[test]
    fn legacy_memory_upgrade_and_chat_merge_keep_distinct_notes_over_quota() -> Result<()> {
        use memory::{Kind, LIMIT};

        let path = TestDb::new();
        {
            let db = open_legacy_memory(&path)?;
            db.execute(
                "WITH RECURSIVE items(id) AS (
                    SELECT 1 UNION ALL SELECT id + 1 FROM items WHERE id < ?1
                )
                INSERT INTO memory_items (id, chat_id, kind, payload)
                SELECT id, -2, 'fact', '{}' FROM items",
                [LIMIT],
            )?;
            db.execute_batch(
                "INSERT INTO chat_memory VALUES
                    (-1, 0, 'Original'), (-1, 1, 'Displaced alias'), (-1, 2, 'Shared note'),
                    (-1, 3, 'Free alias'), (-2, 0, 'Destination'), (-2, 1, 'Destination note'),
                    (-2, 2, 'Shared note');",
            )?;
        }

        let state = State::open(&path.0)?;
        let note_id = |chat, text| -> Result<i64> {
            Ok(state
                .list_items(chat, 0, -1)?
                .into_iter()
                .find(|item| item.kind == Kind::Note && item.payload == text)
                .unwrap()
                .id)
        };
        let displaced = note_id(-1, "Displaced alias")?;
        let free = note_id(-1, "Free alias")?;
        let duplicate = note_id(-1, "Shared note")?;
        let destination = note_id(-2, "Destination note")?;
        let shared = note_id(-2, "Shared note")?;
        assert_eq!(state.remember_note(-2, "Shared note")?, Some(shared));
        assert_eq!(state.remember_note(-2, "Refused at quota")?, None);
        assert!(!state.forget_item(-2, displaced)?);

        state.migrate(-1, -2)?;
        assert!(state.list_items(-1, 0, -1)?.is_empty());
        assert_eq!(state.nickname(-1)?, None);
        assert_eq!(state.nickname(-2)?.as_deref(), Some("Destination"));
        assert_eq!(
            state
                .list_items(-2, 0, -1)?
                .into_iter()
                .filter(|item| item.kind == Kind::Note)
                .map(|item| (item.id, item.legacy_slot))
                .collect::<Vec<_>>(),
            [
                (free, Some(3)),
                (displaced, None),
                (shared, Some(2)),
                (destination, Some(1)),
            ]
        );
        assert!(!state.forget_item(-2, duplicate)?);
        assert_eq!(state.forget_legacy_note(-2, 1)?, Some(destination));
        assert_eq!(state.forget_legacy_note(-2, 3)?, Some(free));
        assert!(state.forget_item(-2, displaced)?);
        assert_eq!(state.remember_note(-2, "Still over quota")?, None);
        state.reset_ai(-2)?;
        assert_eq!(state.nickname(-2)?, None);
        assert!(state.list_items(-2, 0, -1)?.is_empty());
        Ok(())
    }

    fn open_legacy_memory(path: &TestDb) -> Result<Connection> {
        let db = Connection::open(&path.0)?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
            CREATE TABLE chat_memory (
                chat_id INTEGER NOT NULL,
                slot INTEGER NOT NULL CHECK (slot BETWEEN 0 AND 12),
                text TEXT NOT NULL CHECK (slot = 0 OR octet_length(text) <= 240),
                PRIMARY KEY (chat_id, slot)
            ) STRICT, WITHOUT ROWID;
            CREATE TABLE memory_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                chat_id INTEGER NOT NULL,
                thread_id INTEGER,
                kind TEXT NOT NULL CHECK (kind IN ('reminder', 'fact', 'replay')),
                payload TEXT NOT NULL,
                due_at INTEGER,
                ready_at INTEGER,
                UNIQUE (chat_id, id),
                CHECK (ready_at IS NULL OR due_at IS NOT NULL),
                CHECK (kind = 'reminder' OR (due_at IS NULL AND ready_at IS NULL))
            ) STRICT;
            CREATE INDEX memory_ready ON memory_items (ready_at, id)
                WHERE kind = 'reminder' AND ready_at IS NOT NULL;
            CREATE TABLE memory_messages (
                chat_id INTEGER NOT NULL,
                message_id INTEGER NOT NULL,
                item_id INTEGER NOT NULL,
                PRIMARY KEY (chat_id, message_id),
                FOREIGN KEY (chat_id, item_id) REFERENCES memory_items (chat_id, id) ON DELETE CASCADE
            ) STRICT, WITHOUT ROWID;
            CREATE INDEX memory_messages_item ON memory_messages (chat_id, item_id);
            CREATE TABLE memory_pending (
                chat_id INTEGER NOT NULL,
                thread_id INTEGER,
                user_id INTEGER NOT NULL,
                after_id INTEGER NOT NULL,
                expires_at INTEGER NOT NULL
            ) STRICT;
            CREATE UNIQUE INDEX memory_pending_scope
                ON memory_pending (chat_id, user_id, thread_id IS NOT NULL, coalesce(thread_id, 0));
            CREATE INDEX memory_pending_expiry ON memory_pending (expires_at);",
        )?;
        Ok(db)
    }
}
