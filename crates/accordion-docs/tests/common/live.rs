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
use yrs::updates::decoder::{Decode, DecoderV1};
use yrs::updates::encoder::Encode;
use yrs::{Doc, OffsetKind, Options, ReadTxn, StateVector, Transact, Update, XmlFragment};

use super::{Person, Server, paragraph};

pub type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Serves the test server's router on a port of its own, for WebSockets.
pub async fn serve(server: &Server) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = server.router.clone();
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

/// A browser's copy of the document.
pub struct Browser {
    pub doc: Doc,
    pub socket: Socket,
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
        let socket = connect(address, person, id).await.unwrap();
        let mut browser = Self {
            doc: browser_doc(),
            socket,
        };
        let step1 = YMessage::Sync(SyncMessage::SyncStep1(StateVector::default()));
        browser.send(step1).await;
        browser.take_in().await;
        browser
    }

    pub async fn send(&mut self, message: YMessage) {
        self.socket
            .send(Message::Binary(message.encode_v1().into()))
            .await
            .unwrap();
    }

    /// Applies what the server sends for a moment.
    pub async fn take_in(&mut self) {
        while let Ok(Some(Ok(message))) =
            tokio::time::timeout(Duration::from_millis(400), self.socket.next()).await
        {
            let Message::Binary(bytes) = message else {
                continue;
            };
            let mut decoder = DecoderV1::new(Cursor::new(&bytes));
            for message in MessageReader::new(&mut decoder) {
                if let YMessage::Sync(
                    SyncMessage::SyncStep2(update) | SyncMessage::Update(update),
                ) = message.unwrap()
                {
                    let update = Update::decode_v1(&update).unwrap();
                    self.doc.transact_mut().apply_update(update).unwrap();
                }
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
