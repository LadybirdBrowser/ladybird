/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes of the fragment fast path, which the scanner in the parser crate wrote down the operations for.

use core::cell::OnceCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use ak::Utf16StringUnits;
use ak::Utf16View;
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libweb_html_tokenizer::fragment::RustFfiHtmlFragmentOperationKind;
use libweb_html_tokenizer::fragment::ScannedFragment;

use crate::dom::attributes::RepeatedAttributes;
use crate::dom::attributes::append_attributes_to_new_element;
use crate::dom::attributes::release_qualified_name;
use crate::dom::element_factory::ElementRegistry;
use crate::dom::element_factory::create_an_element;
use crate::dom::element_factory::create_an_uncustomized_html_element;
use crate::dom::element_factory::create_element_in_html_namespace;
use crate::dom::element_interface::html_element_interface;
use crate::dom::insert::parser_insert;
use crate::dom::links::append_new_child_for_parser;
use crate::dom::links::append_new_text_for_parser;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use crate::dom::node_objects::create_document_fragment;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::replace::replace_all_with_nodes;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::FlyStringField;
use crate::dom::strings::units_contain_ascii;
use crate::html::form_controls::is_resettable;
use crate::html::form_controls::run_reset_algorithm_of_new_element;
use crate::html::form_owner::is_form_associated_element;
use crate::html::parser::insert_node_for_parser;
use crate::html::parser::utf16_view_from_ffi;
use crate::html::the_end::run_the_end_without_an_html_parser;
use crate::namespace;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

unsafe extern "C" {
    /// The lists of attributes that the elements of `document` with the same attributes share, which it keeps for them.
    fn web_html_fragment_fast_path_shared_element_data_cache(document: &NodeCell) -> *mut c_void;
    /// Sets the encoding of `document` to UTF-8, its source to `source`, and its mode to "quirks".
    fn web_html_fragment_fast_path_begin_document(document: &NodeCell, source: RustFfiHtmlUtf16View);
    fn web_html_fragment_fast_path_set_parser_is_appending_attributes(input: &NodeCell, is_appending: bool);
}

/// The interned string with the code units of `input` in `start..start + length`, which are lowercase ASCII letters,
/// digits and hyphens.
fn name_in(input: Utf16View<'_>, start: u32, length: u32) -> ak::Utf16FlyString {
    let range = start as usize..(start + length) as usize;
    match input {
        Utf16View::Latin1(units) => ak::Utf16FlyString::from_utf8(
            core::str::from_utf8(&units[range]).expect("the scanner only takes ASCII names"),
        ),
        Utf16View::Utf16(units) => ak::Utf16FlyString::from_utf16(&units[range]),
    }
}

fn names_are_equal(input: Utf16View<'_>, first: (u32, u32), second: (u32, u32)) -> bool {
    let range = |(start, length): (u32, u32)| start as usize..(start + length) as usize;
    match input {
        Utf16View::Latin1(units) => units[range(first)] == units[range(second)],
        Utf16View::Utf16(units) => units[range(first)] == units[range(second)],
    }
}

// The longest run of a newline followed by spaces whose string is shared, plus one.
const NEWLINE_THEN_SPACES_TABLE_SIZE: usize = 64;

// OPTIMIZATION: Markup indents tags with a newline followed by spaces, so many Text nodes hold such a run. Like Blink,
//               share one string for each length of these runs instead of allocating one for every Text node.
//               The strings are kept for the thread, so that each parse shares those the parses before it made.
thread_local! {
    static NEWLINE_THEN_SPACES_STRINGS: [OnceCell<Utf16String>; NEWLINE_THEN_SPACES_TABLE_SIZE] =
        const { [const { OnceCell::new() }; NEWLINE_THEN_SPACES_TABLE_SIZE] };
}

/// The length of `text` where it is a run of a newline followed by spaces whose string newline_then_spaces_string()
/// shares.
pub(crate) fn newline_then_spaces_length(text: Utf16View<'_>) -> Option<usize> {
    let length = text.len();
    if length <= 1 || length >= NEWLINE_THEN_SPACES_TABLE_SIZE {
        return None;
    }
    let is_run = match text {
        Utf16View::Latin1(units) => units[0] == b'\n' && units[1..].iter().all(|&unit| unit == b' '),
        Utf16View::Utf16(units) => {
            units[0] == u16::from(b'\n') && units[1..].iter().all(|&unit| unit == u16::from(b' '))
        }
    };
    is_run.then_some(length)
}

