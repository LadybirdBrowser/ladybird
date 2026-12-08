/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Checks the rows the parser gives for a document, as the XML parser of LibWeb builds a tree from them.

use libxml_rust::Document;
use libxml_rust::Options;
use libxml_rust::parse;
use libxml_rust::tape::kind;

fn kind_of(document: &Document, row: usize) -> u8 {
    document.tape.kinds()[row] & kind::MASK
}

fn string<'a>(document: &'a Document, source: &'a [u8], row: usize) -> &'a str {
    let (_, offset, length) = document.tape.row(row);
    std::str::from_utf8(document.storage(source).get(offset, length)).unwrap()
}

fn name<'a>(document: &'a Document, source: &'a [u8], row: usize) -> &'a str {
    let (_, id, _) = document.tape.row(row);
    std::str::from_utf8(document.names.bytes(id, document.storage(source))).unwrap()
}

/// Each attribute of each start tag, as "name=value".
fn attributes(source: &str) -> Vec<String> {
    let source = source.as_bytes();
    let document = parse(source, Options::default());
    assert!(document.errors.is_empty());
    (0..document.tape.len())
        .filter(|&row| kind_of(&document, row) == kind::ATTR)
        .map(|row| {
            format!(
                "{}={}",
                name(&document, source, row),
                string(&document, source, row + 1)
            )
        })
        .collect()
}

#[test]
fn declaring_the_xml_prefix_as_itself_is_an_attribute() {
    let attributes_of_tag =
        attributes("<a b=\"c\" xmlns:xml=\"http://www.w3.org/XML/1998/namespace\" xml:lang=\"en\"/>");
    assert_eq!(attributes_of_tag.len(), 3);
    assert!(attributes_of_tag.contains(&"xmlns:xml=http://www.w3.org/XML/1998/namespace".to_string()));
    assert!(attributes_of_tag.contains(&"xml:lang=en".to_string()));

    assert!(
        !parse(b"<a xmlns:xml=\"urn:other\"/>", Options::default())
            .errors
            .is_empty()
    );

    // The same goes for a declaration the DTD supplies.
    let defaulted = attributes(
        "<!DOCTYPE a [<!ATTLIST a xmlns:xml CDATA \"http://www.w3.org/XML/1998/namespace\" b CDATA \"c\">]><a/>",
    );
    assert_eq!(defaulted.len(), 2);
    assert!(defaulted.contains(&"xmlns:xml=http://www.w3.org/XML/1998/namespace".to_string()));
}

#[test]
fn comments_in_the_internal_subset_are_not_content() {
    let source = b"<!DOCTYPE a [<!-- in the subset -->]><!-- before --><a><!-- inside --></a>";
    let document = parse(
        source,
        Options {
            preserve_comments: true,
            ..Options::default()
        },
    );
    assert!(document.errors.is_empty());
    let comments: Vec<&str> = (0..document.tape.len())
        .filter(|&row| kind_of(&document, row) == kind::COMMENT)
        .map(|row| string(&document, source, row))
        .collect();
    assert_eq!(comments, [" before ", " inside "]);
}

#[test]
fn an_entity_declared_nowhere_we_read_is_an_error() {
    // The external subset isn't read, so it may declare the entity, but what it stands for is unknown either way.
    for source in [
        "<a>&b;</a>",
        "<!DOCTYPE a SYSTEM 'a.dtd'><a>&b;</a>",
        "<!DOCTYPE a SYSTEM 'a.dtd'><a c='&b;'/>",
    ] {
        assert!(!parse(source.as_bytes(), Options::default()).errors.is_empty());
    }
}

#[test]
fn a_namespace_name_need_not_be_a_uri() {
    for source in [
        "<a xmlns='not a uri'/>",
        "<p:a xmlns:p='http://a/%zz'/>",
        "<!DOCTYPE a [<!ATTLIST a xmlns CDATA 'not a uri'>]><a/>",
    ] {
        assert!(parse(source.as_bytes(), Options::default()).errors.is_empty());
    }
}

#[test]
fn an_error_in_a_run_of_text_comes_between_its_pieces() {
    let source = b"<!DOCTYPE a SYSTEM 'a.dtd'><a>A&amp;B&missing;C&amp;D</a>";
    let document = parse(source, Options::default());
    assert_eq!(document.errors.len(), 1);
    let error_row = document.errors[0].row as usize;
    let text_before: String = (0..error_row)
        .filter(|&row| kind_of(&document, row) == kind::TEXT)
        .map(|row| string(&document, source, row))
        .collect();
    let text_after: String = (error_row..document.tape.len())
        .filter(|&row| kind_of(&document, row) == kind::TEXT)
        .map(|row| string(&document, source, row))
        .collect();
    assert_eq!(text_before, "A&B");
    assert_eq!(text_after, "C&D");
}

#[test]
fn line_ends_in_the_identifiers_of_a_doctype_are_line_feeds() {
    let source = b"<!DOCTYPE a PUBLIC \"p\r\nq\" \"s\rt\"><a/>";
    let document = parse(source, Options::default());
    assert!(document.errors.is_empty());
    let doctype = (0..document.tape.len())
        .find(|&row| kind_of(&document, row) == kind::DOCTYPE)
        .unwrap();
    assert_eq!(string(&document, source, doctype + 1), "p\nq");
    assert_eq!(string(&document, source, doctype + 2), "s\nt");
}

#[test]
fn dtd_defaulted_name_errors_come_before_the_element() {
    let document = parse(
        b"<!DOCTYPE svg [<!ATTLIST svg a::b CDATA \"\">]><svg xmlns:a=\"urn:a\"><g/></svg>",
        Options::default(),
    );
    assert_eq!(document.errors.len(), 1);
    assert!((0..document.tape.len()).all(|row| kind_of(&document, row) != kind::START));
}
