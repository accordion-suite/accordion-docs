//! The two schemas agree (decision 30). `tests/schema/editor.json` holds
//! the web editor's co-editing states of sample documents that between
//! them use every node, mark, and attribute of its schema (accordion-web's
//! `src/docs/schema-samples.ts`), some with a page setup, headers and
//! footers, and comment threads whose ends the editor's own code placed.
//! The server must read each without losing anything, find each thread's
//! text, write the file and read it back the same, and write states and
//! thread ends the editor reads as the samples, which
//! `tests/schema/server.json` holds for the web's test to check. Both repos
//! keep copies of both files, so each one's tests run alone; with both
//! repos side by side, each checks the other's copies are the same.
//!
//! `UPDATE_SCHEMA_FIXTURES=1 cargo test --test schema` writes the server's
//! file in both places when what the server writes has changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use accordion_docs::comments::Thread;
use accordion_docs::model::{self, Block, PageSetup, Parts};
use accordion_docs::picture::{Picture, Pictures};
use accordion_docs::{html, yjs};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use yrs::types::text::YChange;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, GetString, Map, OffsetKind, Options, Out, ReadTxn, Text, Transact, Update, Xml,
    XmlFragment, XmlOut,
};

/// The picture the samples show, whose hash is `SAMPLE_PICTURE` in the
/// web's samples.
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8DAAMIM/4EAAB/uBfsL2WiLAAAAAElFTkSuQmCC";

/// The fragments a document's text is in: the body, then the headers and
/// footers.
const FRAGMENTS: [&str; 5] = [
    yjs::FRAGMENT,
    "header",
    "footer",
    "first_header",
    "first_footer",
];

/// A sample as one side wrote it. Fields are in name order, as the web
/// writes them.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Written {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    comments: Vec<Anchored>,
    state: String,
}

/// A comment thread's ends, as Yjs relative positions in base64, and its
/// text as the server reads it: lines apart, without footnotes.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Anchored {
    end: String,
    quote: String,
    start: String,
}

/// What a document holds, apart from its threads.
type Contents = (Vec<Block>, Option<PageSetup>, Parts);

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schema")
}

fn web_copy() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../accordion-web/src/docs/schema-fixtures")
}

fn updating() -> bool {
    std::env::var("UPDATE_SCHEMA_FIXTURES").as_deref() == Ok("1")
}

fn read_fixture(dir: &Path, name: &str) -> BTreeMap<String, Written> {
    let text = std::fs::read_to_string(dir.join(name)).unwrap_or_else(|_| "{}".to_owned());
    serde_json::from_str(&text).unwrap_or_default()
}

/// A document as the browser keeps one, counting in UTF-16, and the same
/// each time.
fn doc() -> Doc {
    Doc::with_options(Options {
        client_id: yrs::block::ClientID::new(1),
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    })
}

fn load(state: &str) -> Doc {
    let doc = doc();
    for name in FRAGMENTS {
        doc.get_or_insert_xml_fragment(name);
    }
    doc.get_or_insert_map(yjs::PAGE);
    let update = Update::decode_v1(&BASE64.decode(state).unwrap()).unwrap();
    doc.transact_mut().apply_update(update).unwrap();
    doc
}

fn contents(doc: &Doc) -> Contents {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let txn = doc.transact();
    (
        yjs::read(&txn, &fragment),
        yjs::read_page(&txn, &page),
        yjs::read_parts(&txn, &page),
    )
}

fn thread_id(index: usize) -> String {
    format!("thread-{index}")
}

fn threads(anchored: &[Anchored]) -> Vec<Thread> {
    anchored
        .iter()
        .enumerate()
        .map(|(index, anchored)| {
            serde_json::from_value(json!({
                "id": thread_id(index),
                "start": anchored.start,
                "end": anchored.end,
                "comments": [],
            }))
            .unwrap()
        })
        .collect()
}

/// The body, with each thread's start and end where the server finds them.
fn marked(doc: &Doc, anchored: &[Anchored]) -> Vec<Block> {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    yjs::read_with_comments(&doc.transact(), &fragment, &threads(anchored))
}

