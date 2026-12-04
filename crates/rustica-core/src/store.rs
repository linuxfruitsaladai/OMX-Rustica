//! SQLite persistence for chats, messages and uploaded-file chunks.
//!
//! One connection behind a mutex is plenty for a local single-user app and
//! keeps memory low. All blocking work is moved off the async runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub id: String,
    pub title: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub message_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredMessage {
    pub id: String,
    pub chat_id: String,
    pub role: String,
    pub content: String,
    pub sources: Value,
    pub widgets: Value,
    pub media: Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: i64,
    pub chars: i64,
    pub chunks: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredChunk {
    pub file_id: String,
    pub file_name: String,
    pub index: i64,
    pub content: String,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct NewChunk {
    pub content: String,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct MessagePayload {
    pub sources: Value,
    pub widgets: Value,
    pub media: Value,
}

#[derive(Clone)]
pub struct Store {
    path: PathBuf,
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("opening database {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .context("enabling WAL mode")?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .context("setting synchronous mode")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS chats (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS messages (
                id TEXT PRIMARY KEY,
                chat_id TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                sources TEXT NOT NULL DEFAULT '[]',
                widgets TEXT NOT NULL DEFAULT '[]',
                media TEXT NOT NULL DEFAULT '[]',
                created_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS messages_chat ON messages(chat_id, created_at);
            CREATE TABLE IF NOT EXISTS files (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                mime TEXT NOT NULL,
                size INTEGER NOT NULL,
                chars INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS file_chunks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                file_id TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
                idx INTEGER NOT NULL,
                content TEXT NOT NULL,
                embedding TEXT NOT NULL DEFAULT '[]',
                UNIQUE(file_id, idx)
            );
            CREATE INDEX IF NOT EXISTS chunks_file ON file_chunks(file_id, idx);",
        )
        .context("creating database schema")?;
        Ok(Self {
            path,
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn call<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let guard = conn
                .lock()
                .map_err(|_| anyhow::anyhow!("database lock poisoned"))?;
            work(&guard)
        })
        .await
        .context("database task failed")?
    }

    pub async fn create_chat(&self, title: &str) -> Result<Chat> {
        let title = if title.trim().is_empty() {
            "New chat".to_string()
        } else {
            title.trim().chars().take(120).collect()
        };
        let id = uuid::Uuid::new_v4().to_string();
        let created_at = now();
        let chat = Chat {
            id: id.clone(),
            title,
            created_at,
            updated_at: created_at,
            message_count: 0,
        };
        let insert = chat.clone();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO chats (id, title, created_at, updated_at) VALUES (?1, ?2, ?3, ?4)",
                params![
                    insert.id,
                    insert.title,
                    insert.created_at,
                    insert.updated_at
                ],
            )?;
            Ok(insert)
        })
        .await
    }

    pub async fn get_chat(&self, id: &str) -> Result<Option<Chat>> {
        let id = id.to_string();
        self.call(move |conn| {
            let chat = conn
                .query_row(
                    "SELECT c.id, c.title, c.created_at, c.updated_at,
                            (SELECT COUNT(*) FROM messages m WHERE m.chat_id = c.id)
                     FROM chats c WHERE c.id = ?1",
                    params![id],
                    |row| {
                        Ok(Chat {
                            id: row.get(0)?,
                            title: row.get(1)?,
                            created_at: row.get(2)?,
                            updated_at: row.get(3)?,
                            message_count: row.get(4)?,
                        })
                    },
                )
                .optional()?;
            Ok(chat)
        })
        .await
    }

    pub async fn list_chats(&self, limit: usize) -> Result<Vec<Chat>> {
        let limit = limit.clamp(1, 500) as i64;
        self.call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT c.id, c.title, c.created_at, c.updated_at,
                        (SELECT COUNT(*) FROM messages m WHERE m.chat_id = c.id)
                 FROM chats c ORDER BY c.updated_at DESC LIMIT ?1",
            )?;
            let rows = statement.query_map(params![limit], |row| {
                Ok(Chat {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    created_at: row.get(2)?,
                    updated_at: row.get(3)?,
                    message_count: row.get(4)?,
                })
            })?;
            let mut chats = Vec::new();
            for row in rows {
                chats.push(row?);
            }
            Ok(chats)
        })
        .await
    }

    pub async fn messages(&self, chat_id: &str) -> Result<Vec<StoredMessage>> {
        let chat_id = chat_id.to_string();
        self.call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT id, chat_id, role, content, sources, widgets, media, created_at
                 FROM messages WHERE chat_id = ?1 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = statement.query_map(params![chat_id], |row| {
                Ok(StoredMessage {
                    id: row.get(0)?,
                    chat_id: row.get(1)?,
                    role: row.get(2)?,
                    content: row.get(3)?,
                    sources: parse_value(row.get::<_, String>(4)?),
                    widgets: parse_value(row.get::<_, String>(5)?),
                    media: parse_value(row.get::<_, String>(6)?),
                    created_at: row.get(7)?,
                })
            })?;
            let mut messages = Vec::new();
            for row in rows {
                messages.push(row?);
            }
            Ok(messages)
        })
        .await
    }

    pub async fn add_message(
        &self,
        chat_id: &str,
        role: &str,
        content: &str,
        payload: MessagePayload,
    ) -> Result<StoredMessage> {
        let message = StoredMessage {
            id: uuid::Uuid::new_v4().to_string(),
            chat_id: chat_id.to_string(),
            role: role.to_string(),
            content: content.to_string(),
            sources: payload.sources,
            widgets: payload.widgets,
            media: payload.media,
            created_at: now(),
        };
        let insert = message.clone();
        self.call(move |conn| {
            let exists: Option<String> = conn
                .query_row(
                    "SELECT id FROM chats WHERE id = ?1",
                    params![insert.chat_id],
                    |row| row.get(0),
                )
                .optional()?;
            if exists.is_none() {
                anyhow::bail!("chat not found");
            }
            conn.execute(
                "INSERT INTO messages (id, chat_id, role, content, sources, widgets, media, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    insert.id,
                    insert.chat_id,
                    insert.role,
                    insert.content,
                    insert.sources.to_string(),
                    insert.widgets.to_string(),
                    insert.media.to_string(),
                    insert.created_at
                ],
            )?;
            conn.execute(
                "UPDATE chats SET updated_at = ?1 WHERE id = ?2",
                params![insert.created_at, insert.chat_id],
            )?;
            Ok(insert)
        })
        .await
    }

    pub async fn rename_chat(&self, id: &str, title: &str) -> Result<bool> {
        let id = id.to_string();
        let title: String = title.trim().chars().take(120).collect();
        if title.is_empty() {
            anyhow::bail!("title must not be empty");
        }
        self.call(move |conn| {
            let changed = conn.execute(
                "UPDATE chats SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![title, now(), id],
            )?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn delete_chat(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.call(move |conn| {
            conn.execute("DELETE FROM messages WHERE chat_id = ?1", params![id])?;
            let changed = conn.execute("DELETE FROM chats WHERE id = ?1", params![id])?;
            Ok(changed > 0)
        })
        .await
    }

    pub async fn save_file(
        &self,
        name: &str,
        mime: &str,
        size: i64,
        chars: i64,
        chunks: Vec<NewChunk>,
    ) -> Result<FileRecord> {
        let record = FileRecord {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.chars().take(240).collect(),
            mime: mime.to_string(),
            size,
            chars,
            chunks: chunks.len() as i64,
            created_at: now(),
        };
        let insert = record.clone();
        self.call(move |conn| {
            let transaction = conn.unchecked_transaction()?;
            transaction.execute(
                "INSERT INTO files (id, name, mime, size, chars, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    insert.id,
                    insert.name,
                    insert.mime,
                    insert.size,
                    insert.chars,
                    insert.created_at
                ],
            )?;
            {
                let mut statement = transaction.prepare(
                    "INSERT INTO file_chunks (file_id, idx, content, embedding)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (index, chunk) in chunks.iter().enumerate() {
                    statement.execute(params![
                        insert.id,
                        index as i64,
                        chunk.content,
                        serde_json::to_string(&chunk.embedding)?
                    ])?;
                }
            }
            transaction.commit()?;
            Ok(insert)
        })
        .await
    }

    pub async fn list_files(&self) -> Result<Vec<FileRecord>> {
        self.call(move |conn| {
            let mut statement = conn.prepare(
                "SELECT f.id, f.name, f.mime, f.size, f.chars, f.created_at,
                        (SELECT COUNT(*) FROM file_chunks c WHERE c.file_id = f.id)
                 FROM files f ORDER BY f.created_at DESC",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(FileRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    mime: row.get(2)?,
                    size: row.get(3)?,
                    chars: row.get(4)?,
                    created_at: row.get(5)?,
                    chunks: row.get(6)?,
                })
            })?;
            let mut files = Vec::new();
            for row in rows {
                files.push(row?);
            }
            Ok(files)
        })
        .await
    }

    pub async fn delete_file(&self, id: &str) -> Result<bool> {
        let id = id.to_string();
        self.call(move |conn| {
            conn.execute("DELETE FROM file_chunks WHERE file_id = ?1", params![id])?;
            let changed = conn.execute("DELETE FROM files WHERE id = ?1", params![id])?;
            Ok(changed > 0)
        })
        .await
    }

    /// Load chunks for the requested upload ids. The caller applies ranking.
    pub async fn chunks_for(&self, file_ids: &[String], limit: usize) -> Result<Vec<StoredChunk>> {
        let ids = file_ids.to_vec();
        let limit = limit.clamp(1, 1_000) as i64;
        self.call(move |conn| {
            let mut out = Vec::new();
            for file_id in ids {
                let mut statement = conn.prepare(
                    "SELECT c.file_id, f.name, c.idx, c.content, c.embedding
                     FROM file_chunks c JOIN files f ON f.id = c.file_id
                     WHERE c.file_id = ?1 ORDER BY c.idx ASC",
                )?;
                let rows = statement.query_map(params![file_id], |row| {
                    Ok(StoredChunk {
                        file_id: row.get(0)?,
                        file_name: row.get(1)?,
                        index: row.get(2)?,
                        content: row.get(3)?,
                        embedding: serde_json::from_str(&row.get::<_, String>(4)?)
                            .unwrap_or_default(),
                    })
                })?;
                for row in rows {
                    out.push(row?);
                    if out.len() as i64 >= limit {
                        return Ok(out);
                    }
                }
            }
            Ok(out)
        })
        .await
    }
}