/// The string of a newline followed by spaces, `length` code units in all.
#[inline]
pub(crate) fn newline_then_spaces_string(length: usize) -> Utf16String {
    #[cold]
    fn make_indent(length: usize) -> Utf16String {
        const INDENT: [u8; NEWLINE_THEN_SPACES_TABLE_SIZE] = {
            let mut bytes = [b' '; NEWLINE_THEN_SPACES_TABLE_SIZE];
            bytes[0] = b'\n';
            bytes
        };
        Utf16String::from_ascii(&INDENT[..length])
    }

    assert!(length > 1 && length < NEWLINE_THEN_SPACES_TABLE_SIZE);
    NEWLINE_THEN_SPACES_STRINGS.with(|strings| strings[length].get_or_init(|| make_indent(length)).clone())
}

// The longest string of one byte code units that is stored in place, see AK::Detail::MAX_SHORT_STRING_BYTE_COUNT.
const MAX_SHORT_STRING_BYTE_COUNT: usize = size_of::<usize>() - 1;
const RECENT_LONG_STRING_SLOT_COUNT_BITS: usize = 4;
const RECENT_LONG_STRING_SLOT_COUNT: usize = 1 << RECENT_LONG_STRING_SLOT_COUNT_BITS;

// OPTIMIZATION: Markup repeats some attribute values and texts that are too long for a short string, such as a type, a
//               class or a title that is both the text of a label and the value of an input. Some such strings made
//               from Latin-1 input are kept, and one that holds the same code units is shared instead of allocating
//               another.
#[derive(Default)]
struct RecentLongStrings {
    strings: [Option<Utf16String>; RECENT_LONG_STRING_SLOT_COUNT],
    last_code_units: [u64; RECENT_LONG_STRING_SLOT_COUNT],
}

impl RecentLongStrings {
    fn find_or_make(&mut self, code_units: &[u8], make_string: impl FnOnce() -> Utf16String) -> Utf16String {
        if code_units.len() <= MAX_SHORT_STRING_BYTE_COUNT {
            return make_string();
        }
        // OPTIMIZATION: Strings that differ often have the same length and the same start, as the titles and the
        //               identifiers of the items of a list do, so the last code units of each string are kept beside it
        //               as one word, and a string that differs there is passed over without a look at the rest.
        // OPTIMIZATION: Each string has one slot, picked by a hash of its length and its last code units. So a string
        //               that markup gives once, such as an identifier, takes the place of the string in its own slot
        //               alone, and the strings that markup repeats mostly stay in theirs.
        const _: () = assert!(MAX_SHORT_STRING_BYTE_COUNT + 1 >= size_of::<u64>());
        let last_code_units = u64::from_le_bytes(
            code_units[code_units.len() - size_of::<u64>()..]
                .try_into()
                .expect("a long string has a word of code units at its end"),
        );
        // NB: The top bits of the product depend on every bit of the word.
        let index = ((last_code_units ^ code_units.len() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            >> (64 - RECENT_LONG_STRING_SLOT_COUNT_BITS)) as usize;
        if self.last_code_units[index] == last_code_units
            && let Some(string) = &self.strings[index]
            && matches!(string.as_units(), Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) if units == code_units)
        {
            return string.clone();
        }
        let string = make_string();
        self.strings[index] = Some(string.clone());
        self.last_code_units[index] = last_code_units;
        string
    }
}

/// The string with the code units at `start..start + length` of `input`, which are all ASCII if `is_ascii` says so.
fn make_string(input: Utf16View<'_>, start: u32, length: u32, is_ascii: bool) -> Utf16String {
    let (start, length) = (start as usize, length as usize);
    if length == 0 {
        return Utf16String::default();
    }
    match input {
        // OPTIMIZATION: The scanner knows whether text it has scanned is ASCII, which saves finding that out again here
        //               in order to store the string at one byte per code unit.
        // SAFETY: The scanner marks text ASCII only when each of its code units is.
        Utf16View::Latin1(units) if is_ascii => unsafe {
            Utf16String::from_ascii_unchecked(&units[start..start + length])
        },
        Utf16View::Latin1(units) => {
            Utf16String::from_latin1_concatenation(length, false, [&units[start..start + length]])
        }
        Utf16View::Utf16(units) => Utf16String::from_utf16(&units[start..start + length]),
    }
}

