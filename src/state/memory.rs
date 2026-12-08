use anyhow::Result;
use rusqlite::{
    Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params,
    types::{FromSql, FromSqlError, FromSqlResult, ValueRef},
};

use super::{MAX_NOTE_BYTES, State};

pub(crate) const LIMIT: i64 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Reminder,
    Fact,
    Replay,
    Note,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Reminder => "reminder",
            Self::Fact => "fact",
            Self::Replay => "replay",
            Self::Note => "note",
        }
    }
}

impl FromSql for Kind {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "reminder" => Ok(Self::Reminder),
            "fact" => Ok(Self::Fact),
            "replay" => Ok(Self::Replay),
            "note" => Ok(Self::Note),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) id: i64,
    pub(crate) chat_id: i64,
    pub(crate) thread_id: Option<i64>,
    pub(crate) kind: Kind,
    pub(crate) payload: String,
    pub(crate) due_at: Option<i64>,
    pub(crate) ready_at: Option<i64>,
    pub(crate) legacy_slot: Option<i64>,
}

impl Item {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            chat_id: row.get(1)?,
            thread_id: row.get(2)?,
            kind: row.get(3)?,
            payload: row.get(4)?,
            due_at: row.get(5)?,
            ready_at: row.get(6)?,
            legacy_slot: row.get(7)?,
        })
    }
}

pub(crate) enum Delivery {
    Sent {
        message_id: i64,
        next_due: Option<i64>,
    },
    Retry {
        ready_at: i64,
    },
    Failed,
}

pub(crate) struct Pending {
    pub(crate) chat: i64,
    pub(crate) thread: Option<i64>,
    pub(crate) user: i64,
    pub(crate) after_id: i64,
    pub(crate) expires_at: i64,
}

pub(crate) enum Capture {
    Inactive,
    Full,
    Saved(i64),
}

fn create_items(db: &Connection, table: &str) -> Result<()> {
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            chat_id INTEGER NOT NULL,
            thread_id INTEGER,
            kind TEXT NOT NULL CHECK (kind IN ('reminder', 'fact', 'replay', 'note')),
            payload TEXT NOT NULL,
            due_at INTEGER,
            ready_at INTEGER,
            legacy_slot INTEGER,
            UNIQUE (chat_id, id),
            CHECK (ready_at IS NULL OR due_at IS NOT NULL),
            CHECK (kind = 'reminder' OR (due_at IS NULL AND ready_at IS NULL)),
            CHECK (kind != 'note' OR octet_length(payload) <= {MAX_NOTE_BYTES}),
            CHECK (legacy_slot IS NULL OR (kind = 'note' AND legacy_slot > 0))
        ) STRICT;"
    ))?;
    Ok(())
}

pub(super) fn create_tables(db: &Transaction<'_>) -> Result<()> {
    let upgrade = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'memory_items')
            AND NOT EXISTS (SELECT 1 FROM pragma_table_info('memory_items') WHERE name = 'legacy_slot')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if upgrade {
        create_items(db, "memory_items_upgrade")?;
        // Carry over the old AUTOINCREMENT high-water mark, including deleted rows' IDs.
        db.execute_batch(
            "INSERT INTO memory_items_upgrade (id, chat_id, thread_id, kind, payload, due_at, ready_at)
            SELECT id, chat_id, thread_id, kind, payload, due_at, ready_at FROM memory_items;
            DELETE FROM sqlite_sequence WHERE name = 'memory_items_upgrade';
            UPDATE sqlite_sequence SET name = 'memory_items_upgrade' WHERE name = 'memory_items';
            DROP TABLE memory_items;
            ALTER TABLE memory_items_upgrade RENAME TO memory_items;",
        )?;
    } else {
        create_items(db, "memory_items")?;
    }
    db.execute_batch(
        "CREATE INDEX IF NOT EXISTS memory_ready ON memory_items (ready_at, id)
            WHERE kind = 'reminder' AND ready_at IS NOT NULL;
        CREATE UNIQUE INDEX IF NOT EXISTS memory_legacy_slot ON memory_items (chat_id, legacy_slot)
            WHERE legacy_slot IS NOT NULL;
        CREATE TABLE IF NOT EXISTS chat_nicknames (
            chat_id INTEGER PRIMARY KEY,
            nickname TEXT NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS memory_messages (
            chat_id INTEGER NOT NULL,
            message_id INTEGER NOT NULL,
            item_id INTEGER NOT NULL,
            PRIMARY KEY (chat_id, message_id),
            FOREIGN KEY (chat_id, item_id) REFERENCES memory_items (chat_id, id) ON DELETE CASCADE
        ) STRICT, WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS memory_messages_item ON memory_messages (chat_id, item_id);
        CREATE TABLE IF NOT EXISTS memory_timezones (
            chat_id INTEGER PRIMARY KEY,
            zone TEXT NOT NULL
        ) STRICT;
        CREATE TABLE IF NOT EXISTS memory_pending (
            chat_id INTEGER NOT NULL,
            thread_id INTEGER,
            user_id INTEGER NOT NULL,
            after_id INTEGER NOT NULL,
            expires_at INTEGER NOT NULL
        ) STRICT;
        CREATE UNIQUE INDEX IF NOT EXISTS memory_pending_scope
            ON memory_pending (chat_id, user_id, thread_id IS NOT NULL, coalesce(thread_id, 0));
        CREATE INDEX IF NOT EXISTS memory_pending_expiry ON memory_pending (expires_at);",
    )?;
    let legacy_notes = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'chat_memory')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if legacy_notes {
        db.execute_batch(
            "INSERT INTO chat_nicknames (chat_id, nickname)
            SELECT chat_id, text FROM chat_memory WHERE slot = 0;
            INSERT INTO memory_items (chat_id, kind, payload, legacy_slot)
            SELECT chat_id, 'note', text, slot FROM chat_memory WHERE slot > 0 ORDER BY chat_id, slot;
            DROP TABLE chat_memory;",
        )?;
    }
    Ok(())
}

