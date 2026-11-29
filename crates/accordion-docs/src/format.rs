//! A document as core's co-editing service sees it (decision 30): the file
//! is HTML with the co-editing state in its data block, and the document
//! is y-prosemirror's XML fragment.
//!
//! Core keeps the state between saves and merges a change made outside
//! Docs three ways, from the state at the last save. This format only has to
//! read and write files, and make a document match a file with few edits.

use accordion_core::coedit::{Format, FormatError};
use yrs::updates::decoder::Decode;
use yrs::{Doc, OffsetKind, Options, ReadTxn, StateVector, Transact, Update, XmlFragment};

use accordion_types::ItemId;

use crate::comments::{self, Comments, Thread};
use crate::html;
use crate::images::Images;
use crate::model::{self, Block, PageSetup};
use crate::picture::Pictures;
use crate::yjs;

pub(crate) struct DocFormat {
    /// Where the pictures are, since the editor's document has only their
    /// hashes.
    pub images: Images,
    /// Where the document's comment threads are, and which document it is,
    /// so the file carries them. `None` for a document without a file yet.
    pub comments: Option<(Comments, ItemId)>,
}

impl Format for DocFormat {
    fn name(&self) -> &'static str {
        "docs"
    }

    fn state_in(&self, contents: &[u8]) -> Option<Vec<u8>> {
        html::state_in(contents)
    }

    /// Replaces only the blocks that differ, so people typing elsewhere in
    /// the document keep their place, and their typing.
    fn absorb(&self, doc: &Doc, contents: &[u8]) -> Result<(), FormatError> {
        let html::Document {
            blocks: wanted,
            setup,
            pictures,
            parts,
        } = html::read_document(contents);
        self.images.remember(pictures);
        yjs::write_parts(doc, &parts);
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let page = doc.get_or_insert_map(yjs::PAGE);
        let mut txn = doc.transact_mut();
        if yjs::read_page(&txn, &page) != setup {
            yjs::write_page(&mut txn, &page, setup.as_ref());
        }
        let have = yjs::read_each(&txn, &fragment);
        let (same_start, same_end) = unchanged_ends(&have, &wanted);
        let removed = have.len() - same_start - same_end;
        if removed > 0 {
            fragment.remove_range(&mut txn, same_start as u32, removed as u32);
        }
        yjs::insert_blocks(
            &mut txn,
            &fragment,
            same_start as u32,
            &wanted[same_start..wanted.len() - same_end],
        );
        Ok(())
    }

    fn write(&self, doc: &Doc) -> Result<Vec<u8>, FormatError> {
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let page = doc.get_or_insert_map(yjs::PAGE);
        let txn = doc.transact();
        let blocks = yjs::read(&txn, &fragment);
        let parts = yjs::read_parts(&txn, &page);
        let setup = yjs::read_page(&txn, &page);
        let state = txn.encode_state_as_update_v1(&StateVector::default());
        drop(txn);
        let mut hashes = model::image_hashes(&blocks);
        for (_, part) in parts.each() {
            hashes.extend(model::image_hashes(part));
        }
        let pictures = self.images.for_saving(&hashes);
        let threads = match &self.comments {
            // A database that can't be read mustn't leave the comments out
            // of the file, so the save waits until it can.
            Some((comments, item)) => comments
                .for_saving(*item)
                .map_err(|err| {
                    FormatError(format!("couldn't read the document's comments: {err}"))
                })?
                .unwrap_or_default(),
            None => Vec::new(),
        };
        Ok(html::page_with_comments(
            &blocks,
            &parts,
            setup.as_ref(),
            Some(&state),
            &pictures,
            &threads,
        )
        .into_bytes())
    }

    /// The same text, page setup, and headers and footers. The states in
    /// two files differ whenever one was written elsewhere, such as a
    /// restored version, and the comments are Docs' own, not the file's.
    fn same_document(&self, written: &[u8], contents: &[u8]) -> bool {
        if written == contents {
            return true;
        }
        let (written, contents) = (html::read_document(written), html::read_document(contents));
        written.blocks == contents.blocks
            && written.setup == contents.setup
            && written.parts == contents.parts
    }
}