/// What making the elements of a tag name of the fragment takes.
struct TagInterface {
    qualified_name: NonNull<QualifiedNameImpl>,
    /// The element interface for the name, or none for a name that can have a custom element definition.
    interface: Option<NodeClassId>,
    repeated_attributes: Option<RepeatedAttributes>,
}

/// An attribute name that is found once for the markup.
struct KnownAttributeName {
    known_name: usize,
    name: (u32, u32),
    qualified_name: NonNull<QualifiedNameImpl>,
}

// NB: Markup with more names than this is rare, and its other names are found for each attribute.
const MAX_KNOWN_ATTRIBUTE_NAMES: usize = 16;

/// Builds the nodes of `fragment`, scanned from `input`, with the node document `document` and the custom element
/// registry `registry`, and pushes each node without a parent to `top_level_nodes`.
fn build(
    main_thread: &mut MainThread<'_>,
    fragment: &ScannedFragment,
    input: Utf16View<'_>,
    document: NodeRef,
    registry: ElementRegistry,
    top_level_nodes: &mut RootedNodes<'_>,
) {
    // OPTIMIZATION: Elements with the same attributes share one attribute list, which the document keeps for them.
    // SAFETY: The document is live, and this runs on the main thread.
    let shared_lists = unsafe { web_html_fragment_fast_path_shared_element_data_cache(document.cell()) };

    // OPTIMIZATION: Each parent is an element made here, which takes any child and is not connected, and each node is
    //               new and has no parent or children yet, so the node is linked without checking those, and without
    //               the steps of linking it that can do nothing for a tree no one has seen. Inserting the top-level
    //               nodes runs the insertion steps for every node.
    // NB: Each parent was appended to a top-level node that the list keeps alive, or to one of its descendants.
    // The parent links we set as we go are also the stack of open elements.
    // The top-level nodes have no parent until after the fragment has been built.
    let mut parent = None;

    let mut recent_long_strings = RecentLongStrings::default();
    let mut find_or_make_string = |start: u32, length: u32, is_ascii: bool| match input {
        Utf16View::Latin1(units) => recent_long_strings
            .find_or_make(&units[start as usize..(start + length) as usize], || {
                make_string(input, start, length, is_ascii)
            }),
        Utf16View::Utf16(_) => make_string(input, start, length, is_ascii),
    };

    // OPTIMIZATION: Markup repeats a few attribute names, so the qualified name of each one is found once.
    // NB: A name that is found once is held until the nodes are built, and another until the element whose attribute
    //     it names has taken it.
    let mut known_attribute_names: Vec<KnownAttributeName> = Vec::new();
    let mut uncached_attribute_names: Vec<NonNull<QualifiedNameImpl>> = Vec::new();
    let mut attribute_names: Vec<*mut QualifiedNameImpl> = Vec::new();
    let mut attribute_values: Vec<usize> = Vec::new();

    let tag_names = fragment.tag_names();
    // OPTIMIZATION: Markup repeats a few tag names, so the element interface for each one is found once. The scanner
    //               numbers the tag names of the fragment, and an element is made from the interface with the number of
    //               its tag name.
    let mut tag_interfaces: Vec<Option<TagInterface>> = Vec::new();
    tag_interfaces.resize_with(tag_names.len(), || None);
    let attributes = fragment.attributes();
    for operation in fragment.operations() {
        match operation.kind {
            RustFfiHtmlFragmentOperationKind::OpenElement | RustFfiHtmlFragmentOperationKind::AppendVoidElement => {
                let tag_slot = usize::from(operation.tag_slot);
                let tag_interface = tag_interfaces[tag_slot].get_or_insert_with(|| {
                    // NB: The name is held until the nodes are built.
                    // SAFETY: The scanner gives the raw word of a live interned string.
                    let qualified_name = unsafe {
                        qualified_name::ensure(main_thread, tag_names[tag_slot], 0, namespace::HTML.raw_identity())
                    };
                    // SAFETY: The name is held.
                    let local_name = unsafe { qualified_name.as_ref() }.local_name();
                    // NB: The scanner takes no custom element names, which all hold a hyphen. One that it took
                    //     regardless would get its definition looked up.
                    let interface =
                        (!units_contain_ascii(local_name.units(), b'-')).then(|| html_element_interface(local_name));
                    TagInterface {
                        qualified_name,
                        interface,
                        repeated_attributes: None,
                    }
                });
                // SAFETY: The name is held.
                let name = unsafe { tag_interface.qualified_name.as_ref() };
                let element = match tag_interface.interface {
                    Some(interface) => {
                        create_an_uncustomized_html_element(main_thread, document, interface, name, registry)
                    }
                    None => create_an_element(main_thread, document, name, None, false, registry),
                };
                if operation.length > 0 {
                    // OPTIMIZATION: An input element leaves the steps for its checked and value attributes to the reset
                    //               algorithm, which runs below. The scanner only takes the Text and Checkbox states.
                    let is_input = element.class_id() == NodeClassId::HTMLInputElement;
                    if is_input {
                        // SAFETY: The element is live.
                        unsafe {
                            web_html_fragment_fast_path_set_parser_is_appending_attributes(element.cell(), true);
                        }
                    }
                    // OPTIMIZATION: The scanner only reuses a nonempty run on the tape for identical attributes.
                    //               If we kept the shared list for that run, skip making the names and values again.
                    if !tag_interface
                        .repeated_attributes
                        .as_ref()
                        .is_some_and(|run| run.try_adopt(main_thread, element, operation.start))
                    {
                        attribute_names.clear();
                        attribute_values.clear();
                        let start = operation.start as usize;
                        for attribute in &attributes[start..start + operation.length as usize] {
                            let value = find_or_make_string(
                                attribute.value_start,
                                attribute.value_length,
                                attribute.value_is_ascii,
                            );
                            let name = (attribute.name_start, attribute.name_length);
                            let known = known_attribute_names
                                .iter()
                                .find(|known| match attribute.known_name {
                                    0 => known.known_name == 0 && names_are_equal(input, known.name, name),
                                    known_name => known.known_name == known_name,
                                })
                                .map(|known| known.qualified_name);
                            let qualified_name = match known {
                                Some(qualified_name) => qualified_name,
                                None => {
                                    let local_name = match attribute.known_name {
                                        0 => name_in(input, attribute.name_start, attribute.name_length),
                                        // SAFETY: The scanner gives the raw word of a live interned string.
                                        known_name => unsafe { ak::Utf16FlyString::from_raw_borrowed(known_name) },
                                    };
                                    // SAFETY: The interned string is live for the call.
                                    let qualified_name =
                                        unsafe { qualified_name::ensure(main_thread, local_name.raw_identity(), 0, 0) };
                                    if known_attribute_names.len() < MAX_KNOWN_ATTRIBUTE_NAMES {
                                        known_attribute_names.push(KnownAttributeName {
                                            known_name: attribute.known_name,
                                            name,
                                            qualified_name,
                                        });
                                    } else {
                                        uncached_attribute_names.push(qualified_name);
                                    }
                                    qualified_name
                                }
                            };
                            attribute_names.push(qualified_name.as_ptr());
                            attribute_values.push(value.into_raw());
                        }
                        // OPTIMIZATION: The element is new and has no parent yet, and no script runs until it is inserted,
                        //               so the steps for the change that can do nothing for it are left out. All of its
                        //               attributes are appended in one call, which makes its list with room for them at
                        //               once.
                        // SAFETY: The element is new, the names are held for the call, and each value is a reference
                        //         that passes to the call. The document keeps the lists, which nothing else borrows.
                        unsafe {
                            append_attributes_to_new_element(
                                main_thread,
                                element,
                                &attribute_names,
                                &attribute_values,
                                shared_lists,
                                operation.start,
                                &mut tag_interface.repeated_attributes,
                            );
                        }
                        // NB: The element holds references of its own to the names.
                        for name in uncached_attribute_names.drain(..) {
                            release_qualified_name(main_thread, name);
                        }
                    }
                    if is_input {
                        // SAFETY: The element is live.
                        unsafe {
                            web_html_fragment_fast_path_set_parser_is_appending_attributes(element.cell(), false);
                        }
                    }
                }
                // OPTIMIZATION: The element is new, not connected and not styled, so the reset skips the steps that can
                //               do nothing for it.
                if is_form_associated_element(element) && is_resettable(element) {
                    run_reset_algorithm_of_new_element(main_thread, element);
                }
                match parent {
                    None => top_level_nodes.push(element),
                    Some(parent) => append_new_child_for_parser(parent, element),
                }
                if operation.kind == RustFfiHtmlFragmentOperationKind::OpenElement {
                    parent = Some(element);
                }
            }
            RustFfiHtmlFragmentOperationKind::CloseElement => {
                parent = parent.expect("the scanner matched every end tag").parent();
            }
            RustFfiHtmlFragmentOperationKind::AppendText => {
                // NB: The scanner marks a run of a newline followed by spaces, so the text is not compared with one here.
                let data = if operation.is_newline_then_spaces
                    && operation.length > 1
                    && (operation.length as usize) < NEWLINE_THEN_SPACES_TABLE_SIZE
                {
                    newline_then_spaces_string(operation.length as usize)
                } else {
                    find_or_make_string(operation.start, operation.length, operation.is_ascii)
                };
                // OPTIMIZATION: Text in an element is made and appended to it in one step.
                match parent {
                    None => top_level_nodes.push(create_text(main_thread, document, data)),
                    Some(parent) => append_new_text_for_parser(main_thread, parent, data),
                }
            }
        }
    }
    for tag_interface in tag_interfaces.into_iter().flatten() {
        release_qualified_name(main_thread, tag_interface.qualified_name);
        if let Some(run) = tag_interface.repeated_attributes {
            run.release(main_thread);
        }
    }
    for known in known_attribute_names {
        release_qualified_name(main_thread, known.qualified_name);
    }
}