fn parse_value(raw: String) -> Value {
    serde_json::from_str(&raw).unwrap_or(Value::Array(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join(format!("rustica-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(dir.join("rustica.db")).unwrap();
        (store, dir)
    }

    #[tokio::test]
    async fn chats_and_messages_round_trip() {
        let (store, dir) = temp_store();
        let chat = store.create_chat("Hello world").await.unwrap();
        assert_eq!(chat.message_count, 0);
        let message = store
            .add_message(
                &chat.id,
                "user",
                "hi",
                MessagePayload {
                    sources: serde_json::json!([{ "title": "t" }]),
                    ..MessagePayload::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(message.content, "hi");
        let chats = store.list_chats(10).await.unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].message_count, 1);
        let messages = store.messages(&chat.id).await.unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].sources[0]["title"], "t");
        assert!(store.rename_chat(&chat.id, "Renamed").await.unwrap());
        assert_eq!(
            store.get_chat(&chat.id).await.unwrap().unwrap().title,
            "Renamed"
        );
        assert!(store.delete_chat(&chat.id).await.unwrap());
        assert!(store.get_chat(&chat.id).await.unwrap().is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn files_and_chunks_round_trip() {
        let (store, dir) = temp_store();
        let file = store
            .save_file(
                "notes.txt",
                "text/plain",
                12,
                11,
                vec![
                    NewChunk {
                        content: "alpha".into(),
                        embedding: vec![1.0, 0.0],
                    },
                    NewChunk {
                        content: "beta".into(),
                        embedding: vec![0.0, 1.0],
                    },
                ],
            )
            .await
            .unwrap();
        assert_eq!(file.chunks, 2);
        let chunks = store
            .chunks_for(std::slice::from_ref(&file.id), 10)
            .await
            .unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[1].embedding, vec![0.0, 1.0]);
        assert_eq!(store.list_files().await.unwrap().len(), 1);
        assert!(store.delete_file(&file.id).await.unwrap());
        assert!(store.chunks_for(&[file.id], 10).await.unwrap().is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn rejects_messages_for_missing_chat() {
        let (store, dir) = temp_store();
        assert!(store
            .add_message("missing", "user", "hi", MessagePayload::default())
            .await
            .is_err());
        std::fs::remove_dir_all(dir).ok();
    }
}