/// How many blocks at the start, and then at the end, are the same in both.
fn unchanged_ends(have: &[Option<Block>], wanted: &[Block]) -> (usize, usize) {
    let same = |have: &Option<Block>, wanted: &Block| have.as_ref() == Some(wanted);
    let start = have
        .iter()
        .zip(wanted)
        .take_while(|(have, wanted)| same(have, wanted))
        .count();
    let end = have[start..]
        .iter()
        .rev()
        .zip(wanted[start..].iter().rev())
        .take_while(|(have, wanted)| same(have, wanted))
        .count();
    (start, end)
}

impl DocFormat {
    /// The file for a new document whose first changes were made in a
    /// browser before it had a file: `update` is the browser's whole state,
    /// kept as the file's, so the browser joins it without merging its
    /// changes in twice. `setup` is the paper if the state has none.
    /// Nothing if `update` isn't a co-editing state.
    pub(crate) fn file_from_draft(&self, update: &[u8], setup: &PageSetup) -> Option<Vec<u8>> {
        let update = Update::decode_v1(update).ok()?;
        let doc = Doc::with_options(Options {
            offset_kind: OffsetKind::Bytes,
            ..Options::default()
        });
        let page = doc.get_or_insert_map(yjs::PAGE);
        doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        {
            let mut txn = doc.transact_mut();
            txn.apply_update(update).ok()?;
            // Parts it depends on, which a whole state never lacks.
            if txn.store().pending_update().is_some() || txn.store().pending_ds().is_some() {
                return None;
            }
            if yjs::read_page(&txn, &page).is_none() {
                yjs::write_page(&mut txn, &page, Some(setup));
            }
        }
        self.write(&doc).ok()
    }
}

/// The blocks of a document's file with where each of `threads` starts and
/// ends, for Word and OpenDocument files. They're read from its co-editing
/// state, where the editor placed them. `None` if the file has no state, or
/// if the state no longer matches the file's text, such as after a change
/// made outside Docs that nobody has opened since.
pub(crate) fn blocks_with_comments(
    contents: &[u8],
    blocks: &[Block],
    threads: &[Thread],
) -> Option<Vec<Block>> {
    let update = Update::decode_v1(&html::state_in(contents)?).ok()?;
    // The editor's positions count UTF-16 code units.
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let mut txn = doc.transact_mut();
    txn.apply_update(update).ok()?;
    if yjs::read(&txn, &fragment) != blocks {
        return None;
    }
    Some(yjs::read_with_comments(&txn, &fragment, threads))
}

/// The file for a document opened with Docs from a file with comments,
/// with its co-editing state made now, so the threads' positions are in
/// it. `blocks` mark where each thread starts and ends; a thread they
/// don't mark is about the document's start, as one whose text is gone.
pub(crate) fn file_with_comments(
    blocks: &[Block],
    parts: &model::Parts,
    setup: Option<&PageSetup>,
    pictures: &Pictures,
    mut threads: Vec<Thread>,
) -> Vec<u8> {
    let quotes = model::comment_quotes(blocks);
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    yjs::write_parts(&doc, parts);
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let mut txn = doc.transact_mut();
    yjs::write_page(&mut txn, &page, setup);
    let ends = yjs::insert_with_comments(&mut txn, &fragment, blocks);
    let start = yjs::document_start(&txn, &fragment).unwrap_or_default();
    for thread in &mut threads {
        (thread.start, thread.end) = ends
            .get(&thread.id)
            .cloned()
            .unwrap_or_else(|| (start.clone(), start.clone()));
        if let Some(quote) = quotes.get(&thread.id) {
            thread.quote = comments::shortened(quote, comments::MAX_QUOTE);
        }
    }
    let body = yjs::read(&txn, &fragment);
    let parts = yjs::read_parts(&txn, &page);
    let setup = yjs::read_page(&txn, &page);
    let state = txn.encode_state_as_update_v1(&StateVector::default());
    html::page_with_comments(
        &body,
        &parts,
        setup.as_ref(),
        Some(&state),
        pictures,
        &comments::checked(threads),
    )
    .into_bytes()
}

/// A version of a document's file as a co-editing state made through the
/// schema, for the history page to show, with the pictures it shows. The
/// file's own state isn't used: it carries every deletion ever made, and
/// after a change from outside Docs it can differ from the file's text.
pub(crate) fn version_state(contents: &[u8]) -> (Vec<u8>, Pictures) {
    let html::Document {
        blocks,
        setup,
        pictures,
        parts,
    } = html::read_document(contents);
    (state_of(&blocks, &parts, setup.as_ref()), pictures)
}

