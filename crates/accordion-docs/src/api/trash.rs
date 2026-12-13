//! Docs' trash: the person's documents in Drive's trash that were in their
//! Docs place, to restore or delete for good, as Notes' trash does. Moving
//! a document to the trash goes through Drive's API, as for any file.

use accordion_core::storage::{Item, ItemKind};
use accordion_module::{ApiError, Authenticated};
use accordion_types::{ItemId, UserId};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Serialize;

use super::{DocumentView, is_document};
use crate::{DocsState, PLACE};

/// A document in the trash.
#[derive(Serialize)]
pub(super) struct TrashedView {
    #[serde(flatten)]
    document: DocumentView,
    trashed_at: String,
}

#[derive(Serialize)]
pub(super) struct TrashView {
    /// Most recently trashed first.
    documents: Vec<TrashedView>,
}

/// `user`'s documents in the trash: files that were in their Docs place
/// when they went. A document in a folder that went to the trash with it
/// stays with its folder, which Drive's trash shows.
async fn trashed(state: &DocsState, user: UserId) -> Result<Vec<Item>, ApiError> {
    let top = state.storage.place_folder(user, PLACE.id).await?;
    let mut documents = Vec::new();
    for item in state.storage.trash(user).await? {
        let Some(parent) = item.parent else { continue };
        if matches!(item.kind, ItemKind::File { .. })
            && state.storage.path_within(top, parent).await?.is_some()
            && is_document(state, &item).await?
        {
            documents.push(item);
        }
    }
    Ok(documents)
}

/// One of `user`'s documents in the trash, or "not found".
async fn trashed_one(state: &DocsState, user: UserId, id: ItemId) -> Result<Item, ApiError> {
    trashed(state, user)
        .await?
        .into_iter()
        .find(|item| item.id == id)
        .ok_or_else(ApiError::not_found)
}

/// `GET /trash`: the person's documents in the trash.
pub(super) async fn list(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
) -> Result<Json<TrashView>, ApiError> {
    let documents = trashed(&state, me.user.id)
        .await?
        .into_iter()
        .map(|item| {
            let trashed_at = item.trashed_at.clone().unwrap_or_default();
            TrashedView {
                document: DocumentView::new(&state, item, "owner", None),
                trashed_at,
            }
        })
        .collect();
    Ok(Json(TrashView { documents }))
}

/// `POST /trash/{id}/restore`: takes a document out of the trash.
pub(super) async fn restore(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Path(id): Path<ItemId>,
) -> Result<Json<DocumentView>, ApiError> {
    trashed_one(&state, me.user.id, id).await?;
    let storage = state.storage.acting_as(accordion_module::auth::actor(&me));
    let item = storage.restore(id).await?;
    Ok(Json(DocumentView::new(&state, item, "owner", None)))
}

/// `DELETE /trash/{id}`: deletes a document in the trash for good. Its
/// comments and pictures go at Docs' next daily tidy.
pub(super) async fn delete_forever(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Path(id): Path<ItemId>,
) -> Result<StatusCode, ApiError> {
    trashed_one(&state, me.user.id, id).await?;
    let storage = state.storage.acting_as(accordion_module::auth::actor(&me));
    storage.delete_forever(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /trash`: deletes every document in the trash for good. Other
/// files in Drive's trash stay.
pub(super) async fn empty(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
) -> Result<StatusCode, ApiError> {
    let storage = state.storage.acting_as(accordion_module::auth::actor(&me));
    for item in trashed(&state, me.user.id).await? {
        storage.delete_forever(item.id).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
