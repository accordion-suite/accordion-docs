//! The test server: Docs mounted the way the server mounts it, with the
//! people each test needs.

#![allow(dead_code)]

pub mod live;

use std::sync::Arc;
use std::time::Duration;

use accordion_core::coedit::{CoEditing, Timing};
use accordion_core::db::Database;
use accordion_core::events::{Actor, Events, Via};
use accordion_core::identity::{AuthMethod, Client, Identity, NewUser, Session};
use accordion_core::live::Live;
use accordion_core::packs::Packs;
use accordion_core::storage::{ShareLevel, Storage};
use accordion_core::takeout::{self, Imports, Takeout};
use accordion_core::texts::{self, Texts};
use accordion_core::thumbnails::{Thumbnails, Tools};
use accordion_core::transcripts::Transcripts;
use accordion_docs::model::{Block, Inline, Marks, Para};
use accordion_docs::{Docs, html, yjs};
use accordion_module::internet::Offline;
use accordion_module::{Module, Services, Stopping};
use accordion_types::{ItemId, Role, UserId};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::sync::watch;
use tower::ServiceExt;
use yrs::updates::decoder::Decode;
use yrs::{Doc, OffsetKind, Options, Transact, Update};

/// Saves quickly, so tests see edits reach their files.
pub const QUICK: Timing = Timing {
    save_after: Duration::from_millis(200),
    save_at_least_every: Duration::from_secs(2),
    check_access_after: Duration::from_millis(50),
};

/// Saves only when everyone leaves or the server stops, so tests can
/// restart the server with edits not yet saved.
pub const SLOW: Timing = Timing {
    save_after: Duration::from_secs(600),
    save_at_least_every: Duration::from_secs(600),
    check_access_after: Duration::from_millis(50),
};

pub struct Server {
    dir: tempfile::TempDir,
    _stop: watch::Sender<bool>,
    db: Database,
    timing: Timing,
    pub router: Router,
    pub coediting: CoEditing,
    pub storage: Storage,
    pub thumbnails: Thumbnails,
    pub events: Events,
    pub identity: Identity,
    /// Files' text, which a test reads with `make_now` before searching.
    pub texts: Texts,
    pub alex: Person,
    pub sam: Person,
    pub dana: Person,
}

pub struct Person {
    pub id: UserId,
    pub bearer: String,
    pub session: Session,
}

/// Docs started on a server's data, with a co-editing service of its own.
pub struct Started {
    _stop: watch::Sender<bool>,
    pub router: Router,
    pub coediting: CoEditing,
    pub texts: Texts,
}

pub async fn start() -> Server {
    start_with(QUICK).await
}

pub async fn start_with(timing: Timing) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(&dir.path().join("accordion.db")).unwrap();
    let identity = Identity::new(db.clone()).await.unwrap();
    let storage = Storage::open(db.clone(), identity.clone(), &dir.path().join("storage"))
        .await
        .unwrap();
    // Pictures people add are shrunk in the sandbox.
    let thumbnails = Thumbnails::open(
        db.clone(),
        storage.clone(),
        dir.path(),
        Tools::installed(env!("CARGO_BIN_EXE_accordion-docs-sandbox")),
    )
    .await
    .unwrap();
    let events = Events::open(db.clone()).await.unwrap();
    let started = start_docs(
        dir.path(),
        &db,
        &identity,
        &storage,
        &thumbnails,
        &events,
        timing,
    )
    .await;
    Server {
        router: started.router,
        coediting: started.coediting,
        texts: started.texts,
        _stop: started._stop,
        alex: person(&identity, "alex", "Alex Kim", Role::Owner).await,
        sam: person(&identity, "sam", "Sam Kim", Role::User).await,
        dana: person(&identity, "dana", "Dana Lee", Role::User).await,
        events,
        identity: identity.clone(),
        storage,
        thumbnails,
        db,
        timing,
        dir,
    }
}

/// Docs started on `db`, the way the server starts it.
async fn start_docs(
    dir: &std::path::Path,
    db: &Database,
    identity: &Identity,
    storage: &Storage,
    thumbnails: &Thumbnails,
    events: &Events,
    timing: Timing,
) -> Started {
    // Docs never reads text with programs or transcribes, and imports
    // nothing from Google Takeout, so those point nowhere.
    let texts = Texts::open(
        db.clone(),
        storage.clone(),
        thumbnails.clone(),
        dir,
        texts::Tools::installed("/nonexistent"),
    )
    .await
    .unwrap();
    let takeout = Imports::open(
        db.clone(),
        storage.clone(),
        events.clone(),
        Takeout::new(takeout::Tools::installed("/nonexistent"), dir),
    )
    .await
    .unwrap();
    let coediting = CoEditing::open(db.clone(), storage.clone(), identity.clone(), timing)
        .await
        .unwrap();
    let services = Services {
        db: db.clone(),
        coediting: coediting.clone(),
        identity: identity.clone(),
        storage: storage.clone(),
        events: events.clone(),
        thumbnails: thumbnails.clone(),
        texts: texts.clone(),
        transcripts: Transcripts::canned(db.clone(), storage.clone(), dir, |_| None)
            .await
            .unwrap(),
        live: Live::new(db.clone(), identity),
        link_origin: watch::channel(None).1,
        server_address: watch::channel(None).1,
        internet: Arc::new(Offline),
        takeout,
        // The font pack is on with the parts a test puts in
        // `cache/packs/fonts/` before Docs starts, and downloads nothing.
        packs: Packs::canned(db.clone(), dir).await.unwrap(),
    };
    let (stop, stopping) = watch::channel(false);
    let started = Docs.start(services, Stopping::new(stopping)).await.unwrap();
    Started {
        _stop: stop,
        router: Router::new().nest("/api/docs", started.routes.api.unwrap()),
        coediting,
        texts,
    }
}

