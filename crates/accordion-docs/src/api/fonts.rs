//! The font pack (decision 43): the fonts in it for everyone signed in,
//! their files once the parts they're in are here, and the setting for
//! admins.

use std::sync::LazyLock;

use accordion_core::events::{Action, NewEvent};
use accordion_core::identity::SignedIn;
use accordion_core::packs::{State as PackState, Status};
use accordion_module::auth::actor;
use accordion_module::{ApiError, Authenticated};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};

use crate::DocsState;
use crate::font_pack::{self, FONT_PACK, VERSION};

/// A font as the web app lists it. Its parts tell the web app whether the
/// server has it now, from the ready parts.
#[derive(Serialize)]
struct FontView {
    name: &'static str,
    /// Its folder, for its files' addresses.
    id: &'static str,
    kind: &'static str,
    weights: &'static [u16],
    italic: bool,
    parts: &'static [String],
}

/// Every pack font, as JSON, made once.
static FONTS_JSON: LazyLock<String> = LazyLock::new(|| {
    let fonts: Vec<FontView> = font_pack::FONTS
        .iter()
        .map(|font| FontView {
            name: font.font.name,
            id: &font.id,
            kind: crate::fonts::kind_name(font.font.kind),
            weights: font.font.weights,
            italic: font.italic,
            parts: &font.parts,
        })
        .collect();
    serde_json::to_string(&fonts).expect("fonts as JSON")
});

fn status(state: &DocsState) -> Status {
    state
        .packs
        .status(FONT_PACK.id)
        .map(|status| status.borrow().clone())
        .unwrap_or(Status {
            parts: Vec::new(),
            state: PackState::Off,
            ready: Vec::new(),
        })
}

/// `GET /fonts`: every font in the pack, whether or not the pack is on, so
/// documents keep their fonts' names, and which parts of it are here.
pub(super) async fn list(
    State(state): State<DocsState>,
    Authenticated(_): Authenticated,
) -> Response {
    let status = status(&state);
    let body = format!(
        r#"{{"on":{},"ready":{},"version":{VERSION},"fonts":{}}}"#,
        status.is_on(),
        serde_json::to_string(&status.ready).expect("parts as JSON"),
        *FONTS_JSON
    );
    (
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ],
        body,
    )
        .into_response()
}

/// A font file, as `faces.json` in each of a font's folders lists it.
#[derive(Deserialize)]
struct FaceFile {
    file: String,
    style: String,
    weights: [u16; 2],
    range: Option<String>,
}

/// A font file, for the browser's FontFace.
#[derive(Serialize)]
pub(super) struct FaceView {
    url: String,
    style: String,
    /// The lightest and heaviest weights it has: the same for a file with
    /// one weight.
    weights: [u16; 2],
    /// The characters it has, as CSS's `unicode-range`, or none for every
    /// character.
    range: Option<String>,
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "This server doesn't have that font.")
}

/// `GET /fonts/{id}/faces`: a pack font's files in the parts that are
/// here.
pub(super) async fn faces(
    State(state): State<DocsState>,
    Authenticated(_): Authenticated,
    Path(id): Path<String>,
) -> Result<Json<Vec<FaceView>>, ApiError> {
    let font = font_pack::with_id(&id).ok_or_else(not_found)?;
    let mut faces = Vec::new();
    for part in &font.parts {
        let Some(folder) = state.packs.folder(FONT_PACK.id, part) else {
            continue;
        };
        let listed = match tokio::fs::read(folder.join(&font.id).join("faces.json")).await {
            Ok(listed) => listed,
            Err(err) => {
                tracing::warn!(%err, font = %font.id, part, "couldn't read a font's files");
                continue;
            }
        };
        let listed: Vec<FaceFile> = serde_json::from_slice(&listed).map_err(|err| {
            tracing::warn!(%err, font = %font.id, part, "a font's list of files is wrong");
            ApiError::server_problem()
        })?;
        faces.extend(
            listed
                .into_iter()
                .filter(|face| plain_file(&face.file))
                .map(|face| FaceView {
                    url: format!(
                        "/api/docs/fonts/{}/files/{part}/{}?v={VERSION}",
                        font.id, face.file
                    ),
                    style: face.style,
                    weights: face.weights,
                    range: face.range,
                }),
        );
    }
    if faces.is_empty() {
        return Err(not_found());
    }
    Ok(Json(faces))
}

/// Whether `file` is a font file's plain name, such as
/// `latin-400-normal.woff2`.
fn plain_file(file: &str) -> bool {
    file.strip_suffix(".woff2").is_some_and(|stem| {
        !stem.is_empty()
            && stem
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

/// `GET /fonts/{id}/files/{part}/{file}`: a font file, which browsers keep
/// for good, since its address names the pack's version.
pub(super) async fn file(
    State(state): State<DocsState>,
    Authenticated(_): Authenticated,
    Path((id, part, file)): Path<(String, String, String)>,
) -> Result<Response, ApiError> {
    let font = font_pack::with_id(&id).ok_or_else(not_found)?;
    if !font.parts.contains(&part) || !plain_file(&file) {
        return Err(not_found());
    }
    let folder = state
        .packs
        .folder(FONT_PACK.id, &part)
        .ok_or_else(not_found)?;
    let bytes = tokio::fs::read(folder.join(&font.id).join(&file))
        .await
        .map_err(|_| not_found())?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("font/woff2")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=31536000, immutable"),
            ),
        ],
        bytes,
    )
        .into_response())
}

