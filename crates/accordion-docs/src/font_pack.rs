//! Docs' font pack (decision 43 in the `accordion` repo's
//! `docs/decisions`): every open font Fontsource carries but icons and the
//! fonts the web app comes with, about 2,100, downloaded from Accordion's
//! release in parts by script once an admin turns it on. Core's packs keep
//! the files; this module says what's in the pack.
//!
//! Docs knows every pack font's name whether the pack is on or not, so a
//! document keeps the font it names while the pack is off, and shows it
//! again once it's back. The editor shows a font of the same kind in its
//! place meanwhile, and says so.

use std::collections::HashMap;
use std::sync::LazyLock;

use accordion_core::packs::{Archive, Pack, Part};
use serde::Deserialize;

use crate::fonts::{Font, Kind};

mod parts {
    use super::{Archive, Part};
    include!("font_pack/parts.rs");
}

/// The pack, as core's packs keep it.
pub static FONT_PACK: Pack = Pack {
    id: "fonts",
    url: "https://github.com/accordion-suite/accordion/releases/download/font-pack-1",
    parts: parts::PARTS,
};

/// The pack's version, which changes with its release, for the web
/// addresses of its files, which browsers keep for good.
pub const VERSION: u32 = 1;

/// A font in the pack.
#[derive(Debug)]
pub struct PackFont {
    /// Its name, kind, and weights, as for Docs' own fonts.
    pub font: Font,
    /// Its folder in each part, such as `poppins`.
    pub id: String,
    /// Whether it has italics of its own.
    pub italic: bool,
    /// The parts it has files in, such as `latin` and `devanagari`.
    pub parts: Vec<String>,
    /// Its license, such as `OFL-1.1`.
    pub license: String,
}

#[derive(Deserialize)]
struct Listed {
    name: String,
    id: String,
    kind: String,
    weights: Vec<u16>,
    italic: bool,
    parts: Vec<String>,
    license: String,
}

/// Every font in the pack, by name, as `scripts/build-font-pack.py` listed
/// them.
pub static FONTS: LazyLock<Vec<PackFont>> = LazyLock::new(|| {
    let listed: Vec<Listed> =
        serde_json::from_str(include_str!("font_pack/fonts.json")).expect("the pack's fonts");
    listed
        .into_iter()
        .map(|font| PackFont {
            font: Font {
                // Kept for as long as the program runs, as Docs' own
                // fonts are.
                name: Box::leak(font.name.into_boxed_str()),
                kind: match font.kind.as_str() {
                    "serif" => Kind::Serif,
                    "monospace" => Kind::Monospace,
                    "display" => Kind::Display,
                    "handwriting" => Kind::Handwriting,
                    _ => Kind::SansSerif,
                },
                weights: Box::leak(font.weights.into_boxed_slice()),
            },
            id: font.id,
            italic: font.italic,
            parts: font.parts,
            license: font.license,
        })
        .collect()
});

static BY_NAME: LazyLock<HashMap<String, usize>> = LazyLock::new(|| {
    FONTS
        .iter()
        .enumerate()
        .map(|(index, font)| (font.font.name.to_lowercase(), index))
        .collect()
});

/// The pack font by this name, ignoring case.
pub fn named(name: &str) -> Option<&'static PackFont> {
    BY_NAME
        .get(&name.to_lowercase())
        .map(|index| &FONTS[*index])
}

/// The pack font whose folder is `id`.
pub fn with_id(id: &str) -> Option<&'static PackFont> {
    FONTS.iter().find(|font| font.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pack_font_has_a_name_and_parts_of_the_pack() {
        assert!(!FONTS.is_empty());
        for font in FONTS.iter() {
            assert!(!font.font.weights.is_empty(), "{}", font.font.name);
            assert!(!font.parts.is_empty(), "{}", font.font.name);
            // The web app's fonts stay out of the pack.
            assert!(
                crate::fonts::FONTS
                    .iter()
                    .all(|own| !own.name.eq_ignore_ascii_case(font.font.name)),
                "{}",
                font.font.name
            );
            assert!(
                crate::style::font_name(font.font.name).as_deref() == Some(font.font.name),
                "{} isn't a name Docs keeps",
                font.font.name
            );
            if !FONT_PACK.parts.is_empty() {
                for part in &font.parts {
                    assert!(FONT_PACK.part(part).is_some(), "{}: {part}", font.font.name);
                }
            }
        }
        assert_eq!(
            named("POPPINS").map(|font| font.id.as_str()),
            Some("poppins")
        );
    }
}
