//! Docs' tables, and the migrations that make them.

use accordion_core::db::Migration;

/// The owner of Docs' tables.
pub(crate) const OWNER: &str = "docs";

pub(crate) static MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "Keep pictures in documents",
        sql: "
CREATE TABLE docs_images (
    hash TEXT PRIMARY KEY,
    content_type TEXT NOT NULL,
    contents BLOB NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    -- When a document last used it, in seconds since 1970.
    used_at INTEGER NOT NULL
) STRICT;
CREATE INDEX docs_images_used_at ON docs_images (used_at);
",
    },
    Migration {
        version: 2,
        name: "Keep documents' comments",
        sql: "
-- Each document's comment threads, as the JSON its file carries. A row
-- means the file's comments were read in, so an empty list is a document
-- whose comments were all deleted.
CREATE TABLE docs_comments (
    item TEXT PRIMARY KEY,
    threads TEXT NOT NULL
) STRICT;
",
    },
    Migration {
        version: 3,
        name: "Keep each person's Docs settings",
        sql: "
-- The page a person's new documents start with, as JSON, from Page
-- setup's Set as default. NULL follows the browser's region.
CREATE TABLE docs_settings (
    user TEXT PRIMARY KEY,
    page TEXT
) STRICT;
",
    },
    Migration {
        version: 4,
        name: "Remember which files are documents",
        sql: "
-- Every file Docs has seen as a document, so one another program saved
-- without Docs' marker stays a document.
CREATE TABLE docs_documents (
    item TEXT PRIMARY KEY
) STRICT;
",
    },
    Migration {
        version: 5,
        name: "Keep each person's recent templates",
        sql: "
-- Whether Docs' home shows Start a new document, and the templates the
-- person started documents from, newest first, as JSON.
ALTER TABLE docs_settings ADD COLUMN show_templates INTEGER NOT NULL DEFAULT 1;
ALTER TABLE docs_settings ADD COLUMN recent_templates TEXT NOT NULL DEFAULT '[]';
",
    },
    Migration {
        version: 6,
        name: "Keep each person's fonts from the font pack",
        sql: "
-- The font pack's fonts the person added to their font menu (decision 43),
-- as a JSON list of names.
ALTER TABLE docs_settings ADD COLUMN fonts TEXT NOT NULL DEFAULT '[]';
",
    },
];
