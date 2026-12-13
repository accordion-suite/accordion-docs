//! Who may use each of Docs' addresses, as decision 30's testing section
//! asks: the owner, an editor, a commenter, a viewer, and someone the
//! document isn't shared with, for every address and the WebSocket.

use std::collections::BTreeSet;

use accordion_core::storage::ShareLevel;
use accordion_types::{ItemId, Role};
use axum::http::StatusCode;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

mod common;

use common::*;

/// Who may use an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Needs {
    Viewer,
    Commenter,
    Editor,
    /// Only the comment's author, who is the owner here. Everyone else who
    /// can open the document is refused, not told it isn't there.
    Author,
    /// Everyone, each with their own: their documents, their settings, and
    /// Docs' own templates.
    Own,
    /// Admins only, such as the font pack's setting. Alex is the owner
    /// here; everyone else is refused.
    Admin,
    /// Only the document's owner, Alex, such as for a document in the
    /// trash, which is only in its owner's trash. Everyone else is told it
    /// isn't there, even those it's shared with.
    Owner,
}

/// What one case's request works on, made fresh for each person, so that
/// one person's change doesn't decide the next one's answer.
struct Fixture {
    n: usize,
    /// Alex's document, shared with everyone but Lee.
    document: String,
    /// A thread Alex started on it, and its first comment.
    thread: String,
    comment: String,
    /// The document's first version.
    version: String,
    /// A picture added to the document.
    picture: String,
    /// A Markdown file of Alex's in My Drive, shared as the document is.
    markdown: String,
    /// Another document of Alex's, shared as the first is, in the trash.
    trashed: String,
}

struct Case {
    method: &'static str,
    /// The address as `routes` writes it, to check that every address has a
    /// case.
    route: &'static str,
    needs: Needs,
    request: fn(&Fixture) -> (String, Option<Value>),
}