/// Each thread's text where the server finds it.
fn quotes(blocks: &[Block], count: usize) -> Vec<String> {
    let mut quotes = model::comment_quotes(blocks);
    (0..count)
        .map(|index| {
            quotes
                .remove(&thread_id(index))
                .unwrap_or_else(|| "(not found)".to_owned())
        })
        .collect()
}

/// What the server writes for a document, as a new document's state, with
/// its threads' ends where `blocks` mark them.
fn server_writes(
    blocks: &[Block],
    setup: Option<&PageSetup>,
    parts: &Parts,
    quotes: &[String],
) -> Written {
    let doc = doc();
    yjs::write_parts(&doc, parts);
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let mut ends = {
        let mut txn = doc.transact_mut();
        yjs::write_page(&mut txn, &page, setup);
        yjs::insert_with_comments(&mut txn, &fragment, blocks)
    };
    let comments = quotes
        .iter()
        .enumerate()
        .map(|(index, quote)| {
            let (start, end) = ends
                .remove(&thread_id(index))
                .unwrap_or_else(|| panic!("the server left out the thread on {quote:?}"));
            Anchored {
                end,
                quote: quote.clone(),
                start,
            }
        })
        .collect();
    let state = doc
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    Written {
        comments,
        state: BASE64.encode(state),
    }
}

/// What a state holds, with attributes in name order, so two states that
/// hold the same compare the same however they were written.
fn shape(doc: &Doc) -> Value {
    let fragments: Vec<_> = FRAGMENTS
        .iter()
        .map(|name| doc.get_or_insert_xml_fragment(*name))
        .collect();
    let page = doc.get_or_insert_map(yjs::PAGE);
    let txn = doc.transact();
    let fragments: BTreeMap<&str, Value> = FRAGMENTS
        .iter()
        .zip(fragments)
        .map(|(name, fragment)| {
            let children = fragment.children(&txn).map(|child| shape_of(&txn, child));
            (*name, Value::Array(children.collect()))
        })
        .collect();
    let page: BTreeMap<String, Value> = page
        .iter(&txn)
        .map(|(key, value)| (key.to_owned(), out_value(&value)))
        .collect();
    json!({ "fragments": fragments, "page": page })
}

fn shape_of<T: ReadTxn>(txn: &T, node: XmlOut) -> Value {
    match node {
        XmlOut::Element(element) => {
            let attributes: BTreeMap<String, Value> = element
                .attributes(txn)
                .map(|(name, value)| (name.to_owned(), out_value(&value)))
                .collect();
            json!({
                "tag": element.tag().as_ref(),
                "attributes": attributes,
                "children": element.children(txn).map(|child| shape_of(txn, child)).collect::<Vec<_>>(),
            })
        }
        XmlOut::Text(text) => Value::Array(
            text.diff(txn, YChange::identity)
                .into_iter()
                .map(|chunk| {
                    let attributes: BTreeMap<String, Value> = chunk
                        .attributes
                        .iter()
                        .flat_map(|attributes| attributes.iter())
                        .map(|(name, value)| (name.to_string(), any_value(value)))
                        .collect();
                    json!({ "insert": out_value(&chunk.insert), "attributes": attributes })
                })
                .collect(),
        ),
        XmlOut::Fragment(fragment) => Value::String(fragment.get_string(txn)),
    }
}

fn out_value(out: &Out) -> Value {
    match out {
        Out::Any(any) => any_value(any),
        other => Value::String(format!("{other:?}")),
    }
}