/// A co-editing state of a file's first page ([`model::first_page`]),
/// with its headers, footers, and page setup, for the web app to draw as a
/// preview the way the editor shows it.
pub(crate) fn preview_state(contents: &[u8]) -> Vec<u8> {
    let html::Document {
        blocks,
        setup,
        parts,
        ..
    } = html::read_document(contents);
    let blocks = model::normalize(model::first_page(blocks));
    state_of(&blocks, &parts, setup.as_ref())
}

fn state_of(blocks: &[Block], parts: &model::Parts, setup: Option<&PageSetup>) -> Vec<u8> {
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    });
    yjs::write_parts(&doc, parts);
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let mut txn = doc.transact_mut();
    yjs::write_page(&mut txn, &page, setup);
    yjs::insert_blocks(&mut txn, &fragment, 0, blocks);
    txn.encode_state_as_update_v1(&StateVector::default())
}

/// A new document's file from a version of another's, through the schema,
/// so it has none of the version's comments or co-editing state.
pub(crate) fn file_from_version(contents: &[u8]) -> Vec<u8> {
    let html::Document {
        blocks,
        setup,
        pictures,
        parts,
    } = html::read_document(contents);
    html::page(&blocks, &parts, setup.as_ref(), None, &pictures).into_bytes()
}

