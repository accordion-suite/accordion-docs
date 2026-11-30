//! Decision 30's tests of changes from outside the editor: restoring an
//! older version, a synced edit, and a WebDAV save each reach everyone who
//! has the document open, who end with what the file says, and comments
//! stay on their text wherever that text survives the change.

use std::collections::HashMap;

use accordion_core::events::{Actor, Via};
use accordion_core::storage::{ItemKind, ShareLevel};
use accordion_docs::comments::Thread;
use accordion_docs::html;
use accordion_docs::model::{Block, Inline};
use accordion_docs::yjs;
use axum::http::StatusCode;
use base64::Engine as _;
use serde_json::json;
use yrs::updates::decoder::Decode;
use yrs::updates::encoder::Encode;
use yrs::{Assoc, Doc, IndexedSequence, StickyIndex, Text, Transact, XmlFragment, XmlOut};

mod common;

use common::live::*;
use common::*;

/// The document every test starts from.
const START: [&str; 4] = ["Alpha one", "Bravo two", "Charlie three", "Delta four"];

/// The words the tests comment on, each in its own paragraph of [`START`].
const WORDS: [(u32, &str); 4] = [(0, "one"), (1, "Bravo"), (2, "three"), (3, "Delta")];

fn paragraphs(texts: &[&str]) -> Vec<Block> {
    texts.iter().map(|text| paragraph(text)).collect()
}

/// Makes the document [`START`], saved, with Alex and Sam editing it and a
/// thread on each of [`WORDS`].
async fn started(server: &Server) -> (String, std::net::SocketAddr, Browser, Browser) {
    let address = serve(server).await;
    let id = server.new_document(&server.alex).await;
    share(server, &id, &server.sam, ShareLevel::Editor).await;
    let mut alex = Browser::open(address, &server.alex, &id).await;
    let mut sam = Browser::open(address, &server.sam, &id).await;
    alex.change(|doc| {
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let mut txn = doc.transact_mut();
        fragment.remove_range(&mut txn, 0, 1);
        yjs::insert_blocks(&mut txn, &fragment, 0, &paragraphs(&START));
    })
    .await;
    sam.wait_for(&paragraphs(&START)).await;
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_eq!(file_blocks(server, &id).await, paragraphs(&START));
    for (block, word) in WORDS {
        comment_on(server, &alex, &id, block, word).await;
    }
    (id, address, alex, sam)
}

