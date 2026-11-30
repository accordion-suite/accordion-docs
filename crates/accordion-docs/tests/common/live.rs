//! A browser's side of co-editing: Docs served on a real port, and a copy
//! of a document kept in step over its WebSocket.

use std::time::Duration;

use accordion_docs::model::Block;
use accordion_docs::yjs;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};
use yrs::encoding::read::Cursor;
use yrs::sync::{Message as YMessage, MessageReader, SyncMessage};
use yrs::types::text::YChange;
use yrs::updates::decoder::{Decode, DecoderV1};
use yrs::updates::encoder::Encode;
use yrs::{
    Any, Doc, OffsetKind, Options, Out, ReadTxn, Text, Transact, Update, XmlFragment, XmlTextRef,
};

use super::{Person, Server, paragraph};

pub type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Serves the test server's router on a port of its own, for WebSockets.
pub async fn serve(server: &Server) -> std::net::SocketAddr {
    serve_router(server.router.clone()).await
}

/// Serves `router` on a port of its own.
pub async fn serve_router(router: axum::Router) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    address
}

pub async fn connect(
    address: std::net::SocketAddr,
    person: &Person,
    id: &str,
) -> Result<Socket, tungstenite::Error> {
    let mut request = format!("ws://{address}/api/docs/documents/{id}/live")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", person.bearer.parse().unwrap());
    tokio_tungstenite::connect_async(request)
        .await
        .map(|(socket, _)| socket)
}

/// A browser's copy of the document, and its connection while it has one.
/// Offline, edits stay in the copy until it connects again, as in the web
/// app.
pub struct Browser {
    pub doc: Doc,
    pub socket: Option<Socket>,
}

/// A document as the browser keeps one, counting in UTF-16 as JavaScript
/// does.
pub fn browser_doc() -> Doc {
    Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    })
}

impl Browser {
    pub async fn open(address: std::net::SocketAddr, person: &Person, id: &str) -> Self {
        let mut browser = Self {
            doc: browser_doc(),
            socket: None,
        };
        browser.connect(address, person, id).await;
        browser
    }

    /// Connects, or connects again, and catches up both ways, as
    /// y-websocket does: the browser asks for what it lacks and answers
    /// the server's question with what the server lacks.
    pub async fn connect(&mut self, address: std::net::SocketAddr, person: &Person, id: &str) {
        self.socket = Some(connect(address, person, id).await.unwrap());
        let step1 = YMessage::Sync(SyncMessage::SyncStep1(self.doc.transact().state_vector()));
        self.send(step1).await;
        self.take_in().await;
    }

    /// Loses the connection without a word, as when a laptop's Wi-Fi
    /// drops.
    pub fn drop_connection(&mut self) {
        self.socket = None;
    }

    pub fn online(&self) -> bool {
        self.socket.is_some()
    }

    /// Whether the server closes the connection within a few seconds.
    pub async fn closed(&mut self) -> bool {
        for _ in 0..10 {
            self.take_in().await;
            if !self.online() {
                return true;
            }
        }
        false
    }

    /// Sends `message`, or nothing while offline. A connection the server
    /// closed counts as offline.
    pub async fn send(&mut self, message: YMessage) {
        if let Some(socket) = &mut self.socket
            && socket
                .send(Message::Binary(message.encode_v1().into()))
                .await
                .is_err()
        {
            self.socket = None;
        }
    }

    /// Applies what the server sends for a moment.
    pub async fn take_in(&mut self) {
        loop {
            let Some(socket) = &mut self.socket else {
                return;
            };
            let message =
                match tokio::time::timeout(Duration::from_millis(400), socket.next()).await {
                    Err(_) => return,
                    Ok(Some(Ok(Message::Binary(bytes)))) => bytes,
                    Ok(Some(Ok(Message::Close(_)) | Err(_)) | None) => {
                        self.socket = None;
                        return;
                    }
                    Ok(Some(Ok(_))) => continue,
                };
            let bytes = message;
            let mut decoder = DecoderV1::new(Cursor::new(&bytes));
            let mut answers = Vec::new();
            for message in MessageReader::new(&mut decoder) {
                match message.unwrap() {
                    YMessage::Sync(
                        SyncMessage::SyncStep2(update) | SyncMessage::Update(update),
                    ) => {
                        let update = Update::decode_v1(&update).unwrap();
                        self.doc.transact_mut().apply_update(update).unwrap();
                    }
                    YMessage::Sync(SyncMessage::SyncStep1(theirs)) => {
                        let missing = self.doc.transact().encode_diff_v1(&theirs);
                        answers.push(YMessage::Sync(SyncMessage::SyncStep2(missing)));
                    }
                    _ => {}
                }
            }
            for answer in answers {
                self.send(answer).await;
            }
        }
    }

    pub fn blocks(&self) -> Vec<Block> {
        let fragment = self.doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        yjs::read(&self.doc.transact(), &fragment)
    }

    pub async fn wait_for(&mut self, expected: &[Block]) {
        for _ in 0..25 {
            if self.blocks() == expected {
                return;
            }
            self.take_in().await;
        }
        assert_eq!(self.blocks(), expected);
    }

    /// Changes the document with `change` and sends what changed, as the
    /// editor would.
    pub async fn change(&mut self, change: impl FnOnce(&Doc)) {
        let before = self.doc.transact().state_vector();
        change(&self.doc);
        let update = self.doc.transact().encode_diff_v1(&before);
        self.send(YMessage::Sync(SyncMessage::Update(update))).await;
    }

    /// Adds a paragraph at the end, as the editor would.
    pub async fn add_paragraph(&mut self, text: &str) {
        self.change(|doc| {
            let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
            let mut txn = doc.transact_mut();
            let end = fragment.len(&txn);
            yjs::insert_blocks(&mut txn, &fragment, end, &[paragraph(text)]);
        })
        .await;
    }
}

/// Takes in what the server sends until every copy is the same, and
/// returns it.
pub async fn settle(browsers: &mut [&mut Browser]) -> Vec<Block> {
    for _ in 0..15 {
        for browser in browsers.iter_mut() {
            browser.take_in().await;
        }
        let first = browsers[0].blocks();
        if browsers.iter().all(|browser| browser.blocks() == first) {
            return first;
        }
    }
    for browser in browsers.iter() {
        assert_eq!(browser.blocks(), browsers[0].blocks());
    }
    unreachable!()
}

/// The text of a run, without its marks.
pub fn plain<T: ReadTxn>(txn: &T, text: &XmlTextRef) -> String {
    text.diff(txn, YChange::identity)
        .into_iter()
        .filter_map(|chunk| match chunk.insert {
            Out::Any(Any::String(text)) => Some(text.to_string()),
            _ => None,
        })
        .collect()
}

/// Where the `nth` character of `text` starts, in UTF-16 code units, as the
/// editor counts.
pub fn utf16_at(text: &str, nth: usize) -> u32 {
    text.chars().take(nth).map(|c| c.len_utf16() as u32).sum()
}