fn can_parse_in_context(context: NodeRef) -> bool {
    let Some(element) = context.element_core() else {
        return false;
    };
    let name = element.qualified_name();
    if name.namespace().map(FlyStringField::raw_identity) != Some(namespace::HTML.raw_identity())
        || context.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT == 0
    {
        return false;
    }
    if !matches!(
        name.local_name().units(),
        Utf16StringUnits::Ascii(
            b"body" | b"div" | b"span" | b"ul" | b"ol" | b"li" | b"footer" | b"button" | b"label" | b"p"
        )
    ) {
        return false;
    }
    !core::iter::successors(context.parent(), |node| node.parent())
        .any(|ancestor| ancestor.class_id() == NodeClassId::HTMLFormElement)
}

/// Parses `input`, a restricted subset of in-body markup, in `context`, and pushes the top-level nodes to
/// `top_level_nodes`, which must be empty. Gives false, having made no nodes, for other markup.
fn try_parse_into_detached_nodes(
    main_thread: &mut MainThread<'_>,
    context: NodeRef,
    input: Utf16View<'_>,
    top_level_nodes: &mut RootedNodes<'_>,
) -> bool {
    // OPTIMIZATION: Scan the markup for a restricted in-body grammar before allocating or exposing any DOM nodes. The
    //               scan writes down the nodes to make, which are then constructed directly from ranges of the input,
    //               bypassing tokenization and tree building. All unsupported syntax falls back without side effects,
    //               including custom elements and foreign content.
    //               Like Blink and WebKit, only link the nodes below each top-level node without running the insertion
    //               steps. The caller inserts the top-level nodes, which runs the insertion steps for every node once.
    //               Nothing can observe the skipped steps: the nodes are new, so no script, observer, live range or
    //               collection can reach them, and the children changed steps of a new element have nothing to update.
    assert!(top_level_nodes.is_empty());
    if !can_parse_in_context(context) {
        return false;
    }
    let Some(fragment) = ScannedFragment::scan(input) else {
        return false;
    };
    let document = context.document();
    let registry = ElementRegistry::look_up(document, context);
    build(main_thread, &fragment, input, document, registry, top_level_nodes);
    true
}

