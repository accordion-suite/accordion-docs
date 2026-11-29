//! Templates (decision 30, step 8): the documents Docs comes with, each
//! person's own templates in a **Templates** folder in their Docs place,
//! and the page each person's new documents start with.
//!
//! A template is a document like any other. Using one copies its contents
//! into a new document, which starts in the browser as a draft, as
//! **Blank document** does, so nothing is saved until something changes.

use std::sync::OnceLock;

use accordion_core::db::rusqlite::OptionalExtension;
use accordion_core::db::{self, Database};
use accordion_core::storage::{Error, Item, ItemKind, Storage};
use accordion_types::{ItemId, UserId};
use serde::{Deserialize, Serialize};

use crate::model::{PageSetup, PageSize};
use crate::{PLACE, format, tables};

/// A template Docs comes with. The web app names it, in the reader's
/// language, by its ID.
pub(crate) struct BuiltIn {
    pub id: &'static str,
    /// "personal", "work", or "home", the gallery's groups.
    pub group: &'static str,
    /// Its page, as Docs' reader reads any page.
    file: &'static str,
}

/// The gallery's templates, in its order.
pub(crate) static BUILT_IN: &[BuiltIn] = &[
    BuiltIn {
        id: "resume",
        group: "personal",
        file: include_str!("../templates/resume.html"),
    },
    BuiltIn {
        id: "cover-letter",
        group: "personal",
        file: include_str!("../templates/cover-letter.html"),
    },
    BuiltIn {
        id: "letter",
        group: "personal",
        file: include_str!("../templates/letter.html"),
    },
    BuiltIn {
        id: "meeting-notes",
        group: "work",
        file: include_str!("../templates/meeting-notes.html"),
    },
    BuiltIn {
        id: "project-proposal",
        group: "work",
        file: include_str!("../templates/project-proposal.html"),
    },
    BuiltIn {
        id: "report",
        group: "work",
        file: include_str!("../templates/report.html"),
    },
    BuiltIn {
        id: "recipe",
        group: "home",
        file: include_str!("../templates/recipe.html"),
    },
    BuiltIn {
        id: "trip-plan",
        group: "home",
        file: include_str!("../templates/trip-plan.html"),
    },
];

pub(crate) fn built_in(id: &str) -> Option<(usize, &'static BuiltIn)> {
    BUILT_IN
        .iter()
        .enumerate()
        .find(|(_, template)| template.id == id)
}

impl BuiltIn {
    /// The template as Docs writes a document, through the schema, so its
    /// thumbnail is the document's.
    pub(crate) fn file(&self) -> Vec<u8> {
        format::file_from_version(self.file.as_bytes())
    }

    /// The template as a co-editing state, for a draft to start from.
    pub(crate) fn state(&self) -> Vec<u8> {
        format::version_state(self.file.as_bytes()).0
    }
}

/// Each built-in template's page thumbnail, made once.
pub(crate) fn thumbnail(index: usize) -> &'static [u8] {
    static THUMBNAILS: OnceLock<Vec<Vec<u8>>> = OnceLock::new();
    &THUMBNAILS.get_or_init(|| {
        BUILT_IN
            .iter()
            .map(|template| accordion_core::thumbnails::page_thumbnail(&template.file()))
            .collect()
    })[index]
}

/// The folder whose documents are a person's templates, at the top of
/// their Docs place.
pub(crate) const FOLDER: &str = "Templates";

/// `owner`'s **Templates** folder, if they have one. Any folder at the top
/// of their Docs place with that name counts, whatever its case.
pub(crate) async fn folder(storage: &Storage, owner: UserId) -> Result<Option<ItemId>, Error> {
    let top = storage.place_folder(owner, PLACE.id).await?;
    Ok(storage
        .children(top)
        .await?
        .into_iter()
        .find(|child| child.kind == ItemKind::Folder && child.name.eq_ignore_ascii_case(FOLDER))
        .map(|child| child.id))
}

