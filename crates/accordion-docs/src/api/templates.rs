//! Templates and settings in `/api/docs` (decision 30, step 8): the
//! gallery, a template's contents for a new document to start from,
//! **Save as template**, and the page new documents start with.

use std::collections::{HashMap, HashSet};

use accordion_core::storage::Access;
use accordion_module::{ApiError, Authenticated};
use accordion_types::{ItemId, UserId};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use super::{
    DocumentView, access_name, copy_stem, create_numbered, current_contents, documents_in,
    is_document, reach,
};
use crate::templates::{self, BUILT_IN, PageView, Used};
use crate::{DocsState, format};

#[derive(Serialize)]
pub(super) struct TemplatesView {
    /// Docs' own, in the gallery's order.
    built_in: Vec<BuiltInView>,
    /// The person's **Templates** folder, once they have one.
    folder: Option<ItemId>,
    /// The documents in it, by name.
    yours: Vec<DocumentView>,
    /// Templates others shared with the person: documents in their
    /// owners' **Templates** folders. By owner, then name.
    shared: Vec<DocumentView>,
    /// The templates the person started documents from, newest first,
    /// leaving out ones they can no longer use.
    recent: Vec<RecentView>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RecentView {
    BuiltIn(&'static str),
    Document(DocumentView),
}

#[derive(Serialize)]
struct BuiltInView {
    id: &'static str,
    group: &'static str,
}

/// `GET /templates`: the template gallery.
pub(super) async fn list(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
) -> Result<Json<TemplatesView>, ApiError> {
    let user = me.user.id;
    let folder = templates::folder(&state.storage, user).await?;
    let mut yours: Vec<DocumentView> = match folder {
        Some(folder) => documents_in(&state, folder)
            .await?
            .into_iter()
            .map(|item| DocumentView::new(&state, item, "owner", None))
            .collect(),
        None => Vec::new(),
    };
    yours.sort_by_key(|template| template.name.to_lowercase());

    // Each owner's Templates folder, looked up once.
    let mut folders: HashMap<UserId, Option<ItemId>> = HashMap::new();
    let mut names: HashMap<UserId, Option<String>> = HashMap::new();
    let mut seen = HashSet::new();
    let mut shared = Vec::new();
    for found in state.storage.shared_with(user).await? {
        let access = access_name(Access::from(found.share.level));
        let owner = found.item.owner;
        let owner_folder = match folders.get(&owner) {
            Some(folder) => *folder,
            None => {
                let folder = templates::folder(&state.storage, owner).await?;
                folders.insert(owner, folder);
                folder
            }
        };
        let Some(owner_folder) = owner_folder else {
            continue;
        };
        let items = if found.item.kind == accordion_core::storage::ItemKind::Folder {
            documents_in(&state, found.item.id).await?
        } else if is_document(&state, &found.item).await? {
            vec![found.item]
        } else {
            Vec::new()
        };
        for item in items {
            if !seen.insert(item.id)
                || state
                    .storage
                    .path_within(owner_folder, item.id)
                    .await?
                    .is_none()
            {
                continue;
            }
            let name = match names.get(&owner) {
                Some(name) => name.clone(),
                None => {
                    let name = state
                        .identity
                        .user(owner)
                        .await
                        .ok()
                        .flatten()
                        .map(|user| user.display_name);
                    names.insert(owner, name.clone());
                    name
                }
            };
            shared.push(DocumentView::new(&state, item, access, name));
        }
    }
    shared.sort_by(|a, b| {
        a.owner
            .cmp(&b.owner)
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let recent = state
        .settings
        .recent(user)
        .await
        .map_err(settings_problem)?
        .into_iter()
        .filter_map(|used| match used {
            Used::BuiltIn(id) => {
                templates::built_in(&id).map(|found| RecentView::BuiltIn(found.id))
            }
            Used::Document(id) => yours
                .iter()
                .chain(&shared)
                .find(|template| template.id == id)
                .cloned()
                .map(RecentView::Document),
        })
        .collect();

    Ok(Json(TemplatesView {
        built_in: BUILT_IN
            .iter()
            .map(|template| BuiltInView {
                id: template.id,
                group: template.group,
            })
            .collect(),
        folder,
        yours,
        shared,
        recent,
    }))
}

fn built_in(id: &str) -> Result<&'static templates::BuiltIn, ApiError> {
    templates::built_in(id).ok_or_else(ApiError::not_found)
}

/// A co-editing state, sent as it is.
fn state_response(update: Vec<u8>) -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        update,
    )
        .into_response()
}

/// `GET /templates/{id}/state`: one of Docs' templates as a co-editing
/// state, for a new document to start from in the browser.
pub(super) async fn built_in_state(
    Authenticated(_): Authenticated,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let template = built_in(&id)?;
    let update = off_thread(move || template.state()).await?;
    Ok(state_response(update))
}

/// `GET /documents/{id}/template`: a document as a co-editing state for a
/// new document to start from, as a template, with everyone's latest
/// edits. Anyone who can open it can use it. It has none of the document's
/// comments, since they belong to the document.
pub(super) async fn document_state(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Path(id): Path<ItemId>,
) -> Result<Response, ApiError> {
    let (item, _) = reach(&state, &me, id).await?;
    let (_, contents) = current_contents(&state, id, item).await?;
    let (update, pictures) = off_thread(move || format::version_state(&contents)).await?;
    // The new document's file is written with them.
    state.images.remember(pictures);
    Ok(state_response(update))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveTemplate {
    /// The template's name, which gets `.html` if it doesn't end with it,
    /// and a number if it's taken.
    name: String,
}

/// `POST /documents/{id}/template`: **Save as template**, a copy of a
/// document in the person's **Templates** folder, which is made if they
/// have none. It has everyone's latest edits but no comments. Anyone who
/// can open the document can, as with **Make a copy**.
pub(super) async fn save(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Path(id): Path<ItemId>,
    Json(request): Json<SaveTemplate>,
) -> Result<(StatusCode, Json<DocumentView>), ApiError> {
    let (item, _) = reach(&state, &me, id).await?;
    let stem = copy_stem(&request.name)?.to_owned();
    let (_, contents) = current_contents(&state, id, item).await?;
    let file = off_thread(move || format::file_from_version(&contents)).await?;
    let storage = state.storage.acting_as(accordion_module::auth::actor(&me));
    let folder = templates::folder_made(&storage, me.user.id).await?;
    let made = create_numbered(&storage, folder, &stem, &file)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::CONFLICT,
                "Your Templates folder has too many templates with that name. Choose another name.",
            )
        })?;
    Ok((
        StatusCode::CREATED,
        Json(DocumentView::new(&state, made, "owner", None)),
    ))
}