/// The font pack's setting, for admins.
#[derive(Serialize)]
pub(super) struct PackView {
    /// The parts an admin chose, with Latin, or none while it's off.
    chosen: Vec<&'static str>,
    /// The parts that are here now.
    ready: Vec<&'static str>,
    /// `off`, `preparing`, `ready`, or `failed`.
    state: &'static str,
    /// While preparing, how many bytes of how many have come.
    done: u64,
    total: u64,
    /// Why the last download failed.
    problem: Option<String>,
    /// Every part an admin can choose.
    parts: Vec<PartView>,
    /// How many fonts the pack has in all.
    fonts: usize,
}

#[derive(Serialize)]
struct PartView {
    id: &'static str,
    /// Whether it comes whenever the pack is on, as Latin does.
    always: bool,
    /// What it downloads, in bytes.
    size: u64,
    /// How many fonts have files in it.
    fonts: usize,
}

impl From<&Status> for PackView {
    fn from(status: &Status) -> Self {
        let (state, done, total, problem) = match &status.state {
            PackState::Off => ("off", 0, 0, None),
            PackState::Preparing { done, total } => ("preparing", *done, *total, None),
            PackState::Ready => ("ready", 0, 0, None),
            PackState::Failed(problem) => ("failed", 0, 0, Some(problem.clone())),
        };
        Self {
            chosen: status.parts.clone(),
            ready: status.ready.clone(),
            state,
            done,
            total,
            problem,
            parts: FONT_PACK
                .parts
                .iter()
                .map(|part| PartView {
                    id: part.id,
                    always: part.always,
                    size: part.size(),
                    fonts: font_pack::FONTS
                        .iter()
                        .filter(|font| font.parts.iter().any(|id| id == part.id))
                        .count(),
                })
                .collect(),
            fonts: font_pack::FONTS.len(),
        }
    }
}

fn require_admin(me: &SignedIn) -> Result<(), ApiError> {
    if me.user.role.is_admin() {
        return Ok(());
    }
    Err(ApiError::new(
        StatusCode::FORBIDDEN,
        "Only admins can change the font pack.",
    ))
}

/// `GET /font-pack`: the setting, and how the download is doing.
pub(super) async fn pack(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
) -> Result<Json<PackView>, ApiError> {
    require_admin(&me)?;
    Ok(Json(PackView::from(&status(&state))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Choice {
    /// The parts to have, such as `["latin", "cyrillic"]`, or null to turn
    /// the pack off. Latin comes whenever the pack is on.
    parts: Option<Vec<String>>,
}

/// `PUT /font-pack`: turns the pack on with the parts given, which
/// download, or off, which removes its files. Documents keep their fonts'
/// names either way.
pub(super) async fn set_pack(
    State(state): State<DocsState>,
    Authenticated(me): Authenticated,
    Json(choice): Json<Choice>,
) -> Result<Json<PackView>, ApiError> {
    require_admin(&me)?;
    let before = status(&state).parts;
    let parts: Option<Vec<&str>> = choice
        .parts
        .as_ref()
        .map(|parts| parts.iter().map(String::as_str).collect());
    state
        .packs
        .set(FONT_PACK.id, parts.as_deref())
        .await
        .map_err(|err| match err {
            accordion_core::packs::Error::UnknownPart(_) => {
                ApiError::new(StatusCode::BAD_REQUEST, "The font pack has no such script.")
            }
            err => {
                tracing::error!(%err, "couldn't change the font pack");
                ApiError::server_problem()
            }
        })?;
    let now = status(&state);
    if now.parts != before {
        tracing::info!(user = %me.user.id, parts = %now.parts.join(","), "changed the font pack");
        let event = NewEvent::new(Action::PackChanged).details(serde_json::json!({
            "pack": FONT_PACK.id,
            "parts": now.parts,
        }));
        if let Err(err) = state.events.record(actor(&me), event).await {
            tracing::warn!(%err, "couldn't record a change to the font pack");
        }
    }
    Ok(Json(PackView::from(&now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_font_files_are_served() {
        assert!(plain_file("latin-400-normal.woff2"));
        assert!(plain_file("12-wght-italic.woff2"));
        for bad in [
            "../x.woff2",
            ".woff2",
            "a.woff",
            "A.woff2",
            "a/b.woff2",
            "faces.json",
        ] {
            assert!(!plain_file(bad), "{bad}");
        }
    }
}