impl Server {
    /// The data folder, as the server's.
    pub fn data_dir(&self) -> &std::path::Path {
        self.dir.path()
    }

    /// Puts Poppins' regular Latin file in the font pack's Latin part, as
    /// a download would.
    pub fn add_pack_font(&self) {
        let poppins = self.dir.path().join("cache/packs/fonts/latin/poppins");
        std::fs::create_dir_all(&poppins).unwrap();
        std::fs::write(
            poppins.join("faces.json"),
            r#"[{"file":"latin-400-normal.woff2","style":"normal","weights":[400,400],"range":"U+0000-00FF"}]"#,
        )
        .unwrap();
        std::fs::write(poppins.join("latin-400-normal.woff2"), b"wOF2 poppins").unwrap();
    }

    /// Docs started again on the same data, as after the server restarts
    /// or crashes. This one keeps running: stop its co-editing service
    /// first for a restart, or leave it for a crash, whose rooms never
    /// save again.
    pub async fn restarted(&self) -> Started {
        start_docs(
            self.dir.path(),
            &self.db,
            &self.identity,
            &self.storage,
            &self.thumbnails,
            &self.events,
            self.timing,
        )
        .await
    }
}

pub async fn person(identity: &Identity, username: &str, name: &str, role: Role) -> Person {
    let user = identity
        .create_user(NewUser {
            username: username.into(),
            display_name: name.into(),
            role,
            password: "correct horse".into(),
        })
        .await
        .unwrap();
    let (token, session) = identity
        .create_session(user.id, Client::App, "Laptop", AuthMethod::Password)
        .await
        .unwrap();
    Person {
        id: user.id,
        bearer: format!("Bearer {}", token.as_str()),
        session,
    }
}

impl Server {
    pub async fn api(
        &self,
        person: &Person,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/docs{path}"))
            .header("authorization", &person.bearer);
        let body = match body {
            Some(json) => {
                request = request.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = self
            .router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    /// Storage acting as `person`, the way Drive, WebDAV, or sync would.
    pub fn as_person(&self, person: &Person) -> Storage {
        self.storage
            .acting_as(Actor::person(person.id, Via::WebDav))
    }

    pub async fn new_document(&self, person: &Person) -> String {
        let (status, document) = self.api(person, "POST", "/documents", None).await;
        assert_eq!(status, StatusCode::CREATED, "{document}");
        document["id"].as_str().unwrap().to_owned()
    }

    pub async fn file_text(&self, id: &str) -> String {
        let id: ItemId = id.parse().unwrap();
        let mut file = self.storage.open_file(id).await.unwrap();
        let mut text = String::new();
        tokio::io::AsyncReadExt::read_to_string(&mut file, &mut text)
            .await
            .unwrap();
        text
    }

    /// The file's text once `done` holds for it, after the document saves.
    /// Saves come 200 ms after an edit, but a busy test runner can take
    /// longer, so this waits up to 10 s rather than a set time.
    pub async fn saved(&self, id: &str, done: impl Fn(&str) -> bool) -> String {
        let until = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let text = self.file_text(id).await;
            if done(&text) || tokio::time::Instant::now() >= until {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub async fn names(&self, person: &Person) -> Vec<String> {
        let (status, list) = self.api(person, "GET", "/documents", None).await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let mut names: Vec<String> = list["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|document| document["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
}

impl Server {
    /// Sends `body` as raw bytes, and returns the status, the headers, and
    /// the bytes that came back.
    pub async fn send(
        &self,
        person: &Person,
        method: &str,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let response = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(format!("/api/docs{path}"))
                    .header("authorization", &person.bearer)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, headers, bytes.to_vec())
    }
}

/// A photo, made with libvips outside the sandbox.
pub fn photo(dir: &std::path::Path, width: u32, height: u32) -> Vec<u8> {
    let path = dir.join("photo.jpg");
    let made = std::process::Command::new("vips")
        .args(["xyz", path.to_str().unwrap()])
        .args([width.to_string(), height.to_string()])
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::read(path).unwrap()
}

/// A paragraph of plain text.
pub fn paragraph(text: &str) -> Block {
    Block::Paragraph(
        Para::default(),
        vec![Inline::Text(text.into(), Marks::default())],
    )
}

/// A small, steady random number source, so a failure happens again.
pub struct XorShift(pub u64);

impl XorShift {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

pub async fn share(server: &Server, id: &str, with: &Person, level: ShareLevel) {
    server
        .as_person(&server.alex)
        .share(id.parse().unwrap(), with.id, level, server.alex.id)
        .await
        .unwrap();
}

pub async fn file_blocks(server: &Server, id: &str) -> Vec<Block> {
    html::read(server.file_text(id).await.as_bytes())
}

/// The document a new one starts as.
pub fn blank() -> Vec<Block> {
    vec![Block::Paragraph(Para::default(), Vec::new())]
}

/// Checks that the file Docs saved is the document: its body, and the
/// co-editing state in its data block.
pub async fn assert_file_is(server: &Server, id: &str, blocks: &[Block]) {
    let text = server.file_text(id).await;
    assert_eq!(html::read(text.as_bytes()), blocks, "the file's body");
    let state = html::state_in(text.as_bytes()).expect("a state");
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    doc.transact_mut()
        .apply_update(Update::decode_v1(&state).unwrap())
        .unwrap();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    assert_eq!(
        yjs::read(&doc.transact(), &fragment),
        blocks,
        "the file's state"
    );
}
