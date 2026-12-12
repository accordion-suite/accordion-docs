//! The font pack (decision 43): every pack font's name whether or not the
//! pack is on, its files once their part is here, the setting for admins,
//! and each person's own fonts.

mod common;

use accordion_core::events::Action;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use common::{Person, start};

/// A request to `router`, as `person`: the status, a header, and the body.
async fn call(
    router: &Router,
    person: &Person,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Option<String>, Option<String>, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/docs{path}"))
        .header("authorization", &person.bearer);
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let (kind, cache) = (header("content-type"), header("cache-control"));
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, kind, cache, bytes.to_vec())
}

async fn json_of(
    router: &Router,
    person: &Person,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, _, _, bytes) = call(router, person, method, path, body).await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, value)
}

#[tokio::test]
async fn the_pack_serves_its_fonts_once_its_parts_are_here() {
    let server = start().await;
    let (alex, sam) = (&server.alex, &server.sam);

    // Off: everyone still gets every pack font's name, so documents keep
    // theirs, but no files.
    let (status, fonts) = json_of(&server.router, sam, "GET", "/fonts", None).await;
    assert_eq!(status, StatusCode::OK, "{fonts}");
    assert_eq!(fonts["on"], false);
    assert_eq!(fonts["ready"], json!([]));
    let listed = fonts["fonts"].as_array().unwrap();
    assert!(listed.len() > 2000, "{}", listed.len());
    let poppins = listed
        .iter()
        .find(|font| font["name"] == "Poppins")
        .expect("Poppins");
    assert_eq!(poppins["kind"], "sans-serif");
    assert_eq!(poppins["italic"], true);
    assert!(
        poppins["parts"]
            .as_array()
            .unwrap()
            .contains(&json!("latin"))
    );
    // The web app's own fonts aren't in the pack.
    assert!(listed.iter().all(|font| font["name"] != "Arimo"));
    let (status, _) = json_of(&server.router, sam, "GET", "/fonts/poppins/faces", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Only admins see and change the setting.
    let (status, _) = json_of(&server.router, sam, "GET", "/font-pack", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = json_of(
        &server.router,
        sam,
        "PUT",
        "/font-pack",
        Some(json!({ "parts": ["latin"] })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, pack) = json_of(&server.router, alex, "GET", "/font-pack", None).await;
    assert_eq!(status, StatusCode::OK, "{pack}");
    assert_eq!(pack["state"], "off");
    let parts = pack["parts"].as_array().unwrap();
    assert_eq!(parts[0]["id"], "latin");
    assert_eq!(parts[0]["always"], true);
    assert!(parts[0]["size"].as_u64().unwrap() > 100_000_000);
    assert!(
        parts
            .iter()
            .any(|part| part["id"] == "japanese" && part["always"] == false)
    );
    let (status, _) = json_of(
        &server.router,
        alex,
        "PUT",
        "/font-pack",
        Some(json!({ "parts": ["klingon"] })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Latin's files are here, as after a download.
    let latin = server.data_dir().join("cache/packs/fonts/latin");
    std::fs::create_dir_all(latin.join("poppins")).unwrap();
    std::fs::write(
        latin.join("poppins/faces.json"),
        r#"[{"file":"latin-400-normal.woff2","style":"normal","weights":[400,400],"range":"U+0000-00FF"},
            {"file":"../escaped.woff2","style":"normal","weights":[700,700],"range":null}]"#,
    )
    .unwrap();
    std::fs::write(
        latin.join("poppins/latin-400-normal.woff2"),
        b"wOF2 poppins",
    )
    .unwrap();
    std::fs::write(
        server.data_dir().join("cache/packs/fonts/secret.woff2"),
        b"no",
    )
    .unwrap();
    let restarted = server.restarted().await;
    let router = &restarted.router;

    let (_, fonts) = json_of(router, sam, "GET", "/fonts", None).await;
    assert_eq!(fonts["on"], true);
    assert_eq!(fonts["ready"], json!(["latin"]));
    let (status, faces) = json_of(router, sam, "GET", "/fonts/poppins/faces", None).await;
    assert_eq!(status, StatusCode::OK, "{faces}");
    // A name that isn't a font file's is left out.
    assert_eq!(
        faces,
        json!([{
            "url": "/api/docs/fonts/poppins/files/latin/latin-400-normal.woff2?v=1",
            "style": "normal",
            "weights": [400, 400],
            "range": "U+0000-00FF",
        }])
    );
    let (status, kind, cache, bytes) = call(
        router,
        sam,
        "GET",
        "/fonts/poppins/files/latin/latin-400-normal.woff2?v=1",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"wOF2 poppins");
    assert_eq!(kind.as_deref(), Some("font/woff2"));
    assert!(cache.unwrap().contains("immutable"));
    // Only a font's own files, in parts it has, by plain names.
    for path in [
        "/fonts/poppins/files/latin/faces.json",
        "/fonts/poppins/files/latin/..%2F..%2Fsecret.woff2",
        "/fonts/poppins/files/japanese/latin-400-normal.woff2",
        "/fonts/roboto-slab/files/latin/latin-400-normal.woff2",
        "/fonts/nothing/files/latin/latin-400-normal.woff2",
        "/fonts/..%2Fpoppins/files/latin/latin-400-normal.woff2",
    ] {
        let (status, _, _, _) = call(router, sam, "GET", path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // Off removes the files and is in the admin log. Names stay.
    let (status, pack) = json_of(
        router,
        alex,
        "PUT",
        "/font-pack",
        Some(json!({ "parts": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pack}");
    assert_eq!(pack["state"], "off");
    assert!(!latin.exists());
    let (status, _) = json_of(router, sam, "GET", "/fonts/poppins/faces", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, fonts) = json_of(router, sam, "GET", "/fonts", None).await;
    assert_eq!(fonts["on"], false);
    assert!(fonts["fonts"].as_array().unwrap().len() > 2000);
    let logged = server.events.admin_log(None, 10).await.unwrap();
    let change = logged
        .iter()
        .find(|event| event.action == Action::PackChanged)
        .expect("the change is in the admin log");
    assert_eq!(change.details, json!({ "pack": "fonts", "parts": [] }));
}

#[tokio::test]
async fn people_keep_their_own_pack_fonts() {
    let server = start().await;
    let (alex, sam) = (&server.alex, &server.sam);
    let (status, settings) = server
        .api(
            alex,
            "PUT",
            "/settings",
            Some(json!({ "fonts": ["Roboto Slab", "poppins", "Poppins", "Arimo", "Nothing"] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{settings}");
    // Pack fonts only, by their own names, once each.
    assert_eq!(settings["fonts"], json!(["Roboto Slab", "Poppins"]));
    let (_, settings) = server
        .api(
            alex,
            "PUT",
            "/settings",
            Some(json!({ "show_templates": false })),
        )
        .await;
    assert_eq!(settings["fonts"], json!(["Roboto Slab", "Poppins"]));
    let (_, sams) = server.api(sam, "GET", "/settings", None).await;
    assert_eq!(sams["fonts"], json!([]));
}