/// Starts a thread on `word` in the `block`th paragraph, with the word as
/// its comment, as the editor would: its ends are Yjs positions in the
/// browser's copy.
async fn comment_on(server: &Server, browser: &Browser, id: &str, block: u32, word: &str) {
    let (start, end) = {
        let fragment = browser.doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let txn = browser.doc.transact();
        let Some(XmlOut::Element(paragraph)) = fragment.get(&txn, block) else {
            panic!("no paragraph {block}");
        };
        let Some(XmlOut::Text(text)) = paragraph.get(&txn, 0) else {
            panic!("no text in paragraph {block}");
        };
        let whole = plain(&txn, &text);
        let from = whole[..whole.find(word).unwrap()].chars().count();
        let to = from + word.chars().count();
        let position = |at: usize| {
            let index = utf16_at(&whole, at);
            // At a text's end, the position is the text's own, as Yjs
            // makes it.
            let sticky = if index >= text.len(&txn) {
                StickyIndex::from_type(&txn, &text, Assoc::After)
            } else {
                text.sticky_index(&txn, index, Assoc::After).unwrap()
            };
            base64::engine::general_purpose::STANDARD.encode(sticky.encode_v1())
        };
        (position(from), position(to))
    };
    let (status, view) = server
        .api(
            &server.alex,
            "POST",
            &format!("/documents/{id}/comments"),
            Some(json!({ "start": start, "end": end, "quote": word, "text": word })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{view}");
}

/// The document's threads, as Docs keeps them.
async fn threads(server: &Server, id: &str) -> Vec<Thread> {
    let (status, view) = server
        .api(
            &server.alex,
            "GET",
            &format!("/documents/{id}/comments"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    view["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| Thread {
            id: thread["id"].as_str().unwrap().into(),
            start: thread["start"].as_str().unwrap().into(),
            end: thread["end"].as_str().unwrap().into(),
            quote: String::new(),
            resolved: None,
            comments: Vec::new(),
        })
        .collect()
}

/// The text each thread is on in `doc`, by its comment, which is the word
/// it was started on. A thread whose text is gone isn't there.
async fn commented(server: &Server, id: &str, doc: &Doc) -> HashMap<String, String> {
    let threads = threads(server, id).await;
    let (_, view) = server
        .api(
            &server.alex,
            "GET",
            &format!("/documents/{id}/comments"),
            None,
        )
        .await;
    let names: HashMap<String, String> = view["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| {
            (
                thread["id"].as_str().unwrap().into(),
                thread["comments"][0]["text"].as_str().unwrap().into(),
            )
        })
        .collect();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let blocks = yjs::read_with_comments(&doc.transact(), &fragment, &threads);
    let mut open: HashMap<String, String> = HashMap::new();
    let mut found = HashMap::new();
    for block in blocks {
        let (Block::Paragraph(_, inlines) | Block::Heading(_, _, inlines)) = block else {
            continue;
        };
        for inline in inlines {
            match inline {
                Inline::CommentStart(thread) => {
                    open.insert(thread, String::new());
                }
                Inline::CommentEnd(thread) => {
                    if let Some(text) = open.remove(&thread) {
                        found.insert(names[&thread].clone(), text);
                    }
                }
                Inline::Text(text, _) => {
                    for on in open.values_mut() {
                        on.push_str(&text);
                    }
                }
                _ => {}
            }
        }
    }
    found
}

/// Each of `words` commented on, as it is.
fn on(words: &[&str]) -> HashMap<String, String> {
    words
        .iter()
        .map(|word| ((*word).to_owned(), (*word).to_owned()))
        .collect()
}

/// After the next save, the file holds the document, and its own state and
/// comments put each thread on the same text as the document does.
async fn assert_file_keeps(
    server: &Server,
    id: &str,
    browser: &Browser,
    expected: &HashMap<String, String>,
) {
    let file = server.file_text(id).await;
    assert_eq!(html::read(file.as_bytes()), browser.blocks(), "the file");
    let saved = browser_doc();
    saved
        .transact_mut()
        .apply_update(
            yrs::Update::decode_v1(&html::state_in(file.as_bytes()).expect("a state")).unwrap(),
        )
        .unwrap();
    let fragment = saved.get_or_insert_xml_fragment(yjs::FRAGMENT);
    assert_eq!(
        yjs::read(&saved.transact(), &fragment),
        browser.blocks(),
        "the file's state"
    );
    let in_file = html::comments_in(file.as_bytes());
    assert_eq!(in_file.len(), WORDS.len(), "every thread is in the file");
    assert_eq!(&commented(server, id, &saved).await, expected);
}

/// Saves `contents` as `id`'s file, as `person`'s synced computer does:
/// a new version of the one it last had.
async fn sync_save(server: &Server, person: &Person, id: &str, contents: &str) {
    let item = server
        .storage
        .item(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let ItemKind::File { blob, .. } = item.kind else {
        panic!("a folder");
    };
    server
        .storage
        .acting_as(Actor::person(person.id, Via::App))
        .write_version(item.id, blob.hash, contents.as_bytes())
        .await
        .unwrap();
}

/// Saves `contents` over `id`'s file, as a program saving through WebDAV
/// does.
async fn webdav_save(server: &Server, person: &Person, id: &str, contents: &str) {
    let item = server
        .storage
        .item(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    server
        .as_person(person)
        .write_file(item.parent.unwrap(), &item.name, contents.as_bytes())
        .await
        .unwrap();
}

/// Types `text` into the `block`th paragraph, `at` characters in, or at
/// its end.
fn type_in(doc: &Doc, block: u32, at: Option<usize>, text: &str) {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let mut txn = doc.transact_mut();
    let Some(XmlOut::Element(paragraph)) = fragment.get(&txn, block) else {
        panic!("no paragraph {block}");
    };
    let Some(XmlOut::Text(run)) = paragraph.get(&txn, 0) else {
        panic!("no text in paragraph {block}");
    };
    let whole = plain(&txn, &run);
    let index = match at {
        Some(at) => utf16_at(&whole, at),
        None => run.len(&txn),
    };
    run.insert(&mut txn, index, text);
}

#[tokio::test]
async fn restoring_a_version_reaches_everyone_and_keeps_comments_on_their_text() {
    let server = start_with(SLOW).await;
    let (id, _, mut alex, mut sam) = started(&server).await;
    let (status, named) = server
        .api(
            &server.alex,
            "PUT",
            &format!("/documents/{id}/versions/current/name"),
            Some(json!({ "name": "Start" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{named}");
    let start = named["id"].as_str().unwrap().to_owned();

    // Sam adds to Bravo, deletes Delta, and adds a paragraph, then that is
    // saved.
    sam.change(|doc| {
        type_in(doc, 1, None, " again");
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let mut txn = doc.transact_mut();
        fragment.remove_range(&mut txn, 3, 1);
        yjs::insert_blocks(&mut txn, &fragment, 3, &[paragraph("Echo five")]);
    })
    .await;
    let edited = paragraphs(&["Alpha one", "Bravo two again", "Charlie three", "Echo five"]);
    alex.wait_for(&edited).await;
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_eq!(file_blocks(&server, &id).await, edited);
    assert_eq!(
        commented(&server, &id, &alex.doc).await,
        on(&["one", "Bravo", "three"])
    );

    let (status, restored) = server
        .api(
            &server.alex,
            "POST",
            &format!("/documents/{id}/versions/{start}/restore"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{restored}");
    alex.wait_for(&paragraphs(&START)).await;
    sam.wait_for(&paragraphs(&START)).await;
    assert_eq!(file_blocks(&server, &id).await, paragraphs(&START));
    // Delta's text was deleted, so what the restore brought back is new
    // text, with no thread on it.
    let expected = on(&["one", "Bravo", "three"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    assert_eq!(commented(&server, &id, &sam.doc).await, expected);

    // The next save writes the document's own state and comments.
    alex.add_paragraph("After").await;
    sam.take_in().await;
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_file_keeps(&server, &id, &alex, &expected).await;
}

#[tokio::test]
async fn a_synced_edit_reaches_everyone_and_keeps_comments_on_their_text() {
    let server = start_with(SLOW).await;
    let (id, _, mut alex, mut sam) = started(&server).await;

    // Sam's computer edits the page in another program, which changes
    // Bravo, drops Charlie, and adds a paragraph, but leaves the data
    // block as it was.
    let file = server.file_text(&id).await;
    let edited = file
        .replacen("Bravo two", "Bravo 2", 1)
        .replacen("<p>Charlie three</p>", "", 1)
        .replacen(
            "<p>Delta four</p>",
            "<p>Delta four</p><p>Foxtrot six</p>",
            1,
        );
    assert_ne!(edited, file);
    sync_save(&server, &server.sam, &id, &edited).await;

    let expected_blocks = paragraphs(&["Alpha one", "Bravo 2", "Delta four", "Foxtrot six"]);
    alex.wait_for(&expected_blocks).await;
    sam.wait_for(&expected_blocks).await;
    let expected = on(&["one", "Bravo", "Delta"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    assert_eq!(commented(&server, &id, &sam.doc).await, expected);

    alex.add_paragraph("After").await;
    sam.take_in().await;
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_file_keeps(&server, &id, &alex, &expected).await;
}

#[tokio::test]
async fn a_webdav_save_reaches_everyone_and_keeps_their_typing() {
    let server = start_with(SLOW).await;
    let (id, _, mut alex, mut sam) = started(&server).await;

    // While Sam types at Bravo's end and Alex at Charlie's start, a
    // program saves the page through WebDAV, changing a word in Bravo,
    // dropping Delta, and leaving out Docs' data block, comments and all.
    // Neither person's typing is in the file yet.
    let file = server.file_text(&id).await;
    sam.change(|doc| type_in(doc, 1, None, " (Sam)")).await;
    alex.change(|doc| type_in(doc, 2, Some(0), "Alex: ")).await;
    let typed = paragraphs(&[
        "Alpha one",
        "Bravo two (Sam)",
        "Alex: Charlie three",
        "Delta four",
    ]);
    settle(&mut [&mut alex, &mut sam]).await;
    assert_eq!(alex.blocks(), typed);
    let block = file
        .find("<script type=\"application/x-accordion-docs\"")
        .unwrap();
    let block_end = block + file[block..].find("</script>").unwrap() + "</script>".len();
    let saved = format!("{}{}", &file[..block], &file[block_end..])
        .replacen("Bravo two", "Bravo 2", 1)
        .replacen("<p>Delta four</p>", "", 1);
    assert!(html::state_in(saved.as_bytes()).is_none());
    assert_eq!(
        html::read(saved.as_bytes()),
        paragraphs(&["Alpha one", "Bravo 2", "Charlie three"])
    );
    webdav_save(&server, &server.alex, &id, &saved).await;

    let merged = paragraphs(&["Alpha one", "Bravo 2 (Sam)", "Alex: Charlie three"]);
    alex.wait_for(&merged).await;
    sam.wait_for(&merged).await;
    let expected = on(&["one", "Bravo", "three"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    assert_eq!(commented(&server, &id, &sam.doc).await, expected);

    // The typing still needs saving, and the next save writes it with the
    // comments, which the program's page left out.
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_file_keeps(&server, &id, &alex, &expected).await;
}

#[tokio::test]
async fn a_change_in_formatting_from_outside_keeps_comments_on_their_text() {
    let server = start_with(SLOW).await;
    let (id, _, mut alex, mut sam) = started(&server).await;

    // A program makes a word in Charlie bold and Alpha a heading.
    let file = server.file_text(&id).await;
    let edited = file
        .replacen("Charlie three", "<strong>Charlie</strong> three", 1)
        .replacen("<p>Alpha one</p>", "<h2>Alpha one</h2>", 1);
    assert_ne!(edited, file);
    webdav_save(&server, &server.alex, &id, &edited).await;

    let mut expected_blocks = html::read(edited.as_bytes());
    assert!(matches!(expected_blocks[0], Block::Heading(2, _, _)));
    alex.wait_for(&expected_blocks).await;
    sam.wait_for(&expected_blocks).await;
    // Alpha became a heading, a different block, so its text is new; the
    // bold word left "three" where it was.
    let expected = on(&["Bravo", "three", "Delta"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    assert_eq!(commented(&server, &id, &sam.doc).await, expected);

    alex.add_paragraph("After").await;
    sam.take_in().await;
    expected_blocks.push(paragraph("After"));
    assert_eq!(alex.blocks(), expected_blocks);
    server.coediting.save_now(id.parse().unwrap()).await;
    assert_file_keeps(&server, &id, &alex, &expected).await;
}

/// Whether `id` is on `person`'s list of documents.
async fn listed(server: &Server, person: &Person, id: &str) -> bool {
    let (status, list) = server.api(person, "GET", "/documents", None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    list["documents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|document| document["id"] == id)
}

/// A page as another program writes one: none of Docs' marker, data
/// block, or comments.
fn plain_page(texts: &[&str]) -> String {
    let body: String = texts
        .iter()
        .map(|text| format!("<p>{text}</p>\n"))
        .collect();
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <title>Saved elsewhere</title></head>\n<body>\n{body}</body></html>\n"
    )
}

#[tokio::test]
async fn a_document_saved_without_docs_marker_stays_a_document() {
    let server = start_with(SLOW).await;
    let (id, address, mut alex, mut sam) = started(&server).await;

    // While Sam types, a program saves the document as a page of its own.
    sam.change(|doc| type_in(doc, 1, None, " (Sam)")).await;
    settle(&mut [&mut alex, &mut sam]).await;
    webdav_save(
        &server,
        &server.alex,
        &id,
        &plain_page(&["Alpha one", "Bravo 2", "Charlie three", "Delta four"]),
    )
    .await;
    let merged = paragraphs(&["Alpha one", "Bravo 2 (Sam)", "Charlie three", "Delta four"]);
    alex.wait_for(&merged).await;
    sam.wait_for(&merged).await;
    let expected = on(&["one", "Bravo", "three", "Delta"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    assert!(listed(&server, &server.alex, &id).await);
    assert!(listed(&server, &server.sam, &id).await);

    // Docs writes its own page back, with the marker, state, and comments.
    server.coediting.save_now(id.parse().unwrap()).await;
    assert!(html::is_document(server.file_text(&id).await.as_bytes()));
    assert_file_keeps(&server, &id, &alex, &expected).await;

    // With nobody in it, it's still a document, and the first person to
    // open it again takes in the program's page and writes Docs' back.
    drop((alex, sam));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    webdav_save(
        &server,
        &server.alex,
        &id,
        &plain_page(&["Alpha one", "Bravo 2 (Sam)", "Then Charlie three"]),
    )
    .await;
    assert!(!html::is_document(server.file_text(&id).await.as_bytes()));
    assert!(listed(&server, &server.alex, &id).await);
    let (status, opened) = server
        .api(&server.sam, "GET", &format!("/documents/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{opened}");
    let alex = Browser::open(address, &server.alex, &id).await;
    let changed = paragraphs(&["Alpha one", "Bravo 2 (Sam)", "Then Charlie three"]);
    assert_eq!(alex.blocks(), changed);
    let expected = on(&["one", "Bravo", "three"]);
    assert_eq!(commented(&server, &id, &alex.doc).await, expected);
    server.coediting.save_now(id.parse().unwrap()).await;
    assert!(html::is_document(server.file_text(&id).await.as_bytes()));
    assert_file_keeps(&server, &id, &alex, &expected).await;

    // A page someone uploads is still just a page.
    let item = server
        .storage
        .item(id.parse().unwrap())
        .await
        .unwrap()
        .unwrap();
    let page = server
        .as_person(&server.alex)
        .write_file(
            item.parent.unwrap(),
            "Page.html",
            plain_page(&["Hello"]).as_bytes(),
        )
        .await
        .unwrap();
    let (status, _) = server
        .api(
            &server.alex,
            "GET",
            &format!("/documents/{}", page.id),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(!listed(&server, &server.alex, &page.id.to_string()).await);
}
