//! Decision 30's co-editing tests, with Docs' own format: people typing at
//! once, a dropped connection, a restart, and a crash all end with
//! everyone's copy, the server's, and the file the same. Losing access
//! closes the connection.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use accordion_core::storage::ShareLevel;
use accordion_docs::html;
use accordion_docs::model::{Block, Para};
use accordion_docs::yjs;
use yrs::types::Attrs;
use yrs::types::text::YChange;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, OffsetKind, Options, Out, ReadTxn, Text, Transact, Update, XmlElementPrelim,
    XmlFragment, XmlOut, XmlTextPrelim, XmlTextRef,
};

mod common;

use common::live::*;
use common::*;

async fn share(server: &Server, id: &str, with: &Person, level: ShareLevel) {
    server
        .as_person(&server.alex)
        .share(id.parse().unwrap(), with.id, level, server.alex.id)
        .await
        .unwrap();
}

async fn file_blocks(server: &Server, id: &str) -> Vec<Block> {
    html::read(server.file_text(id).await.as_bytes())
}

/// The document a new one starts as.
fn blank() -> Vec<Block> {
    vec![Block::Paragraph(Para::default(), Vec::new())]
}

/// Takes in what the server sends until every copy is the same, and
/// returns it.
async fn settle(browsers: &mut [&mut Browser]) -> Vec<Block> {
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

/// Checks that the file Docs saved is the document: its body, and the
/// co-editing state in its data block.
async fn assert_file_is(server: &Server, id: &str, blocks: &[Block]) {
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

/// The text of a run, without its marks.
fn plain<T: ReadTxn>(txn: &T, text: &XmlTextRef) -> String {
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
fn utf16_at(text: &str, nth: usize) -> u32 {
    text.chars().take(nth).map(|c| c.len_utf16() as u32).sum()
}

fn mark(name: &str) -> Attrs {
    HashMap::from([(name.into(), Any::Map(Arc::default()))])
}

/// One edit as a person typing makes them: words typed anywhere, some in
/// italics, text deleted or made bold, and paragraphs added and removed.
/// Words have accents and emoji, since the editor counts in UTF-16 and the
/// server in bytes.
fn random_edit(doc: &Doc, random: &mut XorShift, words: &[&str]) {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let mut txn = doc.transact_mut();
    let blocks = fragment.len(&txn) as usize;
    let word = *random.pick(words);
    let op = random.below(12);
    if op == 0 || blocks == 0 {
        let at = random.below(blocks + 1) as u32;
        let paragraph = fragment.insert(&mut txn, at, XmlElementPrelim::empty("paragraph"));
        let text: XmlTextRef = paragraph.insert(&mut txn, 0, XmlTextPrelim::new(""));
        text.insert(&mut txn, 0, word);
        return;
    }
    if op == 1 && blocks > 1 {
        fragment.remove_range(&mut txn, random.below(blocks) as u32, 1);
        return;
    }
    let Some(XmlOut::Element(block)) = fragment.get(&txn, random.below(blocks) as u32) else {
        return;
    };
    let text = match block.get(&txn, 0) {
        Some(XmlOut::Text(text)) => text,
        _ => block.insert(&mut txn, 0, XmlTextPrelim::new("")),
    };
    let current = plain(&txn, &text);
    let chars = current.chars().count();
    let start = random.below(chars + 1);
    let length = random.below((chars - start).min(6) + 1);
    let (from, to) = (
        utf16_at(&current, start),
        utf16_at(&current, start + length),
    );
    match op {
        2..=6 => text.insert(&mut txn, from, word),
        7 => text.insert_with_attributes(&mut txn, from, word, mark("italic")),
        8 | 9 if to > from => text.remove_range(&mut txn, from, to - from),
        10 if to > from => text.format(&mut txn, from, to - from, mark("bold")),
        _ => text.insert(&mut txn, from, " "),
    }
}

#[tokio::test]
async fn three_people_typing_at_once_end_with_the_same_document_and_file() {
    let server = start().await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    share(&server, &id, &server.sam, ShareLevel::Editor).await;
    share(&server, &id, &server.dana, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    let mut dana = Browser::open(address, &server.dana, &id).await;

    let words: [&[&str]; 3] = [
        &["Alex ", "café ", "🍮", "naïve "],
        &["Sam ", "日本語 ", "👩‍💻 ", "ß"],
        &["Dana ", "über ", "🎉🎉 ", "x"],
    ];
    let mut random = XorShift(0x853c_49e6_748f_ea9b);
    for round in 0..40 {
        // Each types a little before seeing the others' typing, and they
        // catch up now and then.
        for (browser, words) in [&mut alex, &mut sam, &mut dana].into_iter().zip(words) {
            for _ in 0..1 + random.below(3) {
                browser
                    .change(|doc| random_edit(doc, &mut random, words))
                    .await;
            }
        }
        if round % 8 == 7 {
            settle(&mut [&mut alex, &mut sam, &mut dana]).await;
        }
    }
    let blocks = settle(&mut [&mut alex, &mut sam, &mut dana]).await;
    assert!(blocks.len() > 3, "{blocks:?}");

    // Someone opening it now gets the same, and so does the file.
    let fresh = Browser::open(address, &server.alex, &id).await;
    assert_eq!(fresh.blocks(), blocks);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_file_is(&server, &id, &blocks).await;
}

/// Types `text` at the start of the document's first paragraph.
fn type_at_start(doc: &Doc, text: &str) {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let mut txn = doc.transact_mut();
    let Some(XmlOut::Element(paragraph)) = fragment.get(&txn, 0) else {
        panic!("no first paragraph");
    };
    let run = match paragraph.get(&txn, 0) {
        Some(XmlOut::Text(run)) => run,
        _ => paragraph.insert(&mut txn, 0, XmlTextPrelim::new("")),
    };
    run.insert(&mut txn, 0, text);
}

fn text_of(blocks: &[Block]) -> String {
    format!("{blocks:?}")
}

#[tokio::test]
async fn a_dropped_connection_catches_up_when_it_comes_back() {
    let server = start().await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    share(&server, &id, &server.sam, ShareLevel::Editor).await;
    share(&server, &id, &server.dana, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    let mut dana = Browser::open(address, &server.dana, &id).await;
    alex.add_paragraph("Before").await;
    settle(&mut [&mut alex, &mut sam, &mut dana]).await;

    // Sam's Wi-Fi drops, and Sam keeps typing.
    sam.drop_connection();
    sam.change(|doc| type_at_start(doc, "Sam offline 🍮 "))
        .await;
    sam.add_paragraph("Sam's paragraph").await;
    alex.change(|doc| type_at_start(doc, "Alex online ")).await;
    dana.add_paragraph("Dana's paragraph").await;
    let both = settle(&mut [&mut alex, &mut dana]).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_file_is(&server, &id, &both).await;
    assert!(!text_of(&both).contains("Sam"), "{both:?}");

    // Back online, Sam's typing reaches everyone and the file, and Sam
    // gets what was typed meanwhile.
    sam.connect(address, &server.sam, &id).await;
    let all = settle(&mut [&mut alex, &mut sam, &mut dana]).await;
    for typed in [
        "Sam offline 🍮 ",
        "Sam's paragraph",
        "Alex online ",
        "Dana's paragraph",
        "Before",
    ] {
        assert!(text_of(&all).contains(typed), "{typed:?} in {all:?}");
    }
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_file_is(&server, &id, &all).await;
}

#[tokio::test]
async fn typing_comes_through_a_restart() {
    let server = start_with(SLOW).await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    share(&server, &id, &server.sam, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    alex.add_paragraph("Before the restart").await;
    sam.change(|doc| type_at_start(doc, "Sam ")).await;
    let before = settle(&mut [&mut alex, &mut sam]).await;
    assert_eq!(file_blocks(&server, &id).await, blank(), "saved too soon");

    // Stopping saves everything and closes every connection.
    server.coediting.stop().await;
    assert_file_is(&server, &id, &before).await;
    assert!(alex.closed().await && sam.closed().await);

    // Both keep typing while it's down, and connect again once it's up.
    alex.add_paragraph("While it was down").await;
    sam.change(|doc| type_at_start(doc, "Still ")).await;
    let after = server.restarted().await;
    let address = serve_router(after.router.clone()).await;
    alex.connect(address, &server.alex, &id).await;
    sam.connect(address, &server.sam, &id).await;
    let all = settle(&mut [&mut alex, &mut sam]).await;
    for typed in ["Before the restart", "While it was down", "Still Sam "] {
        assert!(text_of(&all).contains(typed), "{typed:?} in {all:?}");
    }
    after.coediting.stop().await;
    assert_file_is(&server, &id, &all).await;
}

#[tokio::test]
async fn typing_not_yet_saved_comes_through_a_crash() {
    let server = start_with(SLOW).await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    share(&server, &id, &server.sam, ShareLevel::Editor).await;
    share(&server, &id, &server.dana, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    let mut dana = Browser::open(address, &server.dana, &id).await;
    alex.add_paragraph("Alex's paragraph").await;
    settle(&mut [&mut alex, &mut sam, &mut dana]).await;

    // Alex and Sam stop reading, then Dana types and closes the laptop
    // for good, so Dana's typing is only in the server's edit log.
    let stale = (alex.socket.take(), sam.socket.take());
    dana.add_paragraph("Only Dana typed this").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let gone = dana.socket.take();

    // The server crashes. Its rooms never save, and the file is still
    // blank.
    assert_eq!(file_blocks(&server, &id).await, blank());
    alex.add_paragraph("Typed during the crash").await;
    let after = server.restarted().await;
    let address = serve_router(after.router.clone()).await;
    alex.connect(address, &server.alex, &id).await;
    sam.connect(address, &server.sam, &id).await;
    let all = settle(&mut [&mut alex, &mut sam]).await;
    for typed in [
        "Alex's paragraph",
        "Only Dana typed this",
        "Typed during the crash",
    ] {
        assert!(text_of(&all).contains(typed), "{typed:?} in {all:?}");
    }
    after.coediting.stop().await;
    assert_file_is(&server, &id, &all).await;
    drop((stale, gone));
}

#[tokio::test]
async fn losing_access_closes_the_connection() {
    let server = start().await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    share(&server, &id, &server.sam, ShareLevel::Editor).await;
    share(&server, &id, &server.dana, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    let mut dana = Browser::open(address, &server.dana, &id).await;

    // Editor to viewer: Dana connects again, and Dana's typing no longer
    // lands.
    share(&server, &id, &server.dana, ShareLevel::Viewer).await;
    assert!(dana.closed().await, "dana stayed connected");
    dana.connect(address, &server.dana, &id).await;
    dana.add_paragraph("Not allowed").await;

    // No longer shared: Sam is closed and can't connect again.
    server
        .as_person(&server.alex)
        .unshare(id.parse().unwrap(), server.sam.id, server.alex.id)
        .await
        .unwrap();
    assert!(sam.closed().await, "sam stayed connected");
    assert!(connect(address, &server.sam, &id).await.is_err());

    // Signing out closes only that session's connections.
    // Dana's own copy keeps the typing the server turned away, so only
    // Alex's is the document.
    alex.add_paragraph("Alex's").await;
    dana.take_in().await;
    assert!(dana.online());
    server
        .identity
        .sign_out(server.dana.id, server.dana.session.id)
        .await
        .unwrap();
    assert!(
        dana.closed().await,
        "dana stayed connected after signing out"
    );
    alex.take_in().await;
    assert!(alex.online());
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_file_is(&server, &id, &alex.blocks()).await;
    assert!(!text_of(&alex.blocks()).contains("Not allowed"));

    // Moving it to the trash closes everyone.
    server
        .as_person(&server.alex)
        .delete(id.parse().unwrap())
        .await
        .unwrap();
    assert!(
        alex.closed().await,
        "alex stayed connected to a trashed file"
    );
}
