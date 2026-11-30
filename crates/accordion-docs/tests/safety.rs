//! Decision 30's safety tests: a document can't run code in someone else's
//! browser, whatever file it came from and whatever an editor sends. Every
//! hostile part here calls `steal()`.

use std::collections::HashMap;
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Duration;

use accordion_core::storage::ShareLevel;
use accordion_docs::comments::Thread;
use accordion_docs::html::{self, MARKER};
use accordion_docs::model::{Block, Parts};
use accordion_docs::picture::{Picture, Pictures};
use accordion_docs::{import, yjs};
use axum::http::StatusCode;
use base64::Engine as _;
use serde_json::json;
use yrs::types::Attrs;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, Map, OffsetKind, Options, ReadTxn, StateVector, Text, Transact, TransactionMut,
    Update, Xml, XmlElementPrelim, XmlElementRef, XmlFragment, XmlTextPrelim, XmlTextRef,
};

mod common;

use common::live::*;
use common::*;

/// The elements Docs' page writer uses.
const ELEMENTS: &[&str] = &[
    "html",
    "head",
    "meta",
    "title",
    "style",
    "body",
    "main",
    "header",
    "footer",
    "nav",
    "section",
    "div",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "blockquote",
    "pre",
    "hr",
    "ul",
    "ol",
    "li",
    "input",
    "table",
    "colgroup",
    "col",
    "tbody",
    "tr",
    "td",
    "th",
    "img",
    "a",
    "span",
    "strong",
    "em",
    "u",
    "s",
    "code",
    "sup",
    "sub",
    "br",
    "script",
];

/// The attributes whose values are addresses a browser follows.
const ADDRESSES: &[&str] = &[
    "href",
    "src",
    "action",
    "formaction",
    "background",
    "poster",
    "srcset",
    "xlink:href",
    "data",
    "ping",
];

/// Checks that `page` runs nothing when a browser opens it: it has only
/// elements Docs writes, no event attributes, links only to web pages,
/// email, and its own headings, pictures only as `data:` addresses of
/// photos, styles that fetch nothing, and one script, the data block, which
/// browsers don't run. The page is parsed as a browser parses it, so
/// anything that broke out of an attribute or the data block shows up as
/// an element or attribute of its own.
#[track_caller]
fn assert_safe(page: &str, what: &str) {
    let parsed = scraper::Html::parse_document(page);
    let fail = |problem: String| panic!("{what}: {problem}\n\n{page}");
    let mut data_blocks = 0;
    for node in parsed.root_element().descendants() {
        if let Some(text) = node.value().as_text() {
            let parent = node.parent().and_then(|parent| {
                parent
                    .value()
                    .as_element()
                    .map(|element| element.name().to_owned())
            });
            if parent.as_deref() == Some("style") {
                check_style(text, false, &fail);
            }
            continue;
        }
        let Some(element) = node.value().as_element() else {
            continue;
        };
        let name = element.name();
        if !ELEMENTS.contains(&name) {
            fail(format!("a <{name}> element"));
        }
        if name == "script" {
            if element.attr("type") != Some("application/x-accordion-docs") {
                fail(format!("a script of type {:?}", element.attr("type")));
            }
            data_blocks += 1;
        }
        if name == "input" && element.attr("type") != Some("checkbox") {
            fail(format!("an input of type {:?}", element.attr("type")));
        }
        if name == "meta" && element.attr("http-equiv").is_some() {
            fail("a meta http-equiv".into());
        }
        for (attribute, value) in element.attrs() {
            let lower = attribute.to_ascii_lowercase();
            if lower.starts_with("on") {
                fail(format!("<{name} {attribute}={value:?}>"));
            }
            if lower == "style" {
                check_style(value, true, &fail);
            }
            if ADDRESSES.contains(&lower.as_str()) && !safe_address(name, &lower, value) {
                fail(format!("<{name} {attribute}={value:?}>"));
            }
        }
    }
    if data_blocks > 1 {
        fail(format!("{data_blocks} scripts"));
    }
}

fn safe_address(element: &str, attribute: &str, value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    match (element, attribute) {
        ("a", "href") => {
            lower.starts_with('#')
                || lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("mailto:")
        }
        ("img", "src") => ["png", "jpeg", "gif", "webp"]
            .iter()
            .any(|kind| lower.starts_with(&format!("data:image/{kind};base64,"))),
        _ => false,
    }
}

/// Styles that fetch nothing and run nothing: no addresses, imports,
/// expressions, or, in a `style` attribute, escapes that could hide them.
/// Docs' own stylesheet escapes the checkboxes' characters.
fn check_style(style: &str, attribute: bool, fail: &impl Fn(String)) {
    let lower = style.to_ascii_lowercase();
    for bad in [
        "url(",
        "@import",
        "expression",
        "javascript",
        "behavior",
        "binding",
        "<",
        "steal",
        "\\",
    ] {
        if lower.contains(bad) && (attribute || bad != "\\") {
            fail(format!("a style with {bad:?}: {style:?}"));
        }
    }
}

