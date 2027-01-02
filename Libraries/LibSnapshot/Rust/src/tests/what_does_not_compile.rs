/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the derives don't compile.

#[path = "../../macros/src/expansion.rs"]
mod expansion;

type Derive = fn(&syn::DeriveInput) -> syn::Result<proc_macro2::TokenStream>;

fn errors_of_derive(derive: Derive, source: &str) -> Vec<String> {
    match derive(&syn::parse_str(source).expect("the source is that of a type")) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.into_iter().map(|error| error.to_string()).collect(),
    }
}

fn errors_of(source: &str) -> Vec<String> {
    errors_of_derive(expansion::expand, source)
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
    let with = r#"#[snapshot(made_again = "why", with = Other)]"#;
    assert_eq!(
        errors_of_field(with),
        ["files don't have the field, so `with` says nothing"]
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

fn errors_of_field_in_parts(attributes: &str) -> Vec<String> {
    let source = format!("struct Core {{ {attributes} field: u32 }}");
    errors_of_derive(expansion::in_parts::expand, &source)
}

fn errors_of_flag(attributes: &str) -> Vec<String> {
    let source = format!("#[repr(u8)] enum Flag {{ {attributes} IsSet = 1 }}");
    errors_of_derive(expansion::in_parts::expand_flags, &source)
}

#[test]
fn a_field_in_parts_and_a_flag_are_told_the_answers_that_they_can_give() {
    type ErrorsOf = fn(&str) -> Vec<String>;
    for (errors_of_answer, what, count_of_answers) in [
        (errors_of_field_in_parts as ErrorsOf, "field", 6),
        (errors_of_flag, "flag", 5),
    ] {
        let [all_answers] = &errors_of_answer("")[..] else {
            panic!("a {what} without an answer has one error");
        };
        assert!(all_answers.starts_with(&format!("say what becomes of this {what} when a page is saved")));
        let answers = all_answers
            .lines()
            .skip(1)
            .map(|line| line.split_once("]: ").unwrap().0);
        let answers: Vec<_> = answers.map(|answer| format!("{answer}]")).collect();
        assert_eq!(answers.len(), count_of_answers);
        for answer in &answers {
            assert!(errors_of_answer(answer).is_empty(), "{answer}");
            let two_answers = format!("{answer} {}", answers[0]);
            assert_eq!(errors_of_answer(&two_answers), ["only one answer can be true"]);
        }
        for attributes in ["#[snapshot(refuse = \"what\")]", "#[snapshot(lost = \"what\")]"] {
            assert_eq!(errors_of_answer(attributes), [all_answers.as_str()], "{attributes}");
        }
        assert_eq!(errors_of_answer("#[snapshot(made_again = \"\")]"), ["say why"]);
        assert_eq!(
            errors_of_answer("#[snapshot(in_part = field)]"),
            ["say which field of which struct has it, as in `in_part = Record::field`"]
        );
    }
}

#[test]
fn the_compiler_looks_at_what_an_answer_names() {
    for (answer, assertion) in [
        (
            "in_part = Record::field",
            "in_parts :: assert_that_files_have :: < Record >",
        ),
        ("flags = Flags", "flags :: assert_that_no_file_has_any :: < Flags >"),
    ] {
        let source = format!("struct Core {{ #[snapshot({answer})] field: Cell<u8> }}");
        let code = expansion::in_parts::expand(&syn::parse_str(&source).unwrap()).unwrap();
        let code = code.to_string();
        assert!(
            code.contains(&format!("const _ : () = :: libsnapshot_rust :: {assertion}")),
            "{code}"
        );
    }
}

#[test]
fn what_only_the_other_types_have_is_an_error() {
    assert_eq!(
        errors_of_field_in_parts(r#"#[snapshot("name")]"#),
        ["no record has the whole type, so say which one has the field: in_part = Record::field"]
    );
    for attributes in ["#[snapshot(in_parts)]", "#[snapshot(flags = Flag)]"] {
        assert!(errors_of_flag(attributes)[0].starts_with("say what becomes of this flag"));
    }
    for (derive, source, error) in [
        (
            expansion::in_parts::expand as Derive,
            r#"#[snapshot(kind = "Kind")] struct Core { }"#,
            "only what is in the type has answers",
        ),
        (expansion::in_parts::expand, "enum Core { }", "only a struct has parts"),
        (
            expansion::in_parts::expand_flags,
            "#[repr(u8)] struct Flags { }",
            "the flags are the variants of an enum",
        ),
        (
            expansion::in_parts::expand_flags,
            "#[repr(C)] enum Flags { }",
            "say how large the word with the flags is, as in #[repr(u8)]",
        ),
        (
            expansion::in_parts::expand_flags,
            r#"#[repr(u8)] enum Flags { #[snapshot("a")] A = 1, #[snapshot("a")] B = 2 }"#,
            "files have \"a\" already",
        ),
    ] {
        assert_eq!(errors_of_derive(derive, source), [error]);
    }
}