/// `owner`'s **Templates** folder, made if they have none. `storage` acts
/// as the person, so the folder is theirs and their activity says so.
pub(crate) async fn folder_made(storage: &Storage, owner: UserId) -> Result<ItemId, Error> {
    if let Some(folder) = folder(storage, owner).await? {
        return Ok(folder);
    }
    let top = storage.place_folder(owner, PLACE.id).await?;
    match storage.create_folder(top, FOLDER).await {
        Ok(Item { id, .. }) => Ok(id),
        // Made a moment ago, such as from another tab, or a file of that
        // name is in the way.
        Err(Error::NameTaken { .. }) => folder(storage, owner)
            .await?
            .ok_or(Error::NameTaken { folder: false }),
        Err(err) => Err(err),
    }
}

/// A page as the web app sends and gets it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PageView {
    pub size: PageSize,
    pub landscape: bool,
    /// Top, right, bottom, and left, in points.
    pub margins: [f64; 4],
}

impl From<PageView> for PageSetup {
    fn from(page: PageView) -> Self {
        PageSetup {
            size: page.size,
            landscape: page.landscape,
            margins: page.margins,
        }
        .normalized()
    }
}

impl From<PageSetup> for PageView {
    fn from(page: PageSetup) -> Self {
        Self {
            size: page.size,
            landscape: page.landscape,
            margins: page.margins,
        }
    }
}

/// Each person's Docs settings.
#[derive(Clone)]
pub(crate) struct Settings {
    db: Database,
}

impl Settings {
    pub async fn open(db: Database) -> Result<Self, db::Error> {
        db.migrate(tables::OWNER, tables::MIGRATIONS).await?;
        Ok(Self { db })
    }

    /// The page `user`'s new documents start with, if they chose one with
    /// **Set as default** in **Page setup**.
    pub async fn page(&self, user: UserId) -> Result<Option<PageSetup>, db::Error> {
        let text: Option<Option<String>> = self
            .db
            .read(move |conn| {
                conn.query_row(
                    "SELECT page FROM docs_settings WHERE user = ?1",
                    [user.to_string()],
                    |row| row.get(0),
                )
                .optional()
            })
            .await?;
        Ok(text
            .flatten()
            .and_then(|text| serde_json::from_str::<PageView>(&text).ok())
            .map(PageSetup::from))
    }

    /// Sets the page `user`'s new documents start with, or with `None`, goes
    /// back to the paper of the browser's region.
    pub async fn set_page(&self, user: UserId, page: Option<PageSetup>) -> Result<(), db::Error> {
        let text = page
            .map(|page| serde_json::to_string(&PageView::from(page)).expect("pages always write"));
        self.db
            .write(move |tx| {
                tx.execute(
                    "INSERT INTO docs_settings (user, page) VALUES (?1, ?2)
                     ON CONFLICT (user) DO UPDATE SET page = excluded.page",
                    (user.to_string(), text),
                )?;
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{fonts, html};

    #[test]
    fn every_template_reads_back_as_docs_writes_it() {
        for template in BUILT_IN {
            let file = template.file();
            let read = html::read_document(&file);
            let again = html::read_document(&format::file_from_version(&file));
            assert_eq!(
                read.blocks, again.blocks,
                "{} changes when saved",
                template.id
            );
            assert_eq!(read.setup, again.setup, "{}", template.id);
            assert_eq!(read.parts, again.parts, "{}", template.id);
            assert!(read.setup.is_some(), "{} has no page", template.id);
            assert!(read.pictures.is_empty(), "{} has pictures", template.id);
        }
    }

    #[test]
    fn templates_use_only_fonts_docs_has() {
        for template in BUILT_IN {
            for font in fonts_in(template.file) {
                assert!(
                    fonts::replacement(&font).is_none(),
                    "{} uses {font}, which Docs doesn't have",
                    template.id
                );
            }
        }
    }

    /// Every font list a template's styles name.
    fn fonts_in(file: &str) -> Vec<String> {
        file.split("font-family:")
            .skip(1)
            .filter_map(|rest| rest.split([';', '"']).next())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn every_template_has_a_thumbnail_and_a_state() {
        for (index, template) in BUILT_IN.iter().enumerate() {
            let json: serde_json::Value = serde_json::from_slice(thumbnail(index)).unwrap();
            assert!(
                !json["lines"].as_array().unwrap().is_empty(),
                "{} has an empty thumbnail",
                template.id
            );
            assert!(!template.state().is_empty());
        }
    }
}