pub(super) fn reset(db: &Connection, chat: i64) -> Result<()> {
    db.execute("DELETE FROM memory_items WHERE chat_id = ?1", [chat])?;
    db.execute("DELETE FROM memory_pending WHERE chat_id = ?1", [chat])?;
    db.execute("DELETE FROM chat_nicknames WHERE chat_id = ?1", [chat])?;
    Ok(())
}

pub(super) fn migrate(db: &Connection, old: i64, new: i64) -> Result<()> {
    // Message IDs in the source chat cannot identify messages in the destination.
    db.execute("DELETE FROM memory_messages WHERE chat_id = ?1", [old])?;
    db.execute("DELETE FROM memory_pending WHERE chat_id = ?1", [old])?;
    db.execute(
        "INSERT INTO chat_nicknames (chat_id, nickname)
        SELECT ?2, nickname FROM chat_nicknames WHERE chat_id = ?1
        ON CONFLICT (chat_id) DO NOTHING",
        params![old, new],
    )?;
    db.execute("DELETE FROM chat_nicknames WHERE chat_id = ?1", [old])?;
    db.execute(
        "DELETE FROM memory_items AS source WHERE source.chat_id = ?1 AND source.kind = 'note'
            AND EXISTS (SELECT 1 FROM memory_items AS dest
                WHERE dest.chat_id = ?2 AND dest.kind = 'note' AND dest.payload = source.payload)",
        params![old, new],
    )?;
    db.execute(
        "UPDATE memory_items AS source SET chat_id = ?2,
            legacy_slot = CASE WHEN EXISTS (SELECT 1 FROM memory_items AS dest
                WHERE dest.chat_id = ?2 AND dest.legacy_slot = source.legacy_slot)
                THEN NULL ELSE source.legacy_slot END
        WHERE source.chat_id = ?1",
        params![old, new],
    )?;
    db.execute(
        "INSERT INTO memory_timezones (chat_id, zone)
        SELECT ?2, zone FROM memory_timezones WHERE chat_id = ?1
        ON CONFLICT (chat_id) DO NOTHING",
        params![old, new],
    )?;
    db.execute("DELETE FROM memory_timezones WHERE chat_id = ?1", [old])?;
    Ok(())
}

fn insert_item(
    db: &Connection,
    chat: i64,
    thread: Option<i64>,
    kind: Kind,
    payload: &str,
    due_at: Option<i64>,
) -> Result<Option<i64>> {
    let inserted = db
        .prepare_cached(
            "INSERT INTO memory_items (chat_id, thread_id, kind, payload, due_at, ready_at)
            SELECT ?1, ?2, ?3, ?4, ?5, ?5
            WHERE (SELECT count(*) FROM memory_items WHERE chat_id = ?1) < ?6",
        )?
        .execute(params![chat, thread, kind.name(), payload, due_at, LIMIT])?;
    Ok((inserted != 0).then(|| db.last_insert_rowid()))
}

fn bind_message(db: &Connection, chat: i64, id: i64, message_id: i64) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO memory_messages (chat_id, message_id, item_id)
        SELECT chat_id, ?3, id FROM memory_items WHERE chat_id = ?1 AND id = ?2
        ON CONFLICT (chat_id, message_id) DO NOTHING",
    )?
    .execute(params![chat, id, message_id])?;
    Ok(())
}

