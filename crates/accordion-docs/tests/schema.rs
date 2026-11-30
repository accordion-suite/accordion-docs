//! The two schemas agree (decision 30). `tests/schema/editor.json` holds
//! the web editor's co-editing states of sample documents that between
//! them use every node, mark, and attribute of its schema (accordion-web's
//! `src/docs/schema-samples.ts`). The server must read each without losing
//! anything, write the file and read it back the same, and write states the
//! editor reads as the samples, which `tests/schema/server.json` holds for
//! the web's test to check. Both repos keep copies of both files, so each
//! one's tests run alone; with both repos side by side, each checks the
//! other's copies are the same.
//!
//! `UPDATE_SCHEMA_FIXTURES=1 cargo test --test schema` writes the server's
//! file in both places when what the server writes has changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use accordion_docs::model::{Block, Parts};
use accordion_docs::picture::{Picture, Pictures};
use accordion_docs::{html, yjs};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use yrs::types::text::YChange;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, GetString, OffsetKind, Options, Out, ReadTxn, Text, Transact, Update, Xml,
    XmlFragment, XmlOut,
};

/// The picture the samples show, whose hash is `SAMPLE_PICTURE` in the
/// web's samples.
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEklEQVR4nGP4z8DAAMIM/4EAAB/uBfsL2WiLAAAAAElFTkSuQmCC";

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/schema")
}

fn web_copy() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../accordion-web/src/docs/schema-fixtures")
}

fn read_fixture(dir: &Path, name: &str) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(dir.join(name)).unwrap_or_else(|_| "{}".to_owned());
    serde_json::from_str(&text).unwrap()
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

fn blocks_of(state: &[u8]) -> Vec<Block> {
    let doc = doc();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    doc.transact_mut()
        .apply_update(Update::decode_v1(state).unwrap())
        .unwrap();
    yjs::read(&doc.transact(), &fragment)
}

/// The state the server writes for `blocks`, as a new document's.
fn state_of(blocks: &[Block]) -> Vec<u8> {
    let doc = doc();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    yjs::insert_blocks(&mut doc.transact_mut(), &fragment, 0, blocks);
    doc.transact()
        .encode_state_as_update_v1(&yrs::StateVector::default())
}

/// What a state holds, with attributes in name order, so two states that
/// hold the same compare the same however they were written.
fn shape(state: &[u8]) -> Value {
    let doc = doc();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    doc.transact_mut()
        .apply_update(Update::decode_v1(state).unwrap())
        .unwrap();
    let txn = doc.transact();
    Value::Array(
        fragment
            .children(&txn)
            .map(|child| shape_of(&txn, child))
            .collect(),
    )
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

fn fixture_text(states: &BTreeMap<String, String>) -> String {
    format!("{}\n", serde_json::to_string_pretty(states).unwrap())
}

#[test]
fn the_server_reads_and_writes_the_editors_documents() {
    let editor = read_fixture(&here(), "editor.json");
    assert!(editor.len() >= 7, "the web's samples are missing");
    let pictures = pictures();
    let old = read_fixture(&here(), "server.json");
    let mut server = BTreeMap::new();
    let mut changed = Vec::new();
    for (name, state) in &editor {
        let state = BASE64.decode(state).unwrap();
        let blocks = blocks_of(&state);
        assert!(!blocks.is_empty(), "{name}: read nothing");

        // The server's state reads back as what it read.
        let written = state_of(&blocks);
        assert_eq!(blocks_of(&written), blocks, "{name}: state");

        // So does the file.
        let page = html::page(&blocks, &Parts::default(), None, None, &pictures);
        assert_eq!(html::read(page.as_bytes()), blocks, "{name}: file");

        // The server's file of what it writes is up to date. Attributes
        // come out in a different order each time, so a state is only
        // written again when what it holds has changed.
        match old.get(name) {
            Some(kept) if shape(&BASE64.decode(kept).unwrap()) == shape(&written) => {
                server.insert(name.clone(), kept.clone());
            }
            _ => {
                changed.push(name.clone());
                server.insert(name.clone(), BASE64.encode(&written));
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
    if std::env::var("UPDATE_SCHEMA_FIXTURES").as_deref() == Ok("1") {
        let text = fixture_text(&server);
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
    if !web_copy().exists() || std::env::var("UPDATE_SCHEMA_FIXTURES").as_deref() == Ok("1") {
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