/// The file for a new, empty document on `setup`'s page. It has no state
/// yet: the first person to open it makes one from the body.
pub(crate) fn new_document(setup: &PageSetup) -> Vec<u8> {
    html::page(
        &[Block::Paragraph(model::Para::default(), Vec::new())],
        &model::Parts::default(),
        Some(setup),
        None,
        &Pictures::new(),
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use yrs::updates::decoder::Decode;
    use yrs::{OffsetKind, Options, Update, XmlFragmentRef};

    use super::*;
    use crate::model::{Image, Inline, Marks, PageSize, Para, Script};
    use crate::picture::Picture;
    use crate::style::Color;

    fn format() -> DocFormat {
        DocFormat {
            images: Images::in_memory(),
            comments: None,
        }
    }

    fn doc() -> Doc {
        Doc::with_options(Options {
            offset_kind: OffsetKind::Bytes,
            ..Options::default()
        })
    }

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(
            model::Para::default(),
            vec![Inline::Text(text.into(), Marks::default())],
        )
    }

    fn page(doc: &Doc) -> Option<PageSetup> {
        let page = doc.get_or_insert_map(yjs::PAGE);
        yjs::read_page(&doc.transact(), &page)
    }

    fn blocks(doc: &Doc) -> Vec<Block> {
        let fragment: XmlFragmentRef = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        yjs::read(&doc.transact(), &fragment)
    }

    fn thread(id: &str) -> Thread {
        Thread {
            id: id.into(),
            start: String::new(),
            end: String::new(),
            quote: String::new(),
            resolved: None,
            comments: vec![crate::comments::Comment {
                id: format!("{id}1"),
                author: None,
                name: "Dana Lee".into(),
                text: "Look at this".into(),
                at: "2026-11-26T10:00:00Z".into(),
                edited: None,
                mentions: Vec::new(),
            }],
        }
    }

    #[test]
    fn comments_from_a_file_stay_on_their_text() {
        let text = |words: &str| Inline::Text(words.into(), Marks::default());
        let bold = Marks {
            bold: true,
            ..Marks::default()
        };
        // Accents and emoji take more bytes than UTF-16 code units, and
        // the server's state counts bytes while the editor counts units.
        let blocks = vec![
            Block::Paragraph(
                Para::default(),
                vec![
                    text("Café 🎉 "),
                    Inline::CommentStart("a".into()),
                    Inline::Text("plan".into(), bold),
                    text(" now"),
                    Inline::CommentEnd("a".into()),
                ],
            ),
            Block::Bullets(
                None,
                vec![
                    vec![Block::Paragraph(
                        Para::default(),
                        vec![Inline::CommentStart("b".into()), text("one")],
                    )],
                    vec![Block::Paragraph(
                        Para::default(),
                        vec![text("two"), Inline::CommentEnd("b".into())],
                    )],
                ],
            ),
        ];
        let file = file_with_comments(
            &blocks,
            &model::Parts::default(),
            None,
            &Pictures::new(),
            vec![thread("a"), thread("b"), thread("gone")],
        );
        let threads = html::comments_in(&file);
        assert_eq!(threads.len(), 3);
        let quote = |id: &str| {
            threads
                .iter()
                .find(|thread| thread.id == id)
                .map(|thread| thread.quote.clone())
        };
        assert_eq!(quote("a").as_deref(), Some("plan now"));
        assert_eq!(quote("b").as_deref(), Some("one\ntwo"));
        assert_eq!(quote("gone").as_deref(), Some(""));

        // The file's text has no marks; its state has the positions.
        let read = html::read_document(&file).blocks;
        let mut plain = blocks.clone();
        model::without_comment_marks(&mut plain);
        assert_eq!(read, model::normalize(plain));
        let marked = blocks_with_comments(&file, &read, &threads).unwrap();
        let ranged = model::ranged_comments(&marked);
        assert_eq!(ranged.len(), 2);
        assert!(ranged.contains("a") && ranged.contains("b"));
        // The thread without text is at the start, not around anything.
        let Block::Paragraph(_, first) = &marked[0] else {
            panic!("{marked:?}");
        };
        assert_eq!(first[0], Inline::CommentEnd("gone".into()));
        assert_eq!(first[1], Inline::CommentStart("gone".into()));
        let mut without_gone = marked.clone();
        if let Block::Paragraph(_, inlines) = &mut without_gone[0] {
            inlines.drain(..2);
        }
        assert_eq!(without_gone, model::normalize(blocks));

        // A file whose text changed outside Docs since keeps no positions.
        let mut changed = read.clone();
        changed.push(paragraph("Added elsewhere"));
        assert!(blocks_with_comments(&file, &changed, &threads).is_none());
    }

    #[test]
    fn a_document_survives_the_file() {
        let doc = doc();
        let file = html::page(
            &[
                Block::Heading(
                    1,
                    model::Para::default(),
                    vec![Inline::Text("Plan".into(), Marks::default())],
                ),
                Block::Paragraph(
                    model::Para::default(),
                    vec![
                        Inline::Text(
                            "bold".into(),
                            Marks {
                                bold: true,
                                ..Marks::default()
                            },
                        ),
                        Inline::Text(" plain".into(), Marks::default()),
                        Inline::Break,
                        Inline::Text(
                            "linked".into(),
                            Marks {
                                link: Some("https://example.com".into()),
                                ..Marks::default()
                            },
                        ),
                        Inline::Text(
                            "styled".into(),
                            Marks {
                                color: Some(Color([0xcc, 0, 0])),
                                highlight: Some(Color([0xff, 0xf2, 0xcc])),
                                size: Some(21),
                                font: Some("Open Sans".into()),
                                script: Some(Script::Super),
                                ..Marks::default()
                            },
                        ),
                    ],
                ),
                Block::Checks(vec![(true, vec![paragraph("Milk")])]),
            ]
            .into_iter()
            .chain(html::tests::noted())
            .chain(html::tests::with_contents())
            .collect::<Vec<_>>(),
            &crate::model::Parts::default(),
            Some(&PageSetup::new(PageSize::A4)),
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        let written = format().write(&doc).unwrap();
        assert_eq!(html::read(&written), html::read(file.as_bytes()));

        // The state in the file makes the same document elsewhere.
        let state = format().state_in(&written).unwrap();
        let other = self::doc();
        other
            .transact_mut()
            .apply_update(Update::decode_v1(&state).unwrap())
            .unwrap();
        assert_eq!(blocks(&other), blocks(&doc));
        assert_eq!(page(&other), Some(PageSetup::new(PageSize::A4)));
        // And reading its own file back changes nothing.
        let before = doc.transact().state_vector();
        format().absorb(&doc, &written).unwrap();
        assert_eq!(doc.transact().state_vector(), before);
    }

    #[test]
    fn fonts_and_weights_survive_the_editor_and_the_file() {
        let doc = doc();
        let marks = |font: &str, weight: Option<u16>, bold: bool| Marks {
            font: Some(font.into()),
            weight,
            bold,
            ..Marks::default()
        };
        let blocks = vec![Block::Paragraph(
            Para::default(),
            vec![
                Inline::Text("light ".into(), marks("Raleway", Some(300), false)),
                Inline::Text("and bold".into(), marks("Raleway", Some(300), true)),
                Inline::Text(" Tinos".into(), marks("Tinos", None, false)),
            ],
        )];
        let file = html::page(
            &blocks,
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        assert_eq!(self::blocks(&doc), blocks);
        let written = format().write(&doc).unwrap();
        assert_eq!(html::read(&written), blocks);
    }

    #[test]
    fn layout_survives_the_editor_and_the_file() {
        let doc = doc();
        let blocks = html::tests::laid_out();
        let file = html::page(
            &blocks,
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        assert_eq!(self::blocks(&doc), blocks);
        let written = format().write(&doc).unwrap();
        assert_eq!(html::read(&written), blocks);
    }

    #[test]
    fn headers_and_footers_survive_the_editor_and_the_file() {
        let doc = doc();
        let blocks = html::tests::laid_out();
        let parts = html::tests::parts();
        let file = html::page(&blocks, &parts, None, None, &Pictures::new());
        format().absorb(&doc, file.as_bytes()).unwrap();
        let written = format().write(&doc).unwrap();
        let read = html::read_document(&written);
        assert_eq!((read.blocks, read.parts), (blocks.clone(), parts));
        // A file changed elsewhere without them takes them away.
        let file = html::page(
            &blocks,
            &model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        let read = html::read_document(&format().write(&doc).unwrap());
        assert_eq!(read.parts, model::Parts::default());
    }

    #[test]
    fn cell_colors_survive_the_editor_and_the_file() {
        let doc = doc();
        let blocks = html::tests::colored_cells();
        let file = html::page(
            &blocks,
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        assert_eq!(self::blocks(&doc), blocks);
        assert_eq!(html::read(&format().write(&doc).unwrap()), blocks);
    }

    #[test]
    fn borders_rows_and_lines_survive_the_editor_and_the_file() {
        let doc = doc();
        let blocks = html::tests::google_layout();
        let file = html::page(
            &blocks,
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, file.as_bytes()).unwrap();
        assert_eq!(self::blocks(&doc), blocks);
        assert_eq!(html::read(&format().write(&doc).unwrap()), blocks);
    }

    #[test]
    fn a_draft_becomes_a_file_with_its_own_state() {
        // A browser typed into a document that had no file yet.
        let draft = doc();
        {
            let fragment = draft.get_or_insert_xml_fragment(yjs::FRAGMENT);
            let mut txn = draft.transact_mut();
            yjs::insert_blocks(&mut txn, &fragment, 0, &[paragraph("First words")]);
        }
        let update = draft
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let file = format()
            .file_from_draft(&update, &PageSetup::new(PageSize::A4))
            .unwrap();
        let read = html::read_document(&file);
        assert_eq!(read.blocks, vec![paragraph("First words")]);
        assert_eq!(read.setup, Some(PageSetup::new(PageSize::A4)));

        // The browser's state is the file's, so joining adds nothing twice.
        let joined = doc();
        joined
            .transact_mut()
            .apply_update(Update::decode_v1(&format().state_in(&file).unwrap()).unwrap())
            .unwrap();
        joined
            .transact_mut()
            .apply_update(Update::decode_v1(&update).unwrap())
            .unwrap();
        assert_eq!(blocks(&joined), vec![paragraph("First words")]);

        // A paper the browser chose wins over the default.
        {
            let page = draft.get_or_insert_map(yjs::PAGE);
            let mut txn = draft.transact_mut();
            yjs::write_page(&mut txn, &page, Some(&PageSetup::new(PageSize::Legal)));
        }
        let update = draft
            .transact()
            .encode_state_as_update_v1(&StateVector::default());
        let file = format()
            .file_from_draft(&update, &PageSetup::new(PageSize::A4))
            .unwrap();
        assert_eq!(
            html::read_document(&file).setup,
            Some(PageSetup::new(PageSize::Legal))
        );

        assert_eq!(
            format().file_from_draft(b"not a state", &PageSetup::new(PageSize::A4)),
            None
        );
    }

    #[tokio::test]
    async fn saving_writes_each_picture_into_the_file() {
        let format = format();
        let doc = doc();
        // Someone added a picture, and the editor refers to it by hash.
        let picture = Picture::read(crate::picture::tests::png(40, 30)).unwrap();
        format.images.add(picture.clone()).await.unwrap();
        let image = Block::Image(Image {
            hash: picture.hash.clone(),
            alt: "A dot".into(),
            width: Some(20),
        });
        {
            let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
            let mut txn = doc.transact_mut();
            yjs::insert_blocks(&mut txn, &fragment, 0, &[paragraph("Look"), image.clone()]);
        }
        let written = format.write(&doc).unwrap();
        let text = String::from_utf8(written.clone()).unwrap();
        assert!(text.contains(&picture.data_address()), "{text}");
        let read = html::read_document(&written);
        assert_eq!(read.blocks, vec![paragraph("Look"), image]);
        assert_eq!(read.pictures.get(&picture.hash), Some(&picture));

        // Another server opening the file has the picture from it.
        let elsewhere = self::format();
        let other = self::doc();
        elsewhere.absorb(&other, &written).unwrap();
        assert!(
            String::from_utf8(elsewhere.write(&other).unwrap())
                .unwrap()
                .contains(&picture.data_address())
        );
    }

    #[test]
    fn a_page_setup_changed_outside_comes_in() {
        let doc = doc();
        let blocks = [paragraph("One")];
        let a4 = PageSetup::new(PageSize::A4);
        format()
            .absorb(
                &doc,
                html::page(
                    &blocks,
                    &crate::model::Parts::default(),
                    Some(&a4),
                    None,
                    &Pictures::new(),
                )
                .as_bytes(),
            )
            .unwrap();
        let mut sideways = a4;
        sideways.landscape = true;
        sideways.margins[1] = 36.0;
        format()
            .absorb(
                &doc,
                html::page(
                    &blocks,
                    &crate::model::Parts::default(),
                    Some(&sideways),
                    None,
                    &Pictures::new(),
                )
                .as_bytes(),
            )
            .unwrap();
        assert_eq!(page(&doc), Some(sideways));
        // A file without one, such as an older version, has none.
        format()
            .absorb(
                &doc,
                html::page(
                    &blocks,
                    &crate::model::Parts::default(),
                    None,
                    None,
                    &Pictures::new(),
                )
                .as_bytes(),
            )
            .unwrap();
        assert_eq!(page(&doc), None);
        assert!(
            !String::from_utf8(format().write(&doc).unwrap())
                .unwrap()
                .contains("@page")
        );
    }

    #[test]
    fn a_change_outside_touches_only_its_blocks() {
        let doc = doc();
        let first = html::page(
            &[paragraph("One"), paragraph("Two"), paragraph("Three")],
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, first.as_bytes()).unwrap();
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let first_id = fragment.get(&doc.transact(), 0).unwrap().id();
        let last_id = fragment.get(&doc.transact(), 2).unwrap().id();

        let changed = html::page(
            &[paragraph("One"), paragraph("2"), paragraph("Three")],
            &crate::model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        format().absorb(&doc, changed.as_bytes()).unwrap();
        assert_eq!(blocks(&doc), html::read(changed.as_bytes()));
        // The blocks that didn't change are the same ones.
        assert_eq!(fragment.get(&doc.transact(), 0).unwrap().id(), first_id);
        assert_eq!(fragment.get(&doc.transact(), 2).unwrap().id(), last_id);
    }

    #[test]
    fn files_with_other_states_can_hold_the_same_document() {
        let file = html::page(
            &[paragraph("One")],
            &model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        let doc = doc();
        format().absorb(&doc, file.as_bytes()).unwrap();
        let written = format().write(&doc).unwrap();
        // Another copy of the same text has a state of its own.
        let other = self::doc();
        format().absorb(&other, file.as_bytes()).unwrap();
        let elsewhere = format().write(&other).unwrap();
        assert_ne!(written, elsewhere);
        assert!(format().same_document(&written, &elsewhere));
        assert!(format().same_document(&written, file.as_bytes()));
        let changed = html::page(
            &[paragraph("Two")],
            &model::Parts::default(),
            None,
            None,
            &Pictures::new(),
        );
        assert!(!format().same_document(&written, changed.as_bytes()));
        let sideways = html::page(
            &[paragraph("One")],
            &model::Parts::default(),
            Some(&PageSetup::new(PageSize::A4)),
            None,
            &Pictures::new(),
        );
        assert!(!format().same_document(&written, sideways.as_bytes()));
    }

    #[test]
    fn a_new_document_opens_with_one_paragraph() {
        let doc = doc();
        let file = new_document(&PageSetup::new(PageSize::A4));
        assert!(html::is_document(&file));
        assert_eq!(format().state_in(&file), None);
        format().absorb(&doc, &file).unwrap();
        assert_eq!(
            blocks(&doc),
            vec![Block::Paragraph(model::Para::default(), Vec::new())]
        );
        assert_eq!(page(&doc), Some(PageSetup::new(PageSize::A4)));
    }
}
