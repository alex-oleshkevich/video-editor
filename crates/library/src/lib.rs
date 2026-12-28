mod copy;
pub mod terms;

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use editor_core::{MediaKind, media_path};
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use ulid::Ulid;

pub use copy::{CopyError, copy_in, copy_out, copy_project, remove_leftovers};
use terms::{score, strength, words};

const SCHEMA_VERSION: i64 = 1;
const BUSY_TIMEOUT_MILLIS: u64 = 5_000;
const MAX_NAME_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 2_000;
const MAX_EXTENSION_CHARS: usize = 8;
// Shorter words say little on their own: "на", "и", "a".
const MIN_TELLING_CHARS: usize = 3;

// After the columns of an item.
const TEXT_COLUMN: usize = 18;

const DATABASE: &str = "library.db";
const FILES: &str = "files";

const SCHEMA: &str = "
CREATE TABLE items (
    library_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    file TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    is_meme INTEGER NOT NULL,
    added_at INTEGER NOT NULL,
    duration_micros INTEGER NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    has_audio INTEGER NOT NULL,
    origin TEXT NOT NULL,
    prompt TEXT,
    model TEXT,
    cost_micro_dollars INTEGER,
    source_url TEXT,
    author TEXT,
    license TEXT
);
CREATE INDEX items_added ON items (added_at DESC, library_id DESC);
CREATE VIRTUAL TABLE items_search USING fts5 (library_id UNINDEXED, text, tokenize = 'trigram');
";

const COLUMNS: &str = "items.library_id, kind, file, name, description, is_meme, added_at, \
    duration_micros, width, height, has_audio, origin, prompt, model, cost_micro_dollars, \
    source_url, author, license";

#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    #[error("the library was made by a newer version of the app")]
    Newer,
    #[error("the library names a file outside its folder")]
    UnsafeFile,
    #[error("the library database failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("the library file failed: {0}")]
    File(#[from] std::io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LibraryId(Ulid);

impl std::fmt::Display for LibraryId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Own,
    Created {
        prompt: String,
        model: String,
        cost_micro_dollars: i64,
    },
    Found {
        source_url: String,
        author: String,
        license: String,
    },
}

#[derive(Clone, Debug)]
pub struct NewItem {
    pub kind: MediaKind,
    pub name: String,
    pub description: String,
    pub is_meme: bool,
    pub duration_micros: i64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub origin: Origin,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub library_id: LibraryId,
    pub file: String,
    pub added_at: i64,
    pub kind: MediaKind,
    pub name: String,
    pub description: String,
    pub is_meme: bool,
    pub duration_micros: i64,
    pub width: u32,
    pub height: u32,
    pub has_audio: bool,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    Created,
    Memes,
}

pub struct Library {
    connection: Connection,
    files: PathBuf,
}