/// The DocumentFragment with the nodes of `input`, parsed in `context`, if the fast path takes it.
pub(crate) fn try_parse_html_fragment(
    main_thread: &mut MainThread<'_>,
    context: NodeRef,
    input: Utf16View<'_>,
) -> Option<NodeRef> {
    with_rooted_nodes(main_thread, |main_thread, top_level_nodes| {
        if !try_parse_into_detached_nodes(main_thread, context, input, top_level_nodes) {
            return None;
        }
        let fragment = create_document_fragment(main_thread, context.document());
        for &node in top_level_nodes.as_slice() {
            parser_insert(main_thread, node, fragment, None);
        }
        Some(fragment)
    })
}

/// OPTIMIZATION: Markup the fast fragment parser supports needs no fragment. Inserting the parsed nodes directly runs
///               their insertion steps once and skips removing them from a fragment no one can observe. This returns
///               false, having changed nothing, for markup that the fast parser does not support.
pub(crate) fn try_replace_all_with_parsed_html(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    markup: Utf16View<'_>,
) -> bool {
    with_rooted_nodes(main_thread, |main_thread, nodes| {
        if !try_parse_into_detached_nodes(main_thread, element, markup, nodes) {
            return false;
        }
        replace_all_with_nodes(main_thread, element, nodes);
        true
    })
}