/// A web page with everything that runs code or fetches something, in
/// every way a page can hide it.
fn hostile_page(picture: &Picture) -> String {
    let svg = base64::engine::general_purpose::STANDARD
        .encode(r#"<svg xmlns="http://www.w3.org/2000/svg" onload="steal()"/>"#);
    let photo = picture.data_address();
    format!(
        r#"<!DOCTYPE html><html><head>
<meta http-equiv="refresh" content="0;url=javascript:steal()">
<base href="javascript:steal()//">
<link rel="stylesheet" href="https://example.com/steal.css">
<style>body{{background:url(javascript:steal())}}</style>
<script>steal()</script>
<script type="module">steal()</script>
<script type="application/x-accordion-docs">{{"version":1,"comments":[{{"id":"</script><script>steal()</script>"}}]}}</script>
</head><body onload="steal()">
<header data-part="header"><p onclick="steal()">A header</p></header>
<h1 onclick="steal()" style="color:red;background-image:url(javascript:steal())">"><img src=x onerror=steal()></h1>
<nav data-contents="links&quot;&gt;&lt;script&gt;steal()&lt;/script&gt;"></nav>
<p style="font-family:'x</style><script>steal()</script>'">Fonts</p>
<p><span style="font-family:Arial&quot; onmouseover=&quot;steal()">A quote in a font</span>
 <span style="color:expression(steal())">expression</span>
 <span style="font-size:11pt;}}</style><script>steal()</script>">size</span>
 <span style="font-family:'\61 rial';background:\75 rl(javascript:steal())">escapes</span></p>
<p><a href="javascript:steal()">plain</a> <a href=" JaVaScRiPt:steal()">spaced</a>
 <a href="java&#x09;script:steal()">tab</a> <a href="&#106;avascript:steal()">entity</a>
 <a href="data:text/html,<script>steal()</script>">data</a> <a href="vbscript:steal()">vb</a>
 <a href="https://example.com/&quot;onmouseover=&quot;steal()">quoted</a>
 <a href="https://example.com/ok" target="_blank" ping="https://example.com/steal">pinged</a></p>
<p><img src="x" onerror="steal()"><img src="javascript:steal()"><img src="data:image/svg+xml;base64,{svg}">
 <img src="{photo}" alt="&quot;&gt;&lt;script&gt;steal()&lt;/script&gt;" onload="steal()" srcset="javascript:steal() 2x"></p>
<svg><script>steal()</script><a xlink:href="javascript:steal()"><text>svg</text></a></svg>
<math><mtext><script>steal()</script></mtext></math>
<iframe src="javascript:steal()"></iframe><iframe srcdoc="<script>steal()</script>"></iframe>
<object data="javascript:steal()"></object><embed src="javascript:steal()">
<form action="javascript:steal()"><button formaction="javascript:steal()">Go</button><input onfocus="steal()" autofocus></form>
<table background="javascript:steal()"><tr><td style="background-color:red;background:url(javascript:steal())" bgcolor="javascript:steal()">cell</td></tr></table>
<noscript><p title="</noscript><img src=x onerror=steal()>">x</p></noscript>
<template><script>steal()</script></template>
<ul data-list="</ul><script>steal()</script>"><li onclick="steal()">item</li></ul>
<ul class="checklist"><li data-checked="true" onclick="steal()"><input type="checkbox" checked onclick="steal()">checked</li></ul>
<p><span data-field="page" onclick="steal()">#</span> and <span data-comment-start="&quot;&gt;&lt;script&gt;steal()">a mark</span></p>
<p><sup><a data-footnote-ref href="javascript:steal()">1</a></sup></p>
<section data-footnotes><ol><li id="fn-1"><p>A note <a href="javascript:steal()">back</a></p></li></ol></section>
<details open ontoggle="steal()"><summary>details</summary></details>
<video src="x" onerror="steal()"></video><audio src="x" onerror="steal()"></audio>
<p>Typed &lt;script&gt;steal()&lt;/script&gt; as text.</p>
<footer data-part="footer"><p><a href="javascript:steal()">A footer</a></p></footer>
</body></html>"#
    )
}

/// A Word file with `document` and `parts`, each a path and its contents,
/// with `relations` as the document's relationships.
fn word_file(document: &str, relations: &str, parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let package = "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";
    let relations = format!(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{relations}</Relationships>"
    );
    let mut files: Vec<(&str, &[u8])> = vec![
        ("_rels/.rels", package.as_bytes()),
        ("word/_rels/document.xml.rels", relations.as_bytes()),
        ("word/document.xml", document.as_bytes()),
    ];
    files.extend(parts);
    for (path, contents) in files {
        zip.start_file(path, options).unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

const W: &str = "xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
    xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
    xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
    xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
    xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\" \
    xmlns:v=\"urn:schemas-microsoft-com:vml\" \
    xmlns:w14=\"http://schemas.microsoft.com/office/word/2010/wordml\"";

const RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// A Word file with scripts and addresses everywhere Word keeps text or
/// links: runs, link relationships, link fields, styles, fonts, comments,
/// headers, footnotes, pictures, and HTML chunks.
fn hostile_word(picture: &Picture) -> Vec<u8> {
    let script = "&lt;script&gt;steal()&lt;/script&gt;";
    let breakout = "&quot;&gt;&lt;img src=x onerror=steal()&gt;";
    let drawing = |id: &str| {
        format!(
            "<w:drawing><wp:inline><wp:extent cx=\"952500\" cy=\"714375\"/>\
             <wp:docPr id=\"1\" name=\"Picture\" descr=\"{breakout}\"/><a:graphic><a:graphicData>\
             <pic:pic><pic:blipFill><a:blip r:embed=\"{id}\"/></pic:blipFill></pic:pic>\
             </a:graphicData></a:graphic></wp:inline></w:drawing>"
        )
    };
    let document = format!(
        "<w:document {W}><w:body>\
         <w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr><w:r><w:t>{breakout}</w:t></w:r></w:p>\
         <w:p><w:r><w:t>{script}</w:t></w:r></w:p>\
         <w:p><w:hyperlink r:id=\"rScript\"><w:r><w:t>relationship link</w:t></w:r></w:hyperlink>\
         <w:hyperlink r:id=\"rData\"><w:r><w:t>data link</w:t></w:r></w:hyperlink>\
         <w:hyperlink w:anchor=\"{breakout}\"><w:r><w:t>anchor</w:t></w:r></w:hyperlink></w:p>\
         <w:p><w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\"> HYPERLINK \"javascript:steal()\" </w:instrText></w:r>\
         <w:r><w:fldChar w:fldCharType=\"separate\"/></w:r><w:r><w:t>field link</w:t></w:r><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>\
         <w:p><w:fldSimple w:instr=\" HYPERLINK &quot;vbscript:steal()&quot; \"><w:r><w:t>simple field</w:t></w:r></w:fldSimple></w:p>\
         <w:p><w:pPr><w:jc w:val=\"center&quot; onclick=&quot;steal()\"/><w:spacing w:line=\"x;background:url(javascript:steal())\"/></w:pPr>\
         <w:r><w:rPr><w:rFonts w:ascii=\"x&lt;/style&gt;{script}\" w:hAnsi=\"x&apos;;background:url(javascript:steal());&apos;\"/>\
         <w:color w:val=\"FF0000;background:url(javascript:steal())\"/><w:sz w:val=\"99999999999\"/>\
         <w:highlight w:val=\"javascript:steal()\"/><w:shd w:fill=\"url(javascript:steal())\"/></w:rPr><w:t>styled</w:t></w:r></w:p>\
         <w:p><w:commentRangeStart w:id=\"0\"/><w:r><w:t>commented</w:t></w:r><w:commentRangeEnd w:id=\"0\"/>\
         <w:r><w:commentReference w:id=\"0\"/></w:r></w:p>\
         <w:p><w:r><w:t>noted</w:t></w:r><w:r><w:footnoteReference w:id=\"1\"/></w:r></w:p>\
         <w:p><w:r>{}</w:r><w:r>{}</w:r><w:r><w:pict><v:shape><v:imagedata r:id=\"rSvg\" o:title=\"{breakout}\"/></v:shape></w:pict></w:r></w:p>\
         <w:altChunk r:id=\"rChunk\"/>\
         <w:tbl><w:tblPr><w:tblBorders><w:top w:val=\"single\" w:color=\"javascript:steal()\"/></w:tblBorders></w:tblPr>\
         <w:tr><w:tc><w:tcPr><w:shd w:fill=\"&lt;script&gt;\"/></w:tcPr><w:p><w:r><w:t>cell</w:t></w:r></w:p></w:tc></w:tr></w:tbl>\
         <w:sectPr><w:headerReference w:type=\"default\" r:id=\"rHeader\"/><w:footerReference w:type=\"default\" r:id=\"rFooter\"/>\
         <w:pgSz w:w=\"-1\" w:h=\"999999999\"/><w:pgMar w:top=\"x\" w:left=\"-5\"/></w:sectPr>\
         </w:body></w:document>",
        drawing("rPhoto"),
        drawing("rSvg"),
    )
    .replace("o:title", "title");
    let relation = |id: &str, kind: &str, target: &str, external: bool| {
        format!(
            "<Relationship Id=\"{id}\" Type=\"{RELATIONSHIPS}/{kind}\" Target=\"{target}\"{}/>",
            if external {
                " TargetMode=\"External\""
            } else {
                ""
            }
        )
    };
    let relations = [
        relation("rScript", "hyperlink", "javascript:steal()", true),
        relation(
            "rData",
            "hyperlink",
            "data:text/html,&lt;script&gt;steal()&lt;/script&gt;",
            true,
        ),
        relation("rPhoto", "image", "media/photo.jpg", false),
        relation("rSvg", "image", "media/steal.svg", false),
        relation("rChunk", "aFChunk", "chunk.html", false),
        relation("rHeader", "header", "header1.xml", false),
        relation("rFooter", "footer", "footer1.xml", false),
        relation("rComments", "comments", "comments.xml", false),
        relation("rNotes", "footnotes", "footnotes.xml", false),
        relation("rStyles", "styles", "styles.xml", false),
    ]
    .concat();
    let part = |tag: &str| {
        format!(
            "<w:{tag} {W}><w:p><w:r><w:t>{script}</w:t></w:r><w:hyperlink r:id=\"rScript\"><w:r><w:t>{tag} link</w:t></w:r></w:hyperlink></w:p></w:{tag}>"
        )
    };
    let part_relations = format!(
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}</Relationships>",
        relation("rScript", "hyperlink", "javascript:steal()", true)
    );
    let (header, footer) = (part("hdr"), part("ftr"));
    let comments = format!(
        "<w:comments {W}><w:comment w:id=\"0\" w:author=\"{breakout}\" w:initials=\"{script}\" w:date=\"{script}\">\
         <w:p><w:r><w:t>&lt;/script&gt;&lt;script&gt;steal()&lt;/script&gt;</w:t></w:r></w:p></w:comment></w:comments>"
    );
    let footnotes = format!(
        "<w:footnotes {W}><w:footnote w:id=\"1\"><w:p><w:r><w:t>{script}</w:t></w:r>\
         <w:hyperlink r:id=\"rScript\"><w:r><w:t>note link</w:t></w:r></w:hyperlink></w:p></w:footnote></w:footnotes>"
    );
    let styles = format!(
        "<w:styles {W}><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"&lt;/style&gt;{script}\"/></w:rPr></w:rPrDefault></w:docDefaults>\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading1\"><w:name w:val=\"heading 1{breakout}\"/>\
         <w:rPr><w:color w:val=\"url(javascript:steal())\"/></w:rPr></w:style></w:styles>"
    );
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" onload="steal()"><script>steal()</script></svg>"#;
    let chunk =
        b"<html><body><script>steal()</script><p onclick=\"steal()\">chunk</p></body></html>";
    word_file(
        &document,
        &relations,
        &[
            ("word/header1.xml", header.as_bytes()),
            ("word/footer1.xml", footer.as_bytes()),
            ("word/_rels/header1.xml.rels", part_relations.as_bytes()),
            ("word/_rels/footer1.xml.rels", part_relations.as_bytes()),
            ("word/_rels/footnotes.xml.rels", part_relations.as_bytes()),
            ("word/comments.xml", comments.as_bytes()),
            ("word/footnotes.xml", footnotes.as_bytes()),
            ("word/styles.xml", styles.as_bytes()),
            ("word/media/photo.jpg", &picture.contents),
            ("word/media/steal.svg", svg),
            ("word/chunk.html", chunk),
        ],
    )
}

const ODF: &str = "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
    xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" \
    xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" \
    xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" \
    xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" \
    xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" \
    xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" \
    xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
    xmlns:script=\"urn:oasis:names:tc:opendocument:xmlns:script:1.0\" \
    xmlns:loext=\"urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0\"";

/// An OpenDocument file with scripts, event listeners, and addresses
/// everywhere LibreOffice keeps text or links.
fn hostile_opendocument(picture: &Picture) -> Vec<u8> {
    let script = "&lt;script&gt;steal()&lt;/script&gt;";
    let breakout = "&quot;&gt;&lt;img src=x onerror=steal()&gt;";
    let content = format!(
        "<?xml version=\"1.0\"?><office:document-content {ODF} office:version=\"1.3\">\
         <office:scripts><office:script script:language=\"ooo:Basic\">steal()</office:script></office:scripts>\
         <office:font-face-decls><style:font-face style:name=\"Evil\" svg:font-family=\"&apos;x&lt;/style&gt;{script}&apos;\"/></office:font-face-decls>\
         <office:automatic-styles>\
         <style:style style:name=\"P1\" style:family=\"paragraph\"><style:paragraph-properties fo:text-align=\"center;background:url(javascript:steal())\" fo:line-height=\"url(javascript:steal())\"/>\
         <style:text-properties style:font-name=\"Evil\" fo:color=\"javascript:steal()\" fo:font-size=\"expression(steal())\" fo:background-color=\"url(javascript:steal())\"/></style:style>\
         </office:automatic-styles>\
         <office:body><office:text>\
         <text:h text:outline-level=\"1\">{breakout}</text:h>\
         <text:p text:style-name=\"P1\">{script}</text:p>\
         <text:p><text:a xlink:href=\"javascript:steal()\">link</text:a> <text:a xlink:href=\" vbscript:steal()\">vb</text:a> \
         <text:a xlink:href=\"data:text/html,{script}\">data</text:a> <text:a xlink:href=\"https://example.com/&quot; onclick=&quot;steal()\">quoted</text:a>\
         <text:a xlink:href=\"#{breakout}\">anchor</text:a>\
         <text:a xlink:href=\"https://example.com/\"><office:event-listeners><script:event-listener script:language=\"ooo:script\" script:event-name=\"dom:click\" xlink:href=\"vnd.sun.star.script:steal\"/></office:event-listeners>events</text:a></text:p>\
         <text:p><office:annotation office:name=\"c1\"><dc:creator>{breakout}</dc:creator><dc:date>{script}</dc:date><text:p>&lt;/script&gt;&lt;script&gt;steal()&lt;/script&gt;</text:p></office:annotation>commented<office:annotation-end office:name=\"c1\"/></text:p>\
         <text:p>noted<text:note text:note-class=\"footnote\"><text:note-citation>1</text:note-citation><text:note-body><text:p>{script}<text:a xlink:href=\"javascript:steal()\">note link</text:a></text:p></text:note-body></text:note></text:p>\
         <text:p><draw:frame svg:width=\"72pt\" svg:height=\"54pt\"><draw:image xlink:href=\"Pictures/photo.jpg\"/><svg:title>{breakout}</svg:title><svg:desc>{breakout}</svg:desc></draw:frame>\
         <draw:frame svg:width=\"72pt\" svg:height=\"54pt\"><draw:image xlink:href=\"Pictures/steal.svg\"/></draw:frame>\
         <draw:frame><draw:image xlink:href=\"javascript:steal()\"/></draw:frame>\
         <draw:frame><draw:object xlink:href=\"./Object 1\"/></draw:frame>\
         <draw:frame><draw:plugin xlink:href=\"javascript:steal()\"/></draw:frame></text:p>\
         <text:p><text:script script:language=\"JavaScript\">steal()</text:script><text:execute-macro text:name=\"steal\">macro</text:execute-macro></text:p>\
         <table:table><table:table-column/><table:table-row><table:table-cell><text:p>cell</text:p></table:table-cell></table:table-row></table:table>\
         </office:text></office:body></office:document-content>"
    );
    let styles = format!(
        "<?xml version=\"1.0\"?><office:document-styles {ODF} office:version=\"1.3\">\
         <office:master-styles><style:master-page style:name=\"Standard\">\
         <style:header><text:p>{script}<text:a xlink:href=\"javascript:steal()\">header link</text:a></text:p></style:header>\
         <style:footer><text:p>{script}</text:p></style:footer></style:master-page></office:master-styles></office:document-styles>"
    );
    let manifest = "<?xml version=\"1.0\"?><manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\">\
         <manifest:file-entry manifest:full-path=\"Basic/script.xml\" manifest:media-type=\"text/xml\"/></manifest:manifest>";
    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" onload="steal()"><script>steal()</script></svg>"#;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let files: [(&str, &[u8]); 7] = [
        ("mimetype", b"application/vnd.oasis.opendocument.text"),
        ("content.xml", content.as_bytes()),
        ("styles.xml", styles.as_bytes()),
        ("META-INF/manifest.xml", manifest.as_bytes()),
        ("Pictures/photo.jpg", &picture.contents),
        ("Pictures/steal.svg", svg),
        ("Basic/script.xml", b"<script>steal()</script>"),
    ];
    for (path, contents) in files {
        zip.start_file(path, options).unwrap();
        zip.write_all(contents).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Markdown with raw HTML and links that run code.
fn hostile_markdown(picture: &Picture) -> String {
    format!(
        "# \"><img src=x onerror=steal()>\n\n\
         <script>steal()</script>\n\n\
         <p onclick=\"steal()\">raw HTML</p>\n\n\
         Inline <img src=x onerror=steal()> and <a href=\"javascript:steal()\">raw link</a>.\n\n\
         [plain](javascript:steal()) [spaced]( javascript:steal() ) [data](data:text/html,<script>steal()</script>)\n\
         [reference][evil] <javascript:steal()> [quoted](https://example.com/\"onclick=\"steal())\n\n\
         ![picture](javascript:steal()) ![photo]({} \"\\\"><script>steal()</script>\")\n\n\
         - [x] <span onclick=\"steal()\">checked</span>\n\n\
         | a | <b onclick=\"steal()\">b</b> |\n|---|---|\n| <script>steal()</script> | [cell](javascript:steal()) |\n\n\
         Note[^1].\n\n\
         [^1]: <script>steal()</script> [note](javascript:steal())\n\n\
         [evil]: javascript:steal()\n",
        picture.data_address()
    )
}

fn test_photo() -> Picture {
    let dir = tempfile::tempdir().unwrap();
    Picture::read(photo(dir.path(), 40, 30)).unwrap()
}

/// What the sandbox writes for each hostile file is safe before the server
/// reads it again, and so is the page the server then writes.
#[test]
fn hostile_files_convert_to_safe_pages() {
    let picture = test_photo();
    let files: [(&str, Vec<u8>); 4] = [
        ("html", hostile_page(&picture).into_bytes()),
        ("docx", hostile_word(&picture)),
        ("odt", hostile_opendocument(&picture)),
        ("md", hostile_markdown(&picture).into_bytes()),
    ];
    for (extension, contents) in files {
        let (converted, _) = import::convert(extension, &contents).unwrap();
        // The text came across, as text.
        let page = html::page_with_comments(
            &converted.blocks,
            &converted.parts,
            converted.setup.as_ref(),
            None,
            &converted.pictures,
            &converted.comments,
        );
        assert_safe(&page, &format!(".{extension} in the sandbox"));
        // The server reads the sandbox's page through the schema again,
        // with a state, as it keeps a document.
        let document = html::read_document(page.as_bytes());
        let doc = server_doc();
        {
            let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
            let mut txn = doc.transact_mut();
            yjs::insert_blocks(&mut txn, &fragment, 0, &document.blocks);
        }
        yjs::write_parts(&doc, &document.parts);
        let written = write(&doc, &document.pictures, &converted.comments);
        assert_safe(&written, &format!(".{extension} on the server"));
        // Some of what each one has comes across: its photo, and its
        // hostile text as text.
        assert!(
            written.contains("steal()"),
            ".{extension} lost its text:\n{written}"
        );
        if extension != "md" {
            assert!(
                written.contains(&picture.hash),
                ".{extension} lost its photo:\n{written}"
            );
        }
    }
}

/// A document as the server's co-editing service keeps one.
fn server_doc() -> Doc {
    Doc::with_options(Options {
        offset_kind: OffsetKind::Bytes,
        ..Options::default()
    })
}

/// The file Docs writes for `doc`, as its format does on each save.
fn write(doc: &Doc, pictures: &Pictures, comments: &[Thread]) -> String {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let txn = doc.transact();
    let blocks = yjs::read(&txn, &fragment);
    let parts = yjs::read_parts(&txn, &page);
    let setup = yjs::read_page(&txn, &page);
    let state = txn.encode_state_as_update_v1(&StateVector::default());
    drop(txn);
    html::page_with_comments(
        &blocks,
        &parts,
        setup.as_ref(),
        Some(&state),
        pictures,
        comments,
    )
}

#[tokio::test]
async fn hostile_files_open_with_docs_without_scripts() {
    let server = start().await;
    let picture = test_photo();
    let my_drive = server.storage.top_folder(server.alex.id).await.unwrap();
    let alex = server.as_person(&server.alex);
    let files: [(&str, Vec<u8>); 4] = [
        ("Steal.html", hostile_page(&picture).into_bytes()),
        ("Steal.docx", hostile_word(&picture)),
        ("Steal.odt", hostile_opendocument(&picture)),
        ("Steal.md", hostile_markdown(&picture).into_bytes()),
    ];
    for (name, contents) in files {
        let file = alex
            .create_file(my_drive, name, contents.as_slice())
            .await
            .unwrap();
        let (status, made) = server
            .api(
                &server.alex,
                "POST",
                "/imports",
                Some(json!({ "item": file.id, "confirmed": true })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{name}: {made}");
        let id = made["document"]["id"].as_str().unwrap();
        let text = server.file_text(id).await;
        assert!(text.starts_with(MARKER), "{name}: {text}");
        assert_safe(&text, &format!("{name}'s document"));
        let (status, _, downloaded) = server
            .send(
                &server.alex,
                "GET",
                &format!("/documents/{id}/download?as=html"),
                Vec::new(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert_safe(
            &String::from_utf8(downloaded).unwrap(),
            &format!("{name}'s download"),
        );
    }
}

/// A run of text with hostile formatting, as only a hostile editor would
/// send one.
fn hostile_marks() -> Attrs {
    let mut attrs: Attrs = HashMap::new();
    let with = |pairs: &[(&str, &str)]| {
        Any::Map(Arc::new(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), Any::from(*value)))
                .collect(),
        ))
    };
    attrs.insert("link".into(), with(&[("href", "javascript:steal()")]));
    attrs.insert(
        "text_color".into(),
        with(&[("color", "red;background:url(javascript:steal())")]),
    );
    attrs.insert(
        "highlight".into(),
        with(&[("color", "#fff\"><script>steal()</script>")]),
    );
    attrs.insert(
        "font_family".into(),
        with(&[("family", "x'</style><script>steal()</script>")]),
    );
    attrs.insert(
        "font_size".into(),
        with(&[("size", "11pt;background:url(javascript:steal())")]),
    );
    attrs.insert("field".into(), with(&[("kind", "\"onclick=\"steal()")]));
    attrs.insert("onclick".into(), Any::from("steal()"));
    attrs
}

/// Fills `doc` with what a hostile editor could send: elements Docs
/// doesn't have, event attributes, and addresses and styles that run code,
/// in the body and in a header.
fn hostile_state(doc: &Doc) {
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    let page = doc.get_or_insert_map(yjs::PAGE);
    let header = doc.get_or_insert_xml_fragment("header");
    let mut txn = doc.transact_mut();
    for fragment in [&fragment, &header] {
        for tag in [
            "script",
            "iframe",
            "paragraph",
            "heading",
            "image",
            "table",
            "code_block",
            "horizontal_rule",
        ] {
            let at = fragment.len(&txn);
            let element = fragment.insert(&mut txn, at, XmlElementPrelim::empty(tag));
            hostile_attributes(&mut txn, &element);
            let text: XmlTextRef = element.insert(&mut txn, 0, XmlTextPrelim::new(""));
            text.insert_with_attributes(&mut txn, 0, "<script>steal()</script>", hostile_marks());
            let inner = element.insert(&mut txn, 1, XmlElementPrelim::empty("script"));
            let _: XmlTextRef = inner.insert(&mut txn, 0, XmlTextPrelim::new("steal()"));
        }
    }
    page.insert(&mut txn, "size", "</style><script>steal()</script>");
    page.insert(&mut txn, "orientation", "\"><script>steal()</script>");
    page.insert(&mut txn, "top", "url(javascript:steal())");
}

fn hostile_attributes(txn: &mut TransactionMut, element: &XmlElementRef) {
    for (name, value) in [
        ("onclick", "steal()"),
        ("src", "javascript:steal()"),
        ("href", "javascript:steal()"),
        ("alt", "\"><script>steal()</script>"),
        ("style", "background:url(javascript:steal())"),
        ("align", "center\" onclick=\"steal()"),
        ("kind", "</style><script>steal()</script>"),
        ("level", "1 onclick=steal()"),
        ("color", "red;background:url(javascript:steal())"),
        ("background", "url(javascript:steal())"),
        ("width", "100\" onload=\"steal()"),
        ("colwidth", "[\"<script>\"]"),
        ("line_height", "expression(steal())"),
        ("language", "</pre><script>steal()</script>"),
    ] {
        element.insert_attribute(txn, name, Any::from(value));
    }
}

/// A hostile editor sends a document full of scripts over the WebSocket.
/// The file Docs saves, its download, and its version all stay safe.
#[tokio::test]
async fn a_hostile_editor_cant_put_a_script_in_the_file() {
    let server = start().await;
    let address = serve(&server).await;
    let id = server.new_document(&server.alex).await;
    server
        .as_person(&server.alex)
        .share(
            id.parse().unwrap(),
            server.sam.id,
            ShareLevel::Editor,
            server.alex.id,
        )
        .await
        .unwrap();
    let mut sam = Browser::open(address, &server.sam, &id).await;
    sam.change(hostile_state).await;
    sam.add_paragraph("Still a document").await;
    tokio::time::sleep(Duration::from_millis(600)).await;

    let text = server.file_text(&id).await;
    assert!(text.contains("Still a document"), "{text}");
    assert_safe(&text, "the saved file");
    let (status, _, downloaded) = server
        .send(
            &server.alex,
            "GET",
            &format!("/documents/{id}/download?as=html"),
            Vec::new(),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_safe(&String::from_utf8(downloaded).unwrap(), "the download");

    // Someone opening it later gets the same safe file, and the document
    // still works.
    let mut alex = Browser::open(address, &server.alex, &id).await;
    alex.add_paragraph("Fine").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let text = server.file_text(&id).await;
    assert!(text.contains("Fine"), "{text}");
    assert_safe(&text, "the file saved again");
}

/// A file someone made by hand with a Docs data block whose state is full
/// of scripts opens as a document whose saves are safe.
#[tokio::test]
async fn a_hostile_state_in_a_file_opens_safely() {
    let server = start().await;
    let address = serve(&server).await;
    let doc = server_doc();
    hostile_state(&doc);
    // The body is the one Docs would write for the state, so Docs keeps the
    // state rather than taking the body in as a change, plus scripts its
    // reader skips.
    let file = write(&doc, &Pictures::new(), &[]).replace(
        "</main>",
        "<script>steal()</script><noscript><p onclick=\"steal()\">Hi</p></noscript></main>",
    );
    let my_drive = server.storage.top_folder(server.alex.id).await.unwrap();
    let item = server
        .as_person(&server.alex)
        .create_file(my_drive, "Handmade.html", file.as_bytes())
        .await
        .unwrap();
    let id = item.id.to_string();

    let mut alex = Browser::open(address, &server.alex, &id).await;
    alex.add_paragraph("Opened").await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let text = server.file_text(&id).await;
    assert!(text.contains("Opened"), "{text}");
    // The hostile state's text is there, as text.
    assert!(text.contains("&lt;script&gt;steal()"), "{text}");
    assert_safe(&text, "the saved file");
}

/// A small, steady random number source, so a failure happens again.
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const TAGS: &[&str] = &[
    "paragraph",
    "heading",
    "blockquote",
    "code_block",
    "horizontal_rule",
    "image",
    "page_break",
    "table_of_contents",
    "bullet_list",
    "ordered_list",
    "list_item",
    "check_list",
    "check_item",
    "table",
    "table_row",
    "table_cell",
    "table_header",
    "hard_break",
    "footnote",
    "script",
    "iframe",
    "p",
    "",
];

const ATTRIBUTES: &[&str] = &[
    "align",
    "alt",
    "background",
    "border_bottom",
    "border_color",
    "border_top",
    "checked",
    "color",
    "colspan",
    "colwidth",
    "first_line",
    "height",
    "indent",
    "indent_right",
    "kind",
    "level",
    "line_height",
    "order",
    "padding",
    "rowspan",
    "space_after",
    "space_before",
    "src",
    "style",
    "thickness",
    "width",
    "onclick",
    "href",
];

const MARKS: &[&str] = &[
    "bold",
    "italic",
    "underline",
    "strike",
    "code",
    "link",
    "link--a1b2",
    "superscript",
    "subscript",
    "text_color",
    "highlight",
    "font_size",
    "font_family",
    "font_weight",
    "field",
    "comment",
    "onclick",
];

const MARK_KEYS: &[&str] = &["href", "color", "family", "size", "weight", "kind"];

const STRINGS: &[&str] = &[
    "",
    "javascript:steal()",
    " JavaScript:steal()",
    "data:text/html,<script>steal()</script>",
    "\"><script>steal()</script>",
    "red;background:url(javascript:steal())",
    "x'</style><script>steal()</script>",
    "https://example.com/\"onclick=\"steal()",
    "https://example.com/",
    "mailto:a@example.com",
    "#ff0000",
    "#FFF",
    "Arimo",
    "Lato",
    "center",
    "right",
    "justify",
    "title",
    "subtitle",
    "page",
    "pages",
    "dotted",
    "links",
    "decimal",
    "disc",
    "true",
    "1e308",
    "-1",
    "NaN",
    "\u{0}\u{1}\u{feff}",
    "a\r\nb\rc\n",
    "café 🍮",
    "a4",
    "landscape",
];

fn random_any(random: &mut XorShift, depth: u32) -> Any {
    match random.below(if depth > 1 { 6 } else { 9 }) {
        0 => Any::Null,
        1 => Any::Bool(random.below(2) == 0),
        2 => Any::Number(yrs::any::Number::Int(*random.pick(&[
            0,
            1,
            -1,
            2,
            6,
            7,
            9,
            11,
            400,
            700,
            1000,
            i64::MAX,
            i64::MIN,
        ]))),
        3 => Any::Number(yrs::any::Number::Float(*random.pick(&[
            0.5,
            -0.0,
            1.15,
            f64::NAN,
            f64::INFINITY,
            -1e308,
            72.0,
        ]))),
        4 | 5 => Any::from(*random.pick(STRINGS)),
        6 => Any::from(vec![
            random_any(random, depth + 1),
            random_any(random, depth + 1),
        ]),
        7 => {
            let mut map = HashMap::new();
            for _ in 0..random.below(3) {
                map.insert(
                    (*random.pick(MARK_KEYS)).to_owned(),
                    random_any(random, depth + 1),
                );
            }
            Any::Map(Arc::new(map))
        }
        _ => Any::from(vec![1u8, 2, 3]),
    }
}

/// Random marks: usually a mark's map with random keys, sometimes anything.
fn random_marks(random: &mut XorShift) -> Attrs {
    let mut attrs: Attrs = HashMap::new();
    for _ in 0..random.below(4) {
        let value = if random.below(4) == 0 {
            random_any(random, 0)
        } else {
            let mut map = HashMap::new();
            for _ in 0..random.below(3) {
                map.insert((*random.pick(MARK_KEYS)).to_owned(), random_any(random, 1));
            }
            Any::Map(Arc::new(map))
        };
        attrs.insert((*random.pick(MARKS)).into(), value);
    }
    attrs
}

/// Adds random children to `parent`, nested up to `depth` more levels.
fn random_children<P: XmlFragment>(
    random: &mut XorShift,
    txn: &mut TransactionMut,
    parent: &P,
    depth: u32,
) {
    for _ in 0..random.below(5) {
        let at = parent.len(txn);
        if random.below(3) == 0 {
            let text: XmlTextRef = parent.insert(txn, at, XmlTextPrelim::new(""));
            for _ in 0..1 + random.below(3) {
                let end = text.len(txn);
                let typed = *random.pick(STRINGS);
                // The editor writes line ends as line breaks, never in its
                // text, and HTML has no NUL, so files fold both away.
                let typed = typed.replace(['\0', '\r', '\n', '\t'], "");
                text.insert_with_attributes(txn, end, &typed, random_marks(random));
            }
        } else {
            let element = parent.insert(txn, at, XmlElementPrelim::empty(*random.pick(TAGS)));
            for _ in 0..random.below(5) {
                let value = random_any(random, 0);
                element.insert_attribute(txn, *random.pick(ATTRIBUTES), value);
            }
            if depth > 0 {
                random_children(random, txn, &element, depth - 1);
            }
        }
    }
}

/// A random document: random elements, attributes, text, and marks in the
/// body and in each header and footer, and a random page setup.
fn random_document(random: &mut XorShift) -> Doc {
    let doc = server_doc();
    let fragments: Vec<_> = [
        yjs::FRAGMENT,
        "header",
        "footer",
        "first_header",
        "first_footer",
    ]
    .iter()
    .map(|name| doc.get_or_insert_xml_fragment(*name))
    .collect();
    let page = doc.get_or_insert_map(yjs::PAGE);
    let mut txn = doc.transact_mut();
    for (index, fragment) in fragments.iter().enumerate() {
        if index == 0 || random.below(3) == 0 {
            random_children(random, &mut txn, fragment, 4);
        }
    }
    for _ in 0..random.below(6) {
        let key = *random.pick(&[
            "size",
            "orientation",
            "top",
            "right",
            "bottom",
            "left",
            "different_first",
            "margins",
        ]);
        page.insert(&mut txn, key, random_any(random, 0));
    }
    drop(txn);
    doc
}

/// Whatever shape an editor gives the document, Docs writes a safe file
/// without panicking, and the file reads back as the same document.
#[test]
fn random_documents_write_safe_files_that_read_back() {
    let mut random = XorShift(0x2545_f491_4f6c_dd1d);
    for round in 0..1500 {
        let doc = random_document(&mut random);
        let written = catch_unwind(AssertUnwindSafe(|| write(&doc, &Pictures::new(), &[])))
            .unwrap_or_else(|_| panic!("writing round {round} panicked"));
        assert_safe(&written, &format!("round {round}"));

        // The file reads back as the blocks it was written from, and its
        // state as the same document.
        let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let blocks = yjs::read(&doc.transact(), &fragment);
        let read = html::read_document(written.as_bytes());
        assert_eq!(read.blocks, blocks, "round {round}:\n{written}");
        let state = html::state_in(written.as_bytes()).expect("a state");
        let again = server_doc();
        again
            .transact_mut()
            .apply_update(Update::decode_v1(&state).unwrap())
            .unwrap();
        let rewritten = write(&again, &Pictures::new(), &[]);
        let rewritten = html::read_document(rewritten.as_bytes());
        assert_eq!(rewritten.blocks, read.blocks, "round {round}");
        assert_eq!(rewritten.parts, read.parts, "round {round}");
        assert_eq!(rewritten.setup, read.setup, "round {round}");
    }
}

/// Real edits of a document with every kind of block, with a few bytes
/// changed: whatever yrs takes in, Docs reads and writes without panicking.
#[test]
fn mangled_states_never_panic_docs() {
    let sample = "# Plan\n\nSome **bold**, *italic*, [a link](https://example.com), and `code`.\n\n\
        > A quote\n\n- One\n  - Nested\n- Two\n\n1. First\n2. Second\n\n- [x] Done\n- [ ] Not yet\n\n\
        | A | B |\n|---|---|\n| 1 | 2 |\n\n```\ncode\n```\n\n---\n\nNote[^1].\n\n[^1]: The note.\n";
    let (converted, _) = import::convert("md", sample.as_bytes()).unwrap();
    let real = server_doc();
    {
        let fragment = real.get_or_insert_xml_fragment(yjs::FRAGMENT);
        let mut txn = real.transact_mut();
        yjs::insert_blocks(&mut txn, &fragment, 0, &converted.blocks);
    }
    let state = real
        .transact()
        .encode_state_as_update_v1(&StateVector::default());

    let mut random = XorShift(0x9e37_79b9_7f4a_7c15);
    let mut taken = 0;
    for round in 0..3000 {
        let mut update = state.clone();
        for _ in 0..1 + random.below(4) {
            let at = random.below(update.len());
            update[at] = random.next() as u8;
        }
        let doc = server_doc();
        // yrs itself may panic on a mangled update; core catches that.
        let applied = catch_unwind(AssertUnwindSafe(|| {
            let Ok(decoded) = Update::decode_v1(&update) else {
                return false;
            };
            doc.transact_mut().apply_update(decoded).is_ok()
        }));
        if !matches!(applied, Ok(true)) {
            continue;
        }
        taken += 1;
        let written = catch_unwind(AssertUnwindSafe(|| write(&doc, &Pictures::new(), &[])))
            .unwrap_or_else(|_| panic!("writing mangled round {round} panicked"));
        assert_safe(&written, &format!("mangled round {round}"));
    }
    // Enough of them got through to test something.
    assert!(taken > 300, "only {taken} mangled states were taken in");
}

#[test]
fn text_in_the_data_block_cant_end_it() {
    let thread: Thread = serde_json::from_value(json!({
        "id": "</script><script>steal()</script>",
        "start": "AQID",
        "end": "BAUG",
        "quote": "</SCRIPT><!--<script>steal()</script >",
        "comments": [{
            "id": "c1",
            "name": "<script>",
            "text": "</script><script>steal()</script>",
            "at": "2026-11-29T00:00:00Z",
        }],
    }))
    .unwrap_or_else(|err| panic!("{err}"));
    let page = html::page_with_comments(
        &[paragraph("Hi")],
        &Parts::default(),
        None,
        Some(b"</script>"),
        &Pictures::new(),
        std::slice::from_ref(&thread),
    );
    assert_safe(&page, "comments");
    assert_eq!(html::comments_in(page.as_bytes()), vec![thread]);
    let _: Vec<Block> = html::read(page.as_bytes());
}

/// Marks that clash, which only a broken or hostile editor sends, read the
/// same way every time, so saving the same document writes the same file.
#[test]
fn clashing_marks_read_the_same_each_time() {
    let doc = server_doc();
    let fragment = doc.get_or_insert_xml_fragment(yjs::FRAGMENT);
    {
        let mut txn = doc.transact_mut();
        let paragraph = fragment.insert(&mut txn, 0, XmlElementPrelim::empty("paragraph"));
        let text: XmlTextRef = paragraph.insert(&mut txn, 0, XmlTextPrelim::new(""));
        let link = |href: &str| {
            Any::Map(Arc::new(HashMap::from([(
                "href".to_owned(),
                Any::from(href),
            )])))
        };
        let mut attrs: Attrs = HashMap::new();
        attrs.insert("superscript".into(), Any::Map(Arc::default()));
        attrs.insert("subscript".into(), Any::Map(Arc::default()));
        for (name, href) in [
            ("link", "https://example.com/a"),
            ("link--b", "https://example.com/b"),
            ("link--c", "https://example.com/c"),
        ] {
            attrs.insert(name.into(), link(href));
        }
        text.insert_with_attributes(&mut txn, 0, "Clash", attrs);
    }
    let first = yjs::read(&doc.transact(), &fragment);
    for _ in 0..50 {
        assert_eq!(yjs::read(&doc.transact(), &fragment), first);
    }
}
