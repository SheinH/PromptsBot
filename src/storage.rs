use std::path::PathBuf;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};

use crate::prompt::{PromptItem, PromptStatus};

#[derive(Debug, Clone)]
pub struct AppSettings {
    pub channel_id: Option<u64>,
    pub muted: bool,
    #[allow(dead_code)]
    pub popup_visible: bool,
    pub checkpoint_message_id: Option<u64>,
    #[allow(dead_code)]
    pub checkpoint_unix: Option<i64>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            channel_id: None,
            muted: false,
            popup_visible: true,
            checkpoint_message_id: None,
            checkpoint_unix: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingReaction {
    pub message_id: u64,
    pub emoji: String,
    #[allow(dead_code)]
    pub attempts: i64,
}

pub struct Storage {
    conn: Connection,
}

impl Storage {
    pub fn data_dir() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("PromptsBot")
    }

    pub fn open_default() -> Result<Self> {
        let dir = Self::data_dir();
        std::fs::create_dir_all(dir.join("logs"))
            .with_context(|| format!("failed to create data dir {}", dir.display()))?;
        let db_path = dir.join("relay.db");
        Self::open(&db_path)
    }

    pub fn open(path: &std::path::Path) -> Result<Self> {
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open sqlite db {}", path.display()))?;
        let storage = Self { conn };
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS prompts (
                message_id     INTEGER PRIMARY KEY,
                sender         TEXT NOT NULL,
                content        TEXT,
                timestamp_unix INTEGER NOT NULL,
                copied         INTEGER NOT NULL DEFAULT 0,
                dismissed      INTEGER NOT NULL DEFAULT 0,
                status         TEXT NOT NULL DEFAULT 'ready'
            );

            CREATE TABLE IF NOT EXISTS pending_reactions (
                message_id INTEGER NOT NULL,
                emoji      TEXT NOT NULL,
                attempts   INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (message_id, emoji)
            );
            ",
        )?;
        Ok(())
    }

    fn get_kv(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get(0))
            .optional()
            .map_err(Into::into)
    }

    fn set_kv(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn load_settings(&self) -> Result<AppSettings> {
        let channel_id = self.get_kv("channel_id")?.and_then(|v| v.parse::<u64>().ok());
        let muted = self.get_kv("muted")?.map(|v| v == "1").unwrap_or(false);
        let popup_visible = self.get_kv("popup_visible")?.map(|v| v != "0").unwrap_or(true);
        let checkpoint_message_id = self
            .get_kv("checkpoint_message_id")?
            .and_then(|v| v.parse::<u64>().ok());
        let checkpoint_unix = self
            .get_kv("checkpoint_unix")?
            .and_then(|v| v.parse::<i64>().ok());
        Ok(AppSettings {
            channel_id,
            muted,
            popup_visible,
            checkpoint_message_id,
            checkpoint_unix,
        })
    }

    pub fn set_channel_id(&self, channel_id: Option<u64>) -> Result<()> {
        match channel_id {
            Some(id) => self.set_kv("channel_id", &id.to_string()),
            None => self.set_kv("channel_id", ""),
        }
    }

    pub fn set_muted(&self, muted: bool) -> Result<()> {
        self.set_kv("muted", if muted { "1" } else { "0" })
    }

    pub fn set_popup_visible(&self, visible: bool) -> Result<()> {
        self.set_kv("popup_visible", if visible { "1" } else { "0" })
    }

    pub fn set_checkpoint(&self, message_id: Option<u64>, unix: i64) -> Result<()> {
        if let Some(id) = message_id {
            self.set_kv("checkpoint_message_id", &id.to_string())?;
        }
        self.set_kv("checkpoint_unix", &unix.to_string())
    }

    /// Insert a new prompt if its Discord message ID hasn't been seen before.
    /// Returns `true` if newly inserted, `false` if duplicate.
    pub fn insert_prompt(&self, item: &PromptItem) -> Result<bool> {
        let status = match item.status {
            PromptStatus::Ready => "ready",
            PromptStatus::Error => "error",
        };
        let rows = self.conn.execute(
            "INSERT OR IGNORE INTO prompts
             (message_id, sender, content, timestamp_unix, copied, dismissed, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item.message_id as i64,
                item.sender,
                item.content,
                item.timestamp_unix,
                if item.copied { 1 } else { 0 },
                if item.dismissed { 1 } else { 0 },
                status,
            ],
        )?;
        Ok(rows > 0)
    }

    pub fn load_all_prompts(&self) -> Result<Vec<PromptItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT message_id, sender, COALESCE(content, ''), timestamp_unix, copied, dismissed, status
             FROM prompts
             ORDER BY timestamp_unix DESC, message_id DESC",
        )?;
        let iter = stmt.query_map([], |row| {
            let status_str: String = row.get(6)?;
            Ok(PromptItem {
                message_id: row.get::<_, i64>(0)? as u64,
                sender: row.get(1)?,
                content: row.get(2)?,
                timestamp_unix: row.get(3)?,
                copied: row.get::<_, i64>(4)? != 0,
                dismissed: row.get::<_, i64>(5)? != 0,
                status: if status_str == "error" {
                    PromptStatus::Error
                } else {
                    PromptStatus::Ready
                },
            })
        })?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item?);
        }
        Ok(out)
    }

    pub fn mark_copied(&self, message_id: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE prompts SET copied = 1 WHERE message_id = ?1",
            params![message_id as i64],
        )?;
        Ok(())
    }

    /// Mark a prompt dismissed while retaining its content so Full History mode
    /// and Undo can restore or re-copy it.
    pub fn dismiss_prompt(&self, message_id: u64) -> Result<()> {
        self.conn.execute(
            "UPDATE prompts SET dismissed = 1 WHERE message_id = ?1",
            params![message_id as i64],
        )?;
        Ok(())
    }

    /// Restore a prompt's `copied` / `dismissed` flags (used by Undo).
    pub fn restore_prompt(&self, message_id: u64, copied: bool, dismissed: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE prompts SET copied = ?2, dismissed = ?3 WHERE message_id = ?1",
            params![
                message_id as i64,
                if copied { 1 } else { 0 },
                if dismissed { 1 } else { 0 },
            ],
        )?;
        Ok(())
    }

    pub fn enqueue_reaction(&self, message_id: u64, emoji: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO pending_reactions (message_id, emoji, attempts)
             VALUES (?1, ?2, 0)",
            params![message_id as i64, emoji],
        )?;
        Ok(())
    }

    pub fn list_pending_reactions(&self) -> Result<Vec<PendingReaction>> {
        let mut stmt = self.conn.prepare(
            "SELECT message_id, emoji, attempts FROM pending_reactions WHERE attempts < 12",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok(PendingReaction {
                message_id: r.get::<_, i64>(0)? as u64,
                emoji: r.get(1)?,
                attempts: r.get(2)?,
            })
        })?;
        let mut out = Vec::new();
        for r in iter {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn remove_pending_reaction(&self, message_id: u64, emoji: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM pending_reactions WHERE message_id = ?1 AND emoji = ?2",
            params![message_id as i64, emoji],
        )?;
        Ok(())
    }

    pub fn bump_reaction_attempt(&self, message_id: u64, emoji: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE pending_reactions SET attempts = attempts + 1
             WHERE message_id = ?1 AND emoji = ?2",
            params![message_id as i64, emoji],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_storage() -> Storage {
        let conn = Connection::open_in_memory().unwrap();
        let s = Storage { conn };
        s.init_schema().unwrap();
        s
    }

    #[test]
    fn history_keeps_content_and_undo_restores_flags() {
        let db = mem_storage();
        let item = PromptItem {
            message_id: 42,
            sender: "Alice".into(),
            content: "Keep me for history".into(),
            timestamp_unix: 1000,
            copied: false,
            dismissed: false,
            status: PromptStatus::Ready,
        };
        assert!(db.insert_prompt(&item).unwrap());
        assert!(!db.insert_prompt(&item).unwrap()); // deduplication

        db.mark_copied(42).unwrap();
        db.dismiss_prompt(42).unwrap();

        let all = db.load_all_prompts().unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].copied);
        assert!(all[0].dismissed);
        assert_eq!(all[0].content, "Keep me for history");

        db.restore_prompt(42, false, false).unwrap();
        let restored = db.load_all_prompts().unwrap();
        assert!(!restored[0].copied);
        assert!(!restored[0].dismissed);
    }
}
