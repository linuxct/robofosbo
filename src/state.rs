use std::{path::Path, sync::Mutex, time::Duration};

use anyhow::{Context, Result};
use rusqlite::{
    Connection, OptionalExtension, params,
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
        let db = Connection::open(path).context("open bot state database")?;
        db.busy_timeout(Duration::ZERO)?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.execute_batch(&format!(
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
        CREATE TABLE IF NOT EXISTS chat_memory (
            chat_id INTEGER NOT NULL,
            slot INTEGER NOT NULL CHECK (slot BETWEEN 0 AND {MAX_CHAT_NOTES}),
            text TEXT NOT NULL CHECK (slot = 0 OR octet_length(text) <= {MAX_NOTE_BYTES}),
            PRIMARY KEY (chat_id, slot)
        ) STRICT, WITHOUT ROWID;
        DROP TABLE IF EXISTS image_subscriptions;
        CREATE INDEX IF NOT EXISTS corruption_expiry ON chat_corruption (until);
        DELETE FROM chat_modes WHERE mode IN ('conversation', 'chat_banter');
        DELETE FROM chat_timers WHERE until <= unixepoch();
        DELETE FROM chat_corruption WHERE until > 0 AND until <= unixepoch();"
        ))?;
        memory::create_tables(&db)?;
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
        let mut stmt = db.prepare_cached(
            "SELECT slot, text FROM chat_memory WHERE chat_id = ?1 ORDER BY slot",
        )?;
        let mut rows = stmt.query([chat])?;
        let mut memory = ChatMemory::default();
        while let Some(row) = rows.next()? {
            let slot: i64 = row.get(0)?;
            let text = row.get(1)?;
            if slot == 0 {
                memory.nickname = Some(text);
            } else {
                memory.notes.push((slot, text));
            }
        }
        Ok(memory)
    }

    pub(crate) fn nickname_matches(&self, chat: i64, candidate: &str) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM chat_memory
                WHERE chat_id = ?1 AND slot = 0 AND text = ?2 COLLATE NOCASE)",
            )?
            .query_row(params![chat, candidate], |row| row.get(0))?)
    }

    pub(crate) fn set_nickname(&self, chat: i64, nickname: &str) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO chat_memory VALUES (?1, 0, ?2)
            ON CONFLICT(chat_id, slot) DO UPDATE SET text = excluded.text",
        )?
        .execute(params![chat, nickname])?;
        Ok(())
    }

    pub(crate) fn remember_note(&self, chat: i64, text: &str) -> Result<Option<i64>> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        let slot = Self::insert_note(&tx, chat, text)?;
        tx.commit()?;
        Ok(slot)
    }

    fn insert_note(db: &Connection, chat: i64, text: &str) -> Result<Option<i64>> {
        let mut next = 1;
        {
            let mut stmt = db.prepare_cached(
                "SELECT slot, text = ?2 FROM chat_memory
                WHERE chat_id = ?1 AND slot > 0 ORDER BY slot",
            )?;
            let mut rows = stmt.query(params![chat, text])?;
            while let Some(row) = rows.next()? {
                let slot: i64 = row.get(0)?;
                if row.get::<_, bool>(1)? {
                    return Ok(Some(slot));
                }
                if slot == next {
                    next += 1;
                }
            }
        }
        if next > MAX_CHAT_NOTES {
            return Ok(None);
        }
        db.prepare_cached("INSERT INTO chat_memory VALUES (?1, ?2, ?3)")?
            .execute(params![chat, next, text])?;
        Ok(Some(next))
    }

    pub(crate) fn forget_note(&self, chat: i64, slot: i64) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached("DELETE FROM chat_memory WHERE chat_id = ?1 AND slot = ?2")?
            .execute(params![chat, slot])?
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
        tx.execute("DELETE FROM chat_memory WHERE chat_id = ?1", [chat])?;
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
        Self::migrate_memory(&tx, old, new)?;
        memory::migrate(&tx, old, new)?;
        tx.commit()?;
        self.1.notify_one();
        Ok(())
    }

    fn migrate_memory(db: &Connection, old: i64, new: i64) -> Result<()> {
        // Keep destination entries and copy source entries that can keep their slot numbers.
        db.execute(
            "INSERT INTO chat_memory
            SELECT ?1, source.slot, source.text FROM chat_memory AS source
            WHERE source.chat_id = ?2 AND (source.slot = 0 OR NOT EXISTS (
                SELECT 1 FROM chat_memory AS dest
                WHERE dest.chat_id = ?1 AND dest.slot > 0 AND dest.text = source.text
            ))
            ON CONFLICT(chat_id, slot) DO NOTHING",
            params![new, old],
        )?;
        let displaced = {
            let mut stmt = db.prepare(
                "SELECT source.text FROM chat_memory AS source
                WHERE source.chat_id = ?2 AND source.slot > 0 AND NOT EXISTS (
                    SELECT 1 FROM chat_memory AS dest
                    WHERE dest.chat_id = ?1 AND dest.slot > 0 AND dest.text = source.text
                )
                ORDER BY source.slot",
            )?;
            stmt.query_map(params![new, old], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for text in displaced {
            if Self::insert_note(db, new, &text)?.is_none() {
                break;
            }
        }
        db.execute("DELETE FROM chat_memory WHERE chat_id = ?1", [old])?;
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
    fn chat_memory_survives_reopen_and_merges_on_upgrade() -> Result<()> {
        let db = TestDb::new();
        {
            let state = State::open(&db.0)?;
            state.set_nickname(-1, "Original")?;
            assert_eq!(state.remember_note(-1, "Old fact")?, Some(1));
            state.remember_note(-1, "Shared fact")?;
            state.remember_note(-1, "Free slot fact")?;
            state.set_nickname(-2, "Destination")?;
            state.remember_note(-2, "New fact")?;
            state.remember_note(-2, "Shared fact")?;
        }
        let state = State::open(&db.0)?;
        assert!(state.nickname_matches(-1, "original")?);
        assert_eq!(state.remember_note(-1, "Old fact")?, Some(1));
        let unrelated = state.memory(-3)?;
        assert!(unrelated.nickname.is_none() && unrelated.notes.is_empty());

        state.migrate(-1, -2)?;
        let merged = state.memory(-2)?;
        assert_eq!(merged.nickname.as_deref(), Some("Destination"));
        assert_eq!(
            merged.notes,
            [
                (1, "New fact".to_owned()),
                (2, "Shared fact".to_owned()),
                (3, "Free slot fact".to_owned()),
                (4, "Old fact".to_owned()),
            ]
        );
        let old = state.memory(-1)?;
        assert!(old.nickname.is_none() && old.notes.is_empty());
        assert!(state.forget_note(-2, 0)?);
        assert!(!state.nickname_matches(-2, "destination")?);
        assert!(state.forget_note(-2, 2)?);
        assert_eq!(state.remember_note(-2, "Another fact")?, Some(2));
        state.set_nickname(-2, "New nickname")?;
        state.reset_ai(-2)?;
        let reset = state.memory(-2)?;
        assert!(reset.nickname.is_none() && reset.notes.is_empty());
        Ok(())
    }
}