fn cases() -> Vec<Case> {
    use Needs::*;
    macro_rules! case {
        ($method:literal, $route:literal, $needs:expr, |$f:ident| $path:expr) => {
            case!($method, $route, $needs, |$f| $path, None)
        };
        ($method:literal, $route:literal, $needs:expr, |$f:ident| $path:expr, $body:expr) => {
            Case {
                method: $method,
                route: $route,
                needs: $needs,
                request: |#[allow(unused_variables)] $f: &Fixture| ($path, $body),
            }
        };
    }
    vec![
        case!("GET", "/documents", Own, |f| "/documents".into()),
        case!(
            "POST",
            "/documents",
            Own,
            |f| "/documents".into(),
            Some(json!({ "name": format!("New {}", f.n) }))
        ),
        case!("GET", "/documents/{id}", Viewer, |f| format!(
            "/documents/{}",
            f.document
        )),
        // A viewer's copy goes into their own Docs.
        case!(
            "POST",
            "/documents/{id}/copy",
            Viewer,
            |f| format!("/documents/{}/copy", f.document),
            Some(json!({ "name": format!("Copy {}", f.n) }))
        ),
        // Checked through a real WebSocket in `every_address_checks_access`.
        case!("GET", "/documents/{id}/live", Viewer, |f| format!(
            "/documents/{}/live",
            f.document
        )),
        case!("GET", "/documents/{id}/download", Viewer, |f| format!(
            "/documents/{}/download?as=html",
            f.document
        )),
        case!("POST", "/documents/{id}/images", Editor, |f| format!(
            "/documents/{}/images",
            f.document
        )),
        case!("GET", "/documents/{id}/images/{hash}", Viewer, |f| format!(
            "/documents/{}/images/{}",
            f.document, f.picture
        )),
        case!("GET", "/documents/{id}/preview", Viewer, |f| format!(
            "/documents/{}/preview",
            f.document
        )),
        case!("GET", "/documents/{id}/comments", Viewer, |f| format!(
            "/documents/{}/comments",
            f.document
        )),
        case!(
            "POST",
            "/documents/{id}/comments",
            Commenter,
            |f| format!("/documents/{}/comments", f.document),
            Some(json!({ "start": "AQID", "end": "BAUG", "text": "Is this right?" }))
        ),
        // Only those who can comment can mention anyone.
        case!("GET", "/documents/{id}/people", Commenter, |f| format!(
            "/documents/{}/people",
            f.document
        )),
        case!(
            "POST",
            "/documents/{id}/comments/{thread}",
            Commenter,
            |f| format!("/documents/{}/comments/{}", f.document, f.thread),
            Some(json!({ "text": "Yes." }))
        ),
        case!(
            "PATCH",
            "/documents/{id}/comments/{thread}",
            Commenter,
            |f| format!("/documents/{}/comments/{}", f.document, f.thread),
            Some(json!({ "resolved": true }))
        ),
        // Someone else's thread: its starter, or an editor.
        case!(
            "DELETE",
            "/documents/{id}/comments/{thread}",
            Editor,
            |f| format!("/documents/{}/comments/{}", f.document, f.thread)
        ),
        case!(
            "PATCH",
            "/documents/{id}/comments/{thread}/{comment}",
            Author,
            |f| format!(
                "/documents/{}/comments/{}/{}",
                f.document, f.thread, f.comment
            ),
            Some(json!({ "text": "Is this right now?" }))
        ),
        case!(
            "DELETE",
            "/documents/{id}/comments/{thread}/{comment}",
            Editor,
            |f| format!(
                "/documents/{}/comments/{}/{}",
                f.document, f.thread, f.comment
            )
        ),
        case!("GET", "/documents/{id}/versions", Editor, |f| format!(
            "/documents/{}/versions",
            f.document
        )),
        case!(
            "GET",
            "/documents/{id}/versions/{version}",
            Editor,
            |f| format!("/documents/{}/versions/{}", f.document, f.version)
        ),
        case!(
            "PUT",
            "/documents/{id}/versions/{version}/name",
            Editor,
            |f| format!("/documents/{}/versions/{}/name", f.document, f.version),
            Some(json!({ "name": "First draft" }))
        ),
        case!(
            "DELETE",
            "/documents/{id}/versions/{version}/name",
            Editor,
            |f| format!("/documents/{}/versions/{}/name", f.document, f.version)
        ),
        case!(
            "POST",
            "/documents/{id}/versions/{version}/restore",
            Editor,
            |f| format!("/documents/{}/versions/{}/restore", f.document, f.version)
        ),
        case!(
            "POST",
            "/documents/{id}/versions/{version}/copy",
            Editor,
            |f| format!("/documents/{}/versions/{}/copy", f.document, f.version),
            Some(json!({ "name": format!("Old {}", f.n) }))
        ),
        // Anyone who can open a document can use it as a template, as with
        // Make a copy.
        case!("GET", "/documents/{id}/template", Viewer, |f| format!(
            "/documents/{}/template",
            f.document
        )),
        case!(
            "POST",
            "/documents/{id}/template",
            Viewer,
            |f| format!("/documents/{}/template", f.document),
            Some(json!({ "name": format!("Template {}", f.n) }))
        ),
        case!("GET", "/templates", Own, |f| "/templates".into()),
        case!("GET", "/templates/{id}/state", Own, |f| {
            "/templates/resume/state".into()
        }),
        case!("GET", "/settings", Own, |f| "/settings".into()),
        case!(
            "PUT",
            "/settings",
            Own,
            |f| "/settings".into(),
            Some(json!({ "page": null }))
        ),
        // The font pack's fonts are for everyone signed in, its setting
        // for admins.
        case!("GET", "/fonts", Own, |f| "/fonts".into()),
        case!("GET", "/fonts/{id}/faces", Own, |f| "/fonts/poppins/faces"
            .into()),
        case!("GET", "/fonts/{id}/files/{part}/{file}", Own, |f| {
            "/fonts/poppins/files/latin/latin-400-normal.woff2?v=1".into()
        }),
        case!("GET", "/font-pack", Admin, |f| "/font-pack".into()),
        case!(
            "PUT",
            "/font-pack",
            Admin,
            |f| "/font-pack".into(),
            Some(json!({ "parts": ["latin"] }))
        ),
        // Opening a file with Docs needs only seeing the file.
        case!(
            "POST",
            "/imports",
            Viewer,
            |f| "/imports".into(),
            Some(json!({ "item": f.markdown, "confirmed": true }))
        ),
        // Everyone has a trash of their own.
        case!("GET", "/trash", Own, |f| "/trash".into()),
        case!("DELETE", "/trash", Own, |f| "/trash".into()),
        case!("POST", "/trash/{id}/restore", Owner, |f| format!(
            "/trash/{}/restore",
            f.trashed
        )),
        case!("DELETE", "/trash/{id}", Owner, |f| format!(
            "/trash/{}",
            f.trashed
        )),
    ]
}

