/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the derive doesn't compile.

#[path = "../../macros/src/expansion.rs"]
mod expansion;

fn errors_of(source: &str) -> Vec<String> {
    match expansion::expand(&syn::parse_str(source).expect("the source is that of a type")) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.into_iter().map(|error| error.to_string()).collect(),
    }
}

fn errors_of_field(attributes: &str) -> Vec<String> {
    errors_of(&format!("struct Record {{ {attributes} field: u32 }}"))
}

#[test]
fn a_field_has_exactly_one_answer() {
    assert!(errors_of_field("")[0].starts_with("say what becomes of this field when a page is saved"));
    for attributes in [
        r#"#[snapshot("name", made_again = "why")]"#,
        r#"#[snapshot("name")] #[snapshot("other name")]"#,
        r#"#[snapshot(made_again = "why", lost = "what")]"#,
        r#"#[snapshot(waits_for = "name")] #[snapshot(waits_for = "name")]"#,
    ] {
        assert_eq!(errors_of_field(attributes), ["a field has one answer"], "{attributes}");
    }
}

#[test]
fn only_the_start_of_a_cell_has_no_answer() {
    for (fields, count_of_errors) in [
        ("header: Header", 0),
        ("base: Base", 0),
        ("header: Header, field: u32", 1),
        ("header: Header, base: Base", 1),
        (r#"#[snapshot("field")] field: u32, header: Header"#, 1),
        ("first: Header", 1),
    ] {
        let errors = errors_of(&format!(r#"#[snapshot(kind = "Kind")] struct State {{ {fields} }}"#));
        assert_eq!(errors.len(), count_of_errors, "{fields}");
    }
    assert_eq!(errors_of("struct Record { header: Header }").len(), 1);
}

#[test]
fn what_would_do_nothing_is_an_error() {
    let init = r#"#[snapshot("name", init = 1)]"#;
    assert_eq!(
        errors_of_field(init),
        ["every file has the field, so `init` says nothing"]
    );
    let init = r#"#[snapshot(made_with_cell = "why", init = 1)]"#;
    assert_eq!(
        errors_of_field(init),
        ["the cell has the field, so `init` says nothing"]
    );
    let twice = r#"#[snapshot(lost = "what", init = 1, init = 2)]"#;
    assert_eq!(errors_of_field(twice), ["this is said twice"]);
    for source in [
        "#[snapshot(after = Record::go_on)] struct Record { }",
        "#[snapshot(after = Choice::go_on)] enum Choice { Unit }",
    ] {
        assert_eq!(errors_of(source), ["only a kind has something to do after loading"]);
    }
    let choice = r#"#[snapshot(kind = "Kind")] enum Choice { Unit }"#;
    assert_eq!(errors_of(choice), ["the state of a kind is a struct"]);
    let union = "union Either { one: u32, other: u32 }";
    assert_eq!(errors_of(union), ["nobody can say which field of a union is set"]);
    assert_eq!(errors_of("enum Never {}"), ["no value of it can ever be saved"]);
    for layout in ["packed", "C, packed(2)"] {
        let packed = format!("#[repr({layout})] struct Record {{ }}");
        assert_eq!(
            errors_of(&packed),
            ["the fields of a packed type can't be written one by one"]
        );
    }
}

#[test]
fn only_a_kind_has_fields_that_are_made_with_the_cell() {
    let field = r#"#[snapshot(made_with_cell = "why")] field: u32"#;
    let kind = format!("#[snapshot(kind)] struct State {{ header: Header, {field} }}");
    assert!(errors_of(&kind).is_empty());
    for source in [
        format!("struct Record {{ {field} }}"),
        format!("enum Choice {{ Payload {{ {field} }} }}"),
    ] {
        assert_eq!(errors_of(&source), ["only the fields of a kind are made with the cell"]);
    }
}

#[test]
fn every_wrong_field_is_named_at_once() {
    let source = r#"struct Record {
        #[snapshot(maid_again = "why")] a: u32,
        #[snapshot("")] b: u32,
        #[snapshot(lost = " ")] c: u32,
    }"#;
    let errors = [
        "this is not one of a field's answers",
        "say how files call it",
        "say why",
    ];
    assert_eq!(errors_of(source), errors);
}

#[test]
fn no_two_fields_have_one_name() {
    let source = r#"#[snapshot(kind = "Kind")] struct State {
        #[snapshot("a")] b: u32,
        #[snapshot("c")] a: u32,
        #[snapshot("a")] c: u32,
    }"#;
    assert_eq!(errors_of(source), ["files have \"a\" already"]);
}

#[test]
fn a_variant_is_its_field_or_has_fields_with_names() {
    let errors_of_variant = |variant: &str| errors_of(&format!("enum Choice {{ {variant} }}"));
    for variant in [
        "Unit",
        "Payload(u32)",
        r#"Payload(#[snapshot("name")] u32)"#,
        r#"#[snapshot("payload")] Payload { field: u32, #[snapshot(lost = "what")] other: u32 }"#,
        r#"Payload(#[snapshot("a")] u32, #[snapshot(made_again = "why")] u32)"#,
    ] {
        assert!(errors_of_variant(variant).is_empty(), "{variant}");
    }
    assert_eq!(errors_of_variant("Payload(u32, u32)").len(), 2);
    for (variant, error) in [
        (
            "#[snapshot(after = go_on)] Unit",
            "a variant has a name, and nothing else",
        ),
        (
            r#"Payload { #[snapshot("b")] a: u32, b: u32 }"#,
            "files have \"b\" already",
        ),
        (r#"First, #[snapshot("First")] Second"#, "files have \"First\" already"),
        (r#"#[snapshot("a", "b")] Unit"#, "a variant has one name"),
    ] {
        assert_eq!(errors_of_variant(variant), [error]);
    }
}