/// `input` without the leading whitespace that the tree builder drops before the html element.
fn without_leading_whitespace(input: Utf16View<'_>) -> Utf16View<'_> {
    let length = input
        .code_units()
        .take_while(|&unit| u8::try_from(unit).is_ok_and(|unit| b" \t\n\x0c".contains(&unit)))
        .count();
    match input {
        Utf16View::Latin1(units) => Utf16View::Latin1(&units[length..]),
        Utf16View::Utf16(units) => Utf16View::Utf16(&units[length..]),
    }
}

fn try_parse_document(main_thread: &mut MainThread<'_>, document: NodeRef, input: Utf16View<'_>) -> bool {
    // OPTIMIZATION: Markup without a doctype whose content is in the fragment fast path's subset of in-body markup,
    //               such as a template given to DOMParser, gets the same document as from the tree builder: the
    //               document is in quirks mode, leading whitespace is dropped, and an html element holds an empty head
    //               and a body with the content. Like innerHTML's fast path, the nodes below each top-level node of the
    //               content are linked without the insertion steps, which inserting that node into the body then runs
    //               for its whole subtree. No parser is created, so the input is not copied into a tokenizer that
    //               would keep it for as long as the document keeps its parser.
    //               Nothing can observe the difference, since no script runs while the document is parsed.
    if document.first_child().is_some() || document.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT == 0 {
        return false;
    }

    // NB: The tree builder drops whitespace before the html element, and leaves carriage returns to the scanner,
    //     which rejects them.
    let content = without_leading_whitespace(input);
    let Some(fragment) = ScannedFragment::scan(content) else {
        return false;
    };

    // NB: These are what creating the parser for a decoded string and running it would have set.
    // SAFETY: The document is live, and the input lives for the call.
    unsafe { web_html_fragment_fast_path_begin_document(document.cell(), input.into()) };

    let insert_html_element = |main_thread: &mut MainThread<'_>, parent: NodeRef, local_name: &str| {
        let local_name = ak::Utf16FlyString::from_utf8(local_name);
        let element = create_element_in_html_namespace(main_thread, document, &local_name);
        insert_node_for_parser(main_thread, parent, element, None);
        element
    };
    let html = insert_html_element(main_thread, document, "html");
    insert_html_element(main_thread, html, "head");
    let body = insert_html_element(main_thread, html, "body");
    assert!(can_parse_in_context(body));

    // NB: The content is parsed in the context of the body.
    let registry = ElementRegistry::look_up(document, body);
    with_rooted_nodes(main_thread, |main_thread, body_children| {
        build(main_thread, &fragment, content, document, registry, body_children);
        for &child in body_children.as_slice() {
            insert_node_for_parser(main_thread, body, child, None);
        }
    });

    run_the_end_without_an_html_parser(document.cell());
    true
}

/// Parses `document` from `input`, whose content must be in the subset of in-body markup that the fragment fast path
/// takes, without a parser, then runs "the end". Gives false, having changed nothing, for other markup.
///
/// # Safety
///
/// `document` must be a live document, `input` must name as many live code units as its length says, and the call must
/// be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_try_parse_document_fast(document: &NodeCell, input: RustFfiHtmlUtf16View) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    // SAFETY: Guaranteed by the caller.
    try_parse_document(&mut main_thread, document, unsafe { utf16_view_from_ffi(input) })
}
