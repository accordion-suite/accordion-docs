//! Accordion Docs: documents edited together, live, as in Google Docs
//! (decision 30 in the `accordion` repo's `docs/decisions`).
//!
//! Each document is an HTML file that any browser opens, kept in its
//! owner's Docs place, which Drive shows as a tab beside My Drive
//! (decision 32). The file carries its own co-editing state in a data
//! block, so a document copied, synced, or restored from a backup still
//! opens in Docs with its history of edits. Core's co-editing service runs
//! the editing, and this crate gives it the format.

mod api;
pub mod comments;
pub mod docx;
pub mod font_pack;
pub mod fonts;
mod format;
pub mod html;
mod images;
pub mod import;
mod known;
pub mod markdown;
pub mod model;
pub mod odt;
mod office;
pub mod picture;
pub mod style;
mod tables;
mod templates;
pub mod yjs;

use accordion_core::coedit::CoEditing;
use accordion_core::events::Events;
use accordion_core::identity::Identity;
use accordion_core::live::Live;
use accordion_core::packs::Packs;
use accordion_core::storage::{AppPlace, Storage};
use accordion_core::texts::Texts;
use accordion_core::thumbnails::Thumbnails;
use accordion_module::{BoxFuture, Module, Routes, Services, StartError, Started, Stopping};
use axum::extract::FromRef;

use crate::comments::Comments;
use crate::images::Images;
use crate::known::Known;
use crate::templates::Settings;

/// Docs' place beside My Drive.
pub(crate) const PLACE: AppPlace = AppPlace {
    id: "docs",
    name: "Docs",
};

/// The Docs module. Add it to the server's list of modules.
pub struct Docs;

impl Module for Docs {
    fn id(&self) -> &'static str {
        "docs"
    }

    fn name(&self) -> &'static str {
        "Docs"
    }

    /// Documents are files in Drive.
    fn requires(&self) -> &'static [&'static str] {
        &["drive"]
    }

    fn start(
        &self,
        services: Services,
        stopping: Stopping,
    ) -> BoxFuture<Result<Started, StartError>> {
        Box::pin(async move {
            services.storage.add_place(PLACE);
            let images = Images::open(services.db.clone()).await?;
            let comments = Comments::open(services.db.clone()).await?;
            let known = Known::open(services.db.clone()).await?;
            let settings = Settings::open(services.db).await?;
            // The font pack (decision 43), which an admin turns on.
            services.packs.register(&font_pack::FONT_PACK).await?;
            let state = DocsState {
                identity: services.identity,
                storage: services.storage.clone(),
                coediting: services.coediting,
                thumbnails: services.thumbnails,
                live: services.live,
                images: images.clone(),
                comments: comments.clone(),
                known: known.clone(),
                settings,
                events: services.events,
                packs: services.packs,
                texts: services.texts,
            };
            Ok(Started {
                routes: Routes {
                    api: Some(api::routes(state)),
                    ..Routes::default()
                },
                background: Some(Box::pin(tidy(
                    images,
                    comments,
                    known,
                    services.storage,
                    stopping,
                ))),
            })
        })
    }
}

/// Once a day, from a minute after starting, leaves out pictures no
/// document has used for months, and lets go of what Docs keeps about
/// documents deleted for good.
async fn tidy(
    images: Images,
    comments: Comments,
    known: Known,
    storage: Storage,
    stopping: Stopping,
) {
    let work = async {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        loop {
            match images.tidy().await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "left out pictures no document uses"),
                Err(err) => tracing::warn!(%err, "couldn't tidy documents' pictures"),
            }
            match comments.tidy(&storage).await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "let go of deleted documents' comments"),
                Err(err) => tracing::warn!(%err, "couldn't tidy documents' comments"),
            }
            match known.tidy(&storage).await {
                Ok(0) => {}
                Ok(removed) => tracing::info!(removed, "forgot documents deleted for good"),
                Err(err) => tracing::warn!(%err, "couldn't tidy the documents Docs knows"),
            }
            tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
        }
    };
    tokio::select! {
        () = work => {}
        () = stopping.wait() => {}
    }
}

#[derive(Clone)]
struct DocsState {
    identity: Identity,
    storage: Storage,
    coediting: CoEditing,
    thumbnails: Thumbnails,
    /// Hints for browsers that have a document open, when its comments
    /// change.
    live: Live,
    /// Pictures in documents, while they're open.
    images: Images,
    /// Comments on documents.
    comments: Comments,
    /// The files Docs has seen as documents.
    known: Known,
    /// Each person's Docs settings.
    settings: Settings,
    /// The event log, which rings people's bells about comments.
    events: Events,
    /// The font pack's files, once an admin turns it on.
    packs: Packs,
    /// Files' text, which search looks through.
    texts: Texts,
}

impl FromRef<DocsState> for Identity {
    fn from_ref(state: &DocsState) -> Self {
        state.identity.clone()
    }
}
