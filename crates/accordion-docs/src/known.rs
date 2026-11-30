//! The files Docs has known as documents (decision 30).
//!
//! A file is a document when it starts with Docs' marker, so a web page
//! someone uploads stays a web page. Another program that saves a document
//! through a synced folder or WebDAV can leave the marker out, as HTML
//! editors and LibreOffice do. A file Docs has seen as a document stays one
//! anyway, so it keeps its place in Docs, its comments, and its shares, and
//! Docs writes its own page over the other program's at its next save.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use accordion_core::db::rusqlite;
use accordion_core::db::{self, Database};
use accordion_core::storage::Storage;
use accordion_types::ItemId;

use crate::tables;

#[derive(Clone)]
pub(crate) struct Known {
    db: Database,
    /// Every row of `docs_documents`, so checking costs nothing.
    items: Arc<Mutex<HashSet<ItemId>>>,
}

impl Known {
    pub async fn open(db: Database) -> Result<Self, db::Error> {
        db.migrate(tables::OWNER, tables::MIGRATIONS).await?;
        let rows: Vec<String> = db
            .read(|conn| {
                let mut statement = conn.prepare("SELECT item FROM docs_documents")?;
                statement
                    .query_map([], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()
            })
            .await?;
        let items = rows.iter().filter_map(|row| row.parse().ok()).collect();
        Ok(Self {
            db,
            items: Arc::new(Mutex::new(items)),
        })
    }

    /// Whether `item` has been a document.
    pub fn knows(&self, item: ItemId) -> bool {
        self.items.lock().expect("never poisoned").contains(&item)
    }

    /// Notes that `item` is a document, which costs a write only the first
    /// time.
    pub async fn remember(&self, item: ItemId) -> Result<(), db::Error> {
        if self.knows(item) {
            return Ok(());
        }
        self.db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO docs_documents (item) VALUES (?1) ON CONFLICT DO NOTHING",
                    [item.to_string()],
                )
            })
            .await?;
        self.items.lock().expect("never poisoned").insert(item);
        Ok(())
    }

    /// Lets go of documents deleted for good. Returns how many.
    pub async fn tidy(&self, storage: &Storage) -> Result<usize, db::Error> {
        let items: Vec<ItemId> = self
            .items
            .lock()
            .expect("never poisoned")
            .iter()
            .copied()
            .collect();
        let mut gone = Vec::new();
        for item in items {
            if matches!(storage.item(item).await, Ok(None)) {
                gone.push(item);
            }
        }
        let count = gone.len();
        if count > 0 {
            let rows: Vec<String> = gone.iter().map(ItemId::to_string).collect();
            self.db
                .write(move |tx| {
                    for row in rows {
                        tx.execute("DELETE FROM docs_documents WHERE item = ?1", [row])?;
                    }
                    Ok::<_, rusqlite::Error>(())
                })
                .await?;
            let mut items = self.items.lock().expect("never poisoned");
            for item in gone {
                items.remove(&item);
            }
        }
        Ok(count)
    }
}
