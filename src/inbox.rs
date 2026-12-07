use std::{path::Path, sync::Mutex, time::Duration};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde_json::Value;
use tracing::warn;

use crate::telegram::Update;

// Telegram keeps unconfirmed updates for at most 24 hours and may reuse the ID
// space after a week idle. Keep a little more than the redelivery window.
const RETENTION_SECONDS: i64 = 48 * 3600;

pub(crate) struct Inbox(Mutex<Connection>);

impl Inbox {
    pub(crate) fn open(path: &Path, bot_id: i64) -> Result<Self> {
        let mut db = Connection::open(path).context("open Telegram inbox")?;
        db.busy_timeout(Duration::ZERO)?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
            PRAGMA secure_delete=ON;
            CREATE TABLE IF NOT EXISTS identity (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                bot_id INTEGER NOT NULL
            ) STRICT;
            CREATE TABLE IF NOT EXISTS inbox (
                seq INTEGER PRIMARY KEY,
                update_id INTEGER NOT NULL UNIQUE,
                received_at INTEGER NOT NULL DEFAULT (unixepoch()),
                payload TEXT,
                finished INTEGER NOT NULL DEFAULT 0
            ) STRICT;
            CREATE INDEX IF NOT EXISTS inbox_finished_age ON inbox(received_at) WHERE finished = 1;
            CREATE INDEX IF NOT EXISTS inbox_pending ON inbox(seq) WHERE payload IS NOT NULL;",
        )?;
        let tx = db.transaction()?;
        tx.execute("INSERT OR IGNORE INTO identity VALUES (1, ?1)", [bot_id])?;
        let stored: i64 = tx.query_row(
            "SELECT bot_id FROM identity WHERE singleton = 1",
            [],
            |row| row.get(0),
        )?;
        ensure!(
            stored == bot_id,
            "data directory belongs to a different Telegram bot"
        );
        let interrupted = tx.execute(
            "UPDATE inbox SET finished = 1 WHERE payload IS NULL AND finished = 0",
            [],
        )?;
        tx.commit()?;
        if interrupted != 0 {
            warn!(
                interrupted,
                "previous process stopped during update handling; not replaying ambiguous effects"
            );
        }
        Ok(Self(Mutex::new(db)))
    }

    pub(crate) fn pending(&self) -> Result<Vec<Update>> {
        let db = self.0.lock().unwrap();
        let mut stmt =
            db.prepare("SELECT payload FROM inbox WHERE payload IS NOT NULL ORDER BY seq")?;
        let mut rows = stmt.query([])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            pending.push(
                serde_json::from_str(row.get_ref(0)?.as_str()?).context("decode pending update")?,
            );
        }
        Ok(pending)
    }

    /// Commits the entire batch before returning an offset safe to send upstream.
    /// A malformed update with a valid ID is skipped without poisoning later updates.
    pub(crate) fn admit(&self, updates: Vec<Value>) -> Result<(Option<i64>, Vec<Update>)> {
        let mut identified = Vec::with_capacity(updates.len());
        for raw in updates {
            let id = raw
                .get("update_id")
                .and_then(Value::as_i64)
                .filter(|id| (0..i64::MAX).contains(id))
                .context("Telegram returned an update without a valid ID")?;
            identified.push((id, raw));
        }
        identified.sort_unstable_by_key(|(id, _)| *id);
        let offset = identified.last().map(|(id, _)| id + 1);
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM inbox WHERE finished = 1 AND received_at < unixepoch() - ?1",
            [RETENTION_SECONDS],
        )?;
        let mut accepted = Vec::new();
        {
            let mut insert = tx.prepare_cached("INSERT INTO inbox(update_id, payload) VALUES (?1, ?2) ON CONFLICT(update_id) DO NOTHING")?;
            for (update_id, raw) in identified {
                let update = match serde_json::from_value::<Update>(raw) {
                    Ok(update) => update,
                    Err(_) => {
                        warn!(
                            update_id,
                            "skipping update with unsupported Telegram fields"
                        );
                        continue;
                    }
                };
                if update.message.is_none() && update.inline_query.is_none() {
                    continue;
                }
                // Serialize only fields the application understands rather than keeping
                // raw update metadata, and erase the payload before invoking any handler.
                let payload = serde_json::to_string(&update)?;
                if insert.execute(params![update_id, payload])? != 0 {
                    accepted.push(update);
                }
            }
        }
        tx.commit()?;
        Ok((offset, accepted))
    }

    pub(crate) fn claim(&self, update_id: i64) -> Result<bool> {
        let db = self.0.lock().unwrap();
        Ok(db
            .prepare_cached(
                "UPDATE inbox SET payload = NULL WHERE update_id = ?1 AND payload IS NOT NULL",
            )?
            .execute([update_id])?
            == 1)
    }

    pub(crate) fn finish(&self, update_id: i64) -> Result<()> {
        let db = self.0.lock().unwrap();
        db.prepare_cached("UPDATE inbox SET finished = 1 WHERE update_id = ?1")?
            .execute([update_id])?;
        Ok(())
    }
}