/// Every method and address that `routes` in `src/api.rs` serves.
fn served() -> BTreeSet<(String, String)> {
    let source = include_str!("../src/api.rs");
    let routes = source.split("fn routes(").nth(1).unwrap();
    let mut served = BTreeSet::new();
    for call in routes.split(".route(").skip(1) {
        let call = call.split(".with_state").next().unwrap();
        let path = call.split('"').nth(1).unwrap();
        for method in ["get", "post", "put", "patch", "delete"] {
            let handler = format!("{method}(");
            let starts = call.match_indices(&handler).any(|(at, _)| {
                at == 0
                    || !call.as_bytes()[at - 1].is_ascii_alphanumeric()
                        && call.as_bytes()[at - 1] != b'_'
            });
            if starts {
                served.insert((method.to_uppercase(), path.to_owned()));
            }
        }
    }
    served
}

#[test]
fn every_address_has_a_case() {
    let listed: BTreeSet<(String, String)> = cases()
        .iter()
        .map(|case| (case.method.to_owned(), case.route.to_owned()))
        .collect();
    let served = served();
    assert!(served.len() > 25, "found only {served:?}");
    let missing: Vec<_> = served.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "Add a case to `cases` for each new address, saying who may use it: {missing:?}"
    );
    let extra: Vec<_> = listed.difference(&served).collect();
    assert!(extra.is_empty(), "These cases name no address: {extra:?}");
}

struct People {
    lee: Person,
    kim: Person,
    ray: Person,
}

async fn people(server: &Server) -> People {
    People {
        lee: person(&server.identity, "lee", "Lee Park", Role::User).await,
        kim: person(&server.identity, "kim", "Kim Ito", Role::User).await,
        ray: person(&server.identity, "ray", "Ray Cho", Role::User).await,
    }
}