/// A value, with every number as a float, since the web writes whole
/// numbers as integers wherever they are.
fn any_value(any: &Any) -> Value {
    match any {
        Any::Null | Any::Undefined => Value::Null,
        Any::Bool(value) => Value::Bool(*value),
        Any::Number(number) => number
            .as_f64()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Null, Value::Number),
        Any::String(text) => Value::String(text.to_string()),
        Any::Buffer(bytes) => Value::String(BASE64.encode(bytes)),
        Any::Array(items) => Value::Array(items.iter().map(any_value).collect()),
        Any::Map(map) => Value::Object(
            map.iter()
                .map(|(name, value)| (name.clone(), any_value(value)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
    }
}

fn pictures() -> Pictures {
    let picture = Picture::read(BASE64.decode(PICTURE).unwrap()).unwrap();
    Pictures::from([(picture.hash.clone(), picture)])
}

/// Whether a state the server wrote earlier still holds what it writes now,
/// with its threads on the same text.
fn still_written(old: &Written, new: &Written, quotes: &[String]) -> bool {
    let (old_doc, new_doc) = (load(&old.state), load(&new.state));
    shape(&old_doc) == shape(&new_doc)
        && old.comments.iter().map(|c| &c.quote).eq(quotes)
        && self::quotes(&marked(&old_doc, &old.comments), quotes.len()) == quotes
}

#[test]
fn the_server_reads_and_writes_the_editors_documents() {
    let editor = read_fixture(&here(), "editor.json");
    assert!(editor.len() >= 8, "the web's samples are missing");
    let pictures = pictures();
    let old = read_fixture(&here(), "server.json");
    let mut server = BTreeMap::new();
    let mut changed = Vec::new();
    for (name, written) in &editor {
        let doc = load(&written.state);
        let (blocks, setup, parts) = contents(&doc);
        assert!(!blocks.is_empty(), "{name}: read nothing");

        // Each of the editor's threads is on its text.
        let expected: Vec<String> = written.comments.iter().map(|c| c.quote.clone()).collect();
        let with_threads = marked(&doc, &written.comments);
        assert_eq!(
            quotes(&with_threads, expected.len()),
            expected,
            "{name}: the editor's threads"
        );
        let mut without = with_threads.clone();
        model::without_comment_marks(&mut without);
        assert_eq!(
            model::normalize(without),
            blocks,
            "{name}: threads change the text"
        );

        // The server's state reads back as what it read, with its threads
        // on the same text.
        let ours = server_writes(&with_threads, setup.as_ref(), &parts, &expected);
        let our_doc = load(&ours.state);
        assert_eq!(
            contents(&our_doc),
            (blocks.clone(), setup, parts.clone()),
            "{name}: state"
        );
        assert_eq!(
            quotes(&marked(&our_doc, &ours.comments), expected.len()),
            expected,
            "{name}: the server's threads"
        );

        // So does the file.
        let page = html::page(&blocks, &parts, setup.as_ref(), None, &pictures);
        let read = html::read_document(page.as_bytes());
        assert_eq!(
            (read.blocks, read.setup, read.parts),
            (blocks, setup, parts),
            "{name}: file"
        );

        // The server's file of what it writes is up to date. Attributes
        // come out in a different order each time, so a state is only
        // written again when what it holds has changed.
        match old.get(name) {
            Some(kept) if still_written(kept, &ours, &expected) => {
                server.insert(name.clone(), kept.clone());
            }
            _ => {
                changed.push(name.clone());
                server.insert(name.clone(), ours);
            }
        }
    }
    let gone: Vec<_> = old
        .keys()
        .filter(|name| !editor.contains_key(*name))
        .collect();
    if changed.is_empty() && gone.is_empty() {
        return;
    }
    if updating() {
        let text = format!("{}\n", serde_json::to_string_pretty(&server).unwrap());
        std::fs::write(here().join("server.json"), &text).unwrap();
        if web_copy().exists() {
            std::fs::write(web_copy().join("server.json"), &text).unwrap();
        }
        return;
    }
    panic!(
        "the server writes {changed:?} differently, and {gone:?} are no longer samples: \
         run UPDATE_SCHEMA_FIXTURES=1 cargo test --test schema, then accordion-web's tests"
    );
}

#[test]
fn both_repos_have_the_same_states() {
    // Writing the states, the other test may be halfway through.
    if !web_copy().exists() || updating() {
        eprintln!("accordion-web isn't beside this repo, or the states are being written");
        return;
    }
    for file in ["editor.json", "server.json"] {
        assert_eq!(
            std::fs::read_to_string(web_copy().join(file)).unwrap(),
            std::fs::read_to_string(here().join(file)).unwrap(),
            "{file}: run UPDATE_SCHEMA_FIXTURES=1 with the tests on the side that changed"
        );
    }
}