#[derive(Serialize)]
pub(super) struct SettingsView {
    /// The page new documents start with, or `null` for the paper of the
    /// browser's region with 1-inch margins.
    page: Option<PageView>,
    /// Whether Docs' home shows **Start a new document**.
    show_templates: bool,
    /// The font pack's fonts in the person's font menu (decision 43).
    fonts: Vec<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ChangeSettings {
    /// The page new documents start with, or `null` for the paper of the
    /// browser's region. Left as it is when not given.
    #[serde(default, deserialize_with = "given")]
    page: Option<Option<PageView>>,
    show_templates: Option<bool>,
    /// The font pack's fonts for the person's font menu, in place of the
    /// ones before. Names that aren't pack fonts are left out.
    fonts: Option<Vec<String>>,
}

/// Tells a field given as `null` from one not given at all.
fn given<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// `GET /settings`: the person's Docs settings.
pub(super) async fn settings(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
) -> Result<Json<SettingsView>, ApiError> {
    Ok(Json(settings_view(&state, me.user.id).await?))
}

async fn settings_view(state: &DocsState, user: UserId) -> Result<SettingsView, ApiError> {
    let page = state.settings.page(user).await.map_err(settings_problem)?;
    let show_templates = state
        .settings
        .show_templates(user)
        .await
        .map_err(settings_problem)?;
    let fonts = state.settings.fonts(user).await.map_err(settings_problem)?;
    Ok(SettingsView {
        page: page.map(PageView::from),
        show_templates,
        fonts,
    })
}

/// `PUT /settings`: changes the person's Docs settings, leaving out any
/// not given. Margins that don't fit the paper are made to fit, as **Page
/// setup** does.
pub(super) async fn change_settings(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Json(request): Json<ChangeSettings>,
) -> Result<Json<SettingsView>, ApiError> {
    let user = me.user.id;
    if let Some(page) = request.page {
        let page = page.map(crate::model::PageSetup::from);
        state
            .settings
            .set_page(user, page)
            .await
            .map_err(settings_problem)?;
    }
    if let Some(show) = request.show_templates {
        state
            .settings
            .set_show_templates(user, show)
            .await
            .map_err(settings_problem)?;
    }
    if let Some(fonts) = request.fonts {
        state
            .settings
            .set_fonts(user, &fonts)
            .await
            .map_err(settings_problem)?;
    }
    Ok(Json(settings_view(&state, user).await?))
}

pub(super) fn settings_problem(err: accordion_core::db::Error) -> ApiError {
    tracing::error!("couldn't read or keep Docs settings: {err}");
    ApiError::server_problem()
}

async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work).await.map_err(|err| {
        tracing::error!("couldn't read a template: {err}");
        ApiError::server_problem()
    })
}