fn delete_pending(db: &Connection, chat: i64, thread: Option<i64>, user: i64) -> Result<()> {
    db.prepare_cached(
        "DELETE FROM memory_pending WHERE chat_id = ?1 AND thread_id IS ?2 AND user_id = ?3",
    )?
    .execute(params![chat, thread, user])?;
    Ok(())
}

impl State {
    pub(crate) fn remember_note(&self, chat: i64, text: &str) -> Result<Option<i64>> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = tx
            .prepare_cached(
                "SELECT id FROM memory_items WHERE chat_id = ?1 AND kind = 'note' AND payload = ?2
                ORDER BY id LIMIT 1",
            )?
            .query_row(params![chat, text], |row| row.get(0))
            .optional()?;
        let saved = match existing {
            Some(id) => Some(id),
            None => insert_item(&tx, chat, None, Kind::Note, text, None)?,
        };
        tx.commit()?;
        Ok(saved)
    }

    pub(crate) fn forget_legacy_note(&self, chat: i64, slot: i64) -> Result<Option<i64>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "DELETE FROM memory_items WHERE chat_id = ?1 AND legacy_slot = ?2 RETURNING id",
            )?
            .query_row(params![chat, slot], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn save_item(
        &self,
        chat: i64,
        thread: Option<i64>,
        kind: Kind,
        payload: &str,
        due_at: Option<i64>,
    ) -> Result<Option<i64>> {
        let saved = insert_item(&self.0.lock().unwrap(), chat, thread, kind, payload, due_at)?;
        if saved.is_some() && due_at.is_some() {
            self.1.notify_one();
        }
        Ok(saved)
    }

    pub(crate) fn bind_memory_message(&self, chat: i64, id: i64, message_id: i64) -> Result<()> {
        bind_message(&self.0.lock().unwrap(), chat, id, message_id)
    }

    pub(crate) fn linked_memory_id(&self, chat: i64, message_id: i64) -> Result<Option<i64>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT item_id FROM memory_messages WHERE chat_id = ?1 AND message_id = ?2",
            )?
            .query_row(params![chat, message_id], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn forget_item(&self, chat: i64, id: i64) -> Result<bool> {
        let deleted = self
            .0
            .lock()
            .unwrap()
            .prepare_cached("DELETE FROM memory_items WHERE chat_id = ?1 AND id = ?2")?
            .execute(params![chat, id])?
            != 0;
        if deleted {
            self.1.notify_one();
        }
        Ok(deleted)
    }

    pub(crate) fn forget_item_by_reply(&self, chat: i64, message_id: i64) -> Result<bool> {
        let deleted = self
            .0
            .lock()
            .unwrap()
            .prepare_cached(
                "DELETE FROM memory_items WHERE chat_id = ?1 AND id = (
                    SELECT item_id FROM memory_messages WHERE chat_id = ?1 AND message_id = ?2
                )",
            )?
            .execute(params![chat, message_id])?
            != 0;
        if deleted {
            self.1.notify_one();
        }
        Ok(deleted)
    }

    pub(crate) fn list_items(&self, chat: i64, offset: i64, limit: i64) -> Result<Vec<Item>> {
        let db = self.0.lock().unwrap();
        let mut stmt = db.prepare_cached(
            "SELECT id, chat_id, thread_id, kind, payload, due_at, ready_at, legacy_slot
            FROM memory_items WHERE chat_id = ?1 ORDER BY id DESC LIMIT ?2 OFFSET ?3",
        )?;
        Ok(stmt
            .query_map(params![chat, limit, offset], Item::read)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn sample_item(&self, chat: i64, kind: Kind) -> Result<Option<Item>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT id, chat_id, thread_id, kind, payload, due_at, ready_at, legacy_slot
                FROM memory_items WHERE chat_id = ?1 AND kind = ?2 ORDER BY random() LIMIT 1",
            )?
            .query_row(params![chat, kind.name()], Item::read)
            .optional()?)
    }

    pub(crate) fn memory_timezone(&self, chat: i64) -> Result<Option<String>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached("SELECT zone FROM memory_timezones WHERE chat_id = ?1")?
            .query_row([chat], |row| row.get(0))
            .optional()?)
    }

    pub(crate) fn set_memory_timezone(&self, chat: i64, zone: &str) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached(
            "INSERT INTO memory_timezones (chat_id, zone) VALUES (?1, ?2)
            ON CONFLICT (chat_id) DO UPDATE SET zone = excluded.zone",
        )?
        .execute(params![chat, zone])?;
        Ok(())
    }

    pub(crate) async fn reminders_changed(&self) {
        self.1.notified().await;
    }

    pub(crate) fn next_reminder(&self) -> Result<Option<Item>> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT id, chat_id, thread_id, kind, payload, due_at, ready_at, legacy_slot FROM memory_items
                WHERE kind = 'reminder' AND ready_at IS NOT NULL ORDER BY ready_at, id LIMIT 1",
            )?
            .query_row([], Item::read)
            .optional()?)
    }

    pub(crate) fn reminder_is_current(&self, item: &Item) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM memory_items
                    WHERE chat_id = ?1 AND id = ?2 AND due_at = ?3 AND ready_at = ?4)",
            )?
            .query_row(
                params![item.chat_id, item.id, item.due_at, item.ready_at],
                |row| row.get(0),
            )?)
    }

    pub(crate) fn finish_reminder(&self, item: &Item, delivery: Delivery) -> Result<()> {
        let (due_at, ready_at, message_id) = match delivery {
            Delivery::Sent {
                message_id,
                next_due,
            } => (next_due, next_due, Some(message_id)),
            Delivery::Retry { ready_at } => (item.due_at, Some(ready_at), None),
            Delivery::Failed => (item.due_at, None, None),
        };
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        let changed =
            tx.prepare_cached(
                "UPDATE memory_items SET due_at = ?5, ready_at = ?6
                WHERE chat_id = ?1 AND id = ?2 AND due_at = ?3 AND ready_at = ?4",
            )?
            .execute(params![
                item.chat_id,
                item.id,
                item.due_at,
                item.ready_at,
                due_at,
                ready_at
            ])? != 0;
        if changed && let Some(message_id) = message_id {
            bind_message(&tx, item.chat_id, item.id, message_id)?;
        }
        tx.commit()?;
        if changed {
            self.1.notify_one();
        }
        Ok(())
    }

    pub(crate) fn queue_save(&self, pending: Pending, now: i64) -> Result<()> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        tx.prepare_cached(
            "INSERT INTO memory_pending (chat_id, thread_id, user_id, after_id, expires_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT DO UPDATE SET after_id = excluded.after_id, expires_at = excluded.expires_at",
        )?
        .execute(params![
            pending.chat,
            pending.thread,
            pending.user,
            pending.after_id,
            pending.expires_at
        ])?;
        tx.prepare_cached("DELETE FROM memory_pending WHERE expires_at <= ?1")?
            .execute([now])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn capture_pending(
        &self,
        chat: i64,
        thread: Option<i64>,
        user: i64,
        message_id: i64,
        now: i64,
        payload: impl FnOnce() -> Option<String>,
    ) -> Result<Capture> {
        let mut db = self.0.lock().unwrap();
        let active: bool = db
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM memory_pending
                    WHERE chat_id = ?1 AND thread_id IS ?2 AND user_id = ?3
                    AND after_id < ?4 AND expires_at > ?5)",
            )?
            .query_row(params![chat, thread, user, message_id, now], |row| {
                row.get(0)
            })?;
        if !active {
            return Ok(Capture::Inactive);
        }
        let Some(payload) = payload() else {
            return Ok(Capture::Inactive);
        };
        let tx = db.transaction()?;
        let saved = insert_item(&tx, chat, thread, Kind::Replay, &payload, None)?;
        delete_pending(&tx, chat, thread, user)?;
        tx.commit()?;
        Ok(saved.map_or(Capture::Full, Capture::Saved))
    }

    pub(crate) fn cancel_pending_save(
        &self,
        chat: i64,
        thread: Option<i64>,
        user: i64,
    ) -> Result<()> {
        delete_pending(&self.0.lock().unwrap(), chat, thread, user)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_capture_is_consumed_and_freed_slots_do_not_reuse_ids() -> Result<()> {
        let state = State::open(std::path::Path::new(":memory:"))?;
        let chat = -9;
        let mut newest = 0;
        for _ in 0..LIMIT {
            newest = state
                .save_item(chat, None, Kind::Fact, "null", None)?
                .unwrap();
        }
        assert_eq!(state.save_item(chat, None, Kind::Fact, "null", None)?, None);

        state.queue_save(
            Pending {
                chat,
                thread: None,
                user: 7,
                after_id: 50,
                expires_at: 20,
            },
            10,
        )?;
        assert!(matches!(
            state.capture_pending(chat, None, 7, 51, 11, || Some("null".into()))?,
            Capture::Full
        ));
        assert!(state.forget_item(chat, newest)?);
        assert!(matches!(
            state.capture_pending(chat, None, 7, 52, 12, || panic!("capture was consumed"))?,
            Capture::Inactive
        ));
        let next = state
            .save_item(chat, None, Kind::Fact, "null", None)?
            .unwrap();
        assert!(next > newest);
        Ok(())
    }
}