impl Library {
    pub fn open(folder: &Path) -> Result<Self, LibraryError> {
        let files = folder.join(FILES);
        std::fs::create_dir_all(&files)?;

        let mut connection = Connection::open(folder.join(DATABASE))?;
        connection.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MILLIS))?;

        // A newer database is refused before anything writes to it.
        if schema_version(&connection)? > SCHEMA_VERSION {
            return Err(LibraryError::Newer);
        }
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "foreign_keys", true)?;

        let migration = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if schema_version(&migration)? == 0 {
            migration.execute_batch(SCHEMA)?;
            migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        migration.commit()?;

        Ok(Self { connection, files })
    }

    pub fn add(&mut self, file: &Path, item: NewItem) -> Result<Item, LibraryError> {
        let library_id = LibraryId(Ulid::generate());
        let extension = file
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| {
                extension.len() <= MAX_EXTENSION_CHARS
                    && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .map(|extension| format!(".{}", extension.to_ascii_lowercase()))
            .unwrap_or_default();
        let item = Item {
            library_id,
            file: format!("{library_id}{extension}"),
            added_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_secs() as i64),
            kind: item.kind,
            name: capped(&item.name, MAX_NAME_CHARS),
            description: capped(&item.description, MAX_DESCRIPTION_CHARS),
            is_meme: item.is_meme,
            duration_micros: item.duration_micros,
            width: item.width,
            height: item.height,
            has_audio: item.has_audio,
            origin: item.origin,
        };

        let copy = self.files.join(&item.file);
        let added = std::fs::copy(file, &copy)
            .map_err(LibraryError::from)
            .and_then(|_| self.insert(&item));
        if let Err(error) = added {
            let _ = std::fs::remove_file(&copy);
            return Err(error);
        }

        Ok(item)
    }

    fn insert(&mut self, item: &Item) -> Result<(), LibraryError> {
        let (origin, prompt, model, cost, source_url, author, license) = match &item.origin {
            Origin::Own => ("own", None, None, None, None, None, None),
            Origin::Created {
                prompt,
                model,
                cost_micro_dollars,
            } => (
                "created",
                Some(prompt),
                Some(model),
                Some(cost_micro_dollars),
                None,
                None,
                None,
            ),
            Origin::Found {
                source_url,
                author,
                license,
            } => (
                "found",
                None,
                None,
                None,
                Some(source_url),
                Some(author),
                Some(license),
            ),
        };

        let change = self.connection.transaction()?;
        change.execute(
            "INSERT INTO items VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, \
             ?14, ?15, ?16, ?17, ?18)",
            params![
                item.library_id.to_string(),
                kind_name(item.kind),
                item.file,
                item.name,
                item.description,
                item.is_meme,
                item.added_at,
                item.duration_micros,
                item.width,
                item.height,
                item.has_audio,
                origin,
                prompt,
                model,
                cost,
                source_url,
                author,
                license,
            ],
        )?;
        change.execute(
            "INSERT INTO items_search (library_id, text) VALUES (?1, ?2)",
            params![
                item.library_id.to_string(),
                search_text(&item.name, &item.description)
            ],
        )?;
        change.commit()?;

        Ok(())
    }

    pub fn list(&self, filter: Filter, query: &str, limit: u32) -> Result<Vec<Item>, LibraryError> {
        self.list_kind(filter, None, query, limit)
    }

    /// Words are found in any order and with any ending. Items with all of them win; without
    /// one, those with some come, the most first. Ties keep the newest first.
    pub fn list_kind(
        &self,
        filter: Filter,
        kind: Option<MediaKind>,
        query: &str,
        limit: u32,
    ) -> Result<Vec<Item>, LibraryError> {
        let query = query.trim().to_lowercase();
        let mut wanted: Vec<String> = words(&query).map(|(_, _, word)| word).collect();
        if wanted
            .iter()
            .any(|word| word.chars().count() >= MIN_TELLING_CHARS)
        {
            wanted.retain(|word| word.chars().count() >= MIN_TELLING_CHARS);
        }
        wanted.sort_unstable();
        wanted.dedup();
        let of_filter = match filter {
            Filter::All => "1",
            Filter::Created => "origin = 'created'",
            Filter::Memes => "is_meme",
        };
        // With words, every item is read and ranked here: the database cannot do endings.
        let most = if query.is_empty() {
            i64::from(limit)
        } else {
            -1
        };

        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS}, items_search.text FROM items \
             JOIN items_search ON items_search.library_id = items.library_id \
             WHERE {of_filter} AND (?2 IS NULL OR kind = ?2) \
             ORDER BY added_at DESC, items.library_id DESC LIMIT ?1"
        ))?;
        let rows = statement.query_map(params![most, kind.map(kind_name)], |row| {
            Ok((read_item(row)?, row.get::<_, String>(TEXT_COLUMN)?))
        })?;

        let mut found = Vec::new();
        for row in rows {
            let (item, text) = row?;
            // A query of signs only is found as it is written.
            if wanted.is_empty() {
                if text.contains(&query) {
                    found.push((0, 0, item));
                }
                continue;
            }
            let text: Vec<String> = words(&text).map(|(_, _, word)| word).collect();
            let matched = wanted
                .iter()
                .filter(|wanted| {
                    text.iter()
                        .any(|word| word.starts_with(*wanted) || strength(wanted, word) > 0)
                })
                .count();
            if matched > 0 {
                found.push((matched, score(&wanted, &text), item));
            }
        }
        if found.iter().any(|(matched, ..)| *matched == wanted.len()) {
            found.retain(|(matched, ..)| *matched == wanted.len());
        }
        found.sort_by_key(|(matched, score, _)| Reverse((*matched, *score)));

        Ok(found
            .into_iter()
            .take(limit as usize)
            .map(|(.., item)| item)
            .collect())
    }

    pub fn item(&self, library_id: &str) -> Result<Option<Item>, LibraryError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM items WHERE library_id = ?1"
        ))?;
        Ok(statement.query_row([library_id], read_item).optional()?)
    }

    pub fn update(
        &mut self,
        library_id: LibraryId,
        name: &str,
        description: &str,
        is_meme: bool,
    ) -> Result<(), LibraryError> {
        let name = capped(name, MAX_NAME_CHARS);
        let description = capped(description, MAX_DESCRIPTION_CHARS);

        let change = self.connection.transaction()?;
        change.execute(
            "UPDATE items SET name = ?2, description = ?3, is_meme = ?4 WHERE library_id = ?1",
            params![library_id.to_string(), name, description, is_meme],
        )?;
        change.execute(
            "UPDATE items_search SET text = ?2 WHERE library_id = ?1",
            params![library_id.to_string(), search_text(&name, &description)],
        )?;
        change.commit()?;

        Ok(())
    }

    pub fn remove(&mut self, library_id: LibraryId) -> Result<(), LibraryError> {
        let change = self.connection.transaction()?;
        let file: Option<String> = change
            .query_row(
                "DELETE FROM items WHERE library_id = ?1 RETURNING file",
                [library_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        change.execute(
            "DELETE FROM items_search WHERE library_id = ?1",
            [library_id.to_string()],
        )?;
        change.commit()?;

        // A hostile name loses its row, and whatever it points at stays.
        let Some(path) = file.and_then(|file| self.file_path(&file).ok()) else {
            return Ok(());
        };
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub fn path_of(&self, item: &Item) -> Result<PathBuf, LibraryError> {
        self.file_path(&item.file)
    }

    fn file_path(&self, file: &str) -> Result<PathBuf, LibraryError> {
        let file = Path::new(file);
        if file.file_name() != Some(file.as_os_str()) {
            return Err(LibraryError::UnsafeFile);
        }

        media_path(&self.files, file).ok_or(LibraryError::UnsafeFile)
    }
}

/// The site of a found file's address; nothing for an address that is not a plain web page.
pub fn source_host(url: &str) -> Option<&str> {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|address| address.split(['/', '?', '#']).next())
        .filter(|host| !host.is_empty() && !host.contains('@'))
}

fn schema_version(connection: &Connection) -> rusqlite::Result<i64> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn capped(text: &str, max_chars: usize) -> String {
    text.trim().chars().take(max_chars).collect()
}

fn search_text(name: &str, description: &str) -> String {
    format!("{name}\n{description}").to_lowercase()
}

fn kind_name(kind: MediaKind) -> &'static str {
    match kind {
        MediaKind::Video => "video",
        MediaKind::Image => "image",
        MediaKind::Audio => "audio",
    }
}