async fn fixture(server: &Server, people: &People, picture: &[u8], n: usize) -> Fixture {
    let alex = &server.alex;
    let (status, made) = server
        .api(
            alex,
            "POST",
            "/documents",
            Some(json!({ "name": format!("Plans {n}") })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let document = made["id"].as_str().unwrap().to_owned();

    let (status, _, added) = server
        .send(
            alex,
            "POST",
            &format!("/documents/{document}/images"),
            picture.to_vec(),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let added: Value = serde_json::from_slice(&added).unwrap();

    let (status, view) = server
        .api(
            alex,
            "POST",
            &format!("/documents/{document}/comments"),
            Some(json!({ "start": "AQID", "end": "BAUG", "text": "Mine" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
    let thread = &view["threads"][0];

    let (status, versions) = server
        .api(
            alex,
            "GET",
            &format!("/documents/{document}/versions"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{versions}");
    let versions = versions["versions"].as_array().unwrap();

    let storage = server.as_person(alex);
    let my_drive = server.storage.top_folder(alex.id).await.unwrap();
    let markdown = storage
        .create_file(my_drive, &format!("Notes {n}.md"), b"# Notes\n".as_slice())
        .await
        .unwrap()
        .id;

    let (status, made) = server
        .api(
            alex,
            "POST",
            "/documents",
            Some(json!({ "name": format!("Old plans {n}") })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{made}");
    let trashed: ItemId = made["id"].as_str().unwrap().parse().unwrap();

    let document_id: ItemId = document.parse().unwrap();
    for (person, level) in [
        (&server.sam, ShareLevel::Editor),
        (&people.ray, ShareLevel::Commenter),
        (&people.kim, ShareLevel::Viewer),
    ] {
        for item in [document_id, markdown, trashed] {
            storage
                .share(item, person.id, level, alex.id)
                .await
                .unwrap();
        }
    }
    storage.delete(trashed).await.unwrap();
    Fixture {
        n,
        document,
        thread: thread["id"].as_str().unwrap().to_owned(),
        comment: thread["comments"][0]["id"].as_str().unwrap().to_owned(),
        // The oldest, so restoring it changes the document.
        version: versions.last().unwrap()["id"].as_str().unwrap().to_owned(),
        picture: added["hash"].as_str().unwrap().to_owned(),
        markdown: markdown.to_string(),
        trashed: trashed.to_string(),
    }
}

/// The status a WebSocket upgrade answers with: 101 once it's open.
async fn upgrade(address: std::net::SocketAddr, person: &Person, path: &str) -> StatusCode {
    let mut request = format!("ws://{address}/api/docs{path}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", person.bearer.parse().unwrap());
    match tokio_tungstenite::connect_async(request).await {
        Ok(_) => StatusCode::SWITCHING_PROTOCOLS,
        Err(tungstenite::Error::Http(response)) => response.status(),
        Err(err) => panic!("couldn't reach {path}: {err}"),
    }
}

#[tokio::test]
async fn every_address_checks_access() {
    let server = start().await;
    server.add_pack_font();
    let people = people(&server).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let picture = photo(dir.path(), 40, 30);

    let mut n = 0;
    for case in cases() {
        let label = format!("{} {}", case.method, case.route);
        let everyone = [
            ("lee", &people.lee, None),
            ("kim", &people.kim, Some(Needs::Viewer)),
            ("ray", &people.ray, Some(Needs::Commenter)),
            ("sam", &server.sam, Some(Needs::Editor)),
            ("alex", &server.alex, Some(Needs::Author)),
        ];
        for (name, person, has) in everyone {
            n += 1;
            let f = fixture(&server, &people, &picture, n).await;
            let (path, body) = (case.request)(&f);
            let (status, reply) = if case.route.ends_with("/live") {
                (upgrade(address, person, &path).await, Value::Null)
            } else if case.route.ends_with("/images") {
                let (status, _, reply) = server
                    .send(person, case.method, &path, picture.clone())
                    .await;
                (
                    status,
                    Value::String(String::from_utf8_lossy(&reply).into()),
                )
            } else {
                server.api(person, case.method, &path, body).await
            };
            let allowed = match (case.needs, has) {
                (Needs::Own, _) => true,
                (Needs::Admin | Needs::Owner, _) => name == "alex",
                (_, None) => false,
                (needs, Some(has)) => has >= needs,
            };
            if allowed {
                assert!(
                    status.is_success() || status == StatusCode::SWITCHING_PROTOCOLS,
                    "{label} as {name}: expected access, got {status}: {reply}"
                );
            } else if has.is_none() && case.needs != Needs::Admin || case.needs == Needs::Owner {
                assert_eq!(
                    status,
                    StatusCode::NOT_FOUND,
                    "{label} as {name}: expected \"not found\": {reply}"
                );
            } else {
                assert_eq!(status, StatusCode::FORBIDDEN, "{label} as {name}: {reply}");
            }
        }
    }
}

#[tokio::test]
async fn every_address_needs_signing_in() {
    let server = start().await;
    server.add_pack_font();
    let people = people(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(&server, &people, &photo(dir.path(), 40, 30), 1).await;
    let signed_out = Person {
        id: server.alex.id,
        bearer: "Bearer not-a-session".into(),
        session: server.alex.session.clone(),
    };
    for case in cases() {
        let (path, body) = (case.request)(&f);
        let (status, reply) = server.api(&signed_out, case.method, &path, body).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "{} {}: {reply}",
            case.method,
            case.route
        );
    }
}