fn read_item(row: &Row) -> rusqlite::Result<Item> {
    let invalid = |column| rusqlite::Error::InvalidColumnType(column, "value".into(), Type::Text);

    let library_id: String = row.get(0)?;
    let kind = match row.get::<_, String>(1)?.as_str() {
        "video" => MediaKind::Video,
        "image" => MediaKind::Image,
        "audio" => MediaKind::Audio,
        _ => return Err(invalid(1)),
    };
    let origin = match row.get::<_, String>(11)?.as_str() {
        "own" => Origin::Own,
        "created" => Origin::Created {
            prompt: row.get(12)?,
            model: row.get(13)?,
            cost_micro_dollars: row.get(14)?,
        },
        "found" => Origin::Found {
            source_url: row.get(15)?,
            author: row.get(16)?,
            license: row.get(17)?,
        },
        _ => return Err(invalid(11)),
    };

    Ok(Item {
        library_id: LibraryId(Ulid::from_string(&library_id).map_err(|_| invalid(0))?),
        kind,
        file: row.get(2)?,
        name: row.get(3)?,
        description: row.get(4)?,
        is_meme: row.get(5)?,
        added_at: row.get(6)?,
        duration_micros: row.get(7)?,
        width: row.get(8)?,
        height: row.get(9)?,
        has_audio: row.get(10)?,
        origin,
    })
}
