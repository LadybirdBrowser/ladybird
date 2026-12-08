/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes of the fragment fast path, which the scanner in the parser crate wrote down the operations for.

use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use ak::Utf16StringUnits;
use ak::Utf16View;
use libweb_html_tokenizer::code_units::RustFfiHtmlUtf16View;
use libweb_html_tokenizer::fragment::RustFfiHtmlFragmentOperationKind;
use libweb_html_tokenizer::fragment::ScannedFragment;

use crate::dom::attributes::append_attributes_to_new_element;
use crate::dom::attributes::release_qualified_name;
use crate::dom::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use crate::dom::element_objects::create_uncustomized_element_without_cxx_payload;
use crate::dom::links::append_new_child_for_parser;
use crate::dom::links::append_new_text_for_parser;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::qualified_name;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::html::form_controls::is_resettable;
use crate::html::form_controls::run_reset_algorithm_of_new_element;
use crate::html::form_owner::is_form_associated_element;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The C++ FragmentFastPathBuilder of HTMLParser.cpp, which makes the elements and the attribute names, and keeps the
/// top-level nodes.
type Builder = *mut c_void;

/// The registry that the elements of the fragment fast path get.
/// NB: Laid out as C++'s FragmentFastPathRegistry.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code, reason = "C++ passes them")]
enum Registry {
    None,
    GlobalRegistryOfDocument,
    Other,
}

unsafe extern "C" {
    fn web_html_fragment_fast_path_did_accept(builder: Builder, registry: &mut Registry) -> *mut c_void;
    fn web_html_fragment_fast_path_tag_interface(
        builder: Builder,
        tag_slot: u8,
        local_name: usize,
        class_id: &mut NodeClassId,
    ) -> Option<NonNull<QualifiedNameImpl>>;
    fn web_html_fragment_fast_path_create_element(builder: Builder, tag_slot: u8, local_name: usize) -> *mut NodeCell;
    fn web_html_fragment_fast_path_append_top_level_node(builder: Builder, node: &NodeCell);
    fn web_html_fragment_fast_path_set_parser_is_appending_attributes(input: &NodeCell, is_appending: bool);
}

/// The input of the fragment, as one byte or two bytes per code unit.
#[derive(Clone, Copy)]
enum Input<'a> {
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

impl Input<'_> {
    /// The interned string with the code units in `start..start + length`, which are lowercase ASCII letters, digits
    /// and hyphens.
    fn name(self, start: u32, length: u32) -> ak::Utf16FlyString {
        let range = start as usize..(start + length) as usize;
        match self {
            Input::Latin1(units) => ak::Utf16FlyString::from_utf8(
                core::str::from_utf8(&units[range]).expect("the scanner only takes ASCII names"),
            ),
            Input::Utf16(units) => ak::Utf16FlyString::from_utf16(&units[range]),
        }
    }

    fn names_are_equal(self, first: (u32, u32), second: (u32, u32)) -> bool {
        let range = |(start, length): (u32, u32)| start as usize..(start + length) as usize;
        match self {
            Input::Latin1(units) => units[range(first)] == units[range(second)],
            Input::Utf16(units) => units[range(first)] == units[range(second)],
        }
    }
}

// The longest run of a newline followed by spaces whose string is shared, plus one.
const NEWLINE_THEN_SPACES_TABLE_SIZE: usize = 64;

// OPTIMIZATION: Markup indents tags with a newline followed by spaces, so many Text nodes hold such a run. Like Blink,
//               share one string for each length of these runs instead of allocating one for every Text node.
//               The strings are kept for the thread, so that each parse shares those the parses before it made.
struct NewlineThenSpacesStrings([Option<Utf16String>; NEWLINE_THEN_SPACES_TABLE_SIZE]);

thread_local! {
    static NEWLINE_THEN_SPACES_STRINGS: RefCell<NewlineThenSpacesStrings> =
        const { RefCell::new(NewlineThenSpacesStrings([const { None }; NEWLINE_THEN_SPACES_TABLE_SIZE])) };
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
pub(crate) fn newline_then_spaces_string(length: usize) -> Utf16String {
    assert!(length > 1 && length < NEWLINE_THEN_SPACES_TABLE_SIZE);
    NEWLINE_THEN_SPACES_STRINGS.with_borrow_mut(|strings| {
        strings.0[length]
            .get_or_insert_with(|| {
                let mut bytes = [b' '; NEWLINE_THEN_SPACES_TABLE_SIZE];
                bytes[0] = b'\n';
                Utf16String::from_ascii(&bytes[..length])
            })
            .clone()
    })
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
fn make_string(input: Input<'_>, start: u32, length: u32, is_ascii: bool) -> Utf16String {
    let (start, length) = (start as usize, length as usize);
    if length == 0 {
        return Utf16String::default();
    }
    match input {
        // OPTIMIZATION: The scanner knows whether text it has scanned is ASCII, which saves finding that out again here
        //               in order to store the string at one byte per code unit.
        // SAFETY: The scanner marks text ASCII only when each of its code units is.
        Input::Latin1(units) if is_ascii => unsafe { Utf16String::from_ascii_unchecked(&units[start..start + length]) },
        Input::Latin1(units) => Utf16String::from_latin1_concatenation(length, false, [&units[start..start + length]]),
        Input::Utf16(units) => Utf16String::from_utf16(&units[start..start + length]),
    }
}

/// Who makes the elements of a tag name of the fragment.
#[derive(Clone, Copy)]
enum TagElements {
    NotLookedUp,
    /// Rust makes them, of the class with this id and the qualified name the builder keeps.
    Rust(NodeClassId, NonNull<QualifiedNameImpl>),
    /// The builder makes them.
    Builder,
}

/// An attribute name that is found once for the markup.
struct KnownAttributeName {
    known_name: usize,
    name: (u32, u32),
    qualified_name: NonNull<QualifiedNameImpl>,
}

// NB: Markup with more names than this is rare, and its other names are found for each attribute.
const MAX_KNOWN_ATTRIBUTE_NAMES: usize = 16;

/// Builds the nodes of `fragment`, scanned from `input`, with the node document `document`. Each node without a parent
/// goes to the builder.
///
/// # Safety
///
/// `builder` must be a live FragmentFastPathBuilder that makes elements for `document` with `registry`, and
/// `shared_lists` null or the document's shared element data cache, which no one else borrows.
unsafe fn build(
    main_thread: &mut MainThread<'_>,
    fragment: &ScannedFragment,
    input: Input<'_>,
    document: NodeRef,
    builder: Builder,
    registry: Registry,
    shared_lists: *mut c_void,
) {
    // OPTIMIZATION: Each parent is an element made here, which takes any child and is not connected, and each node is
    //               new and has no parent or children yet, so the node is linked without checking those, and without
    //               the steps of linking it that can do nothing for a tree no one has seen. Inserting the top-level
    //               nodes runs the insertion steps for every node.
    // NB: Each parent was appended to a top-level node that the builder keeps alive, or to one of its descendants.
    let mut parents: Vec<NodeRef> = Vec::with_capacity(32);
    let append = |parents: &[NodeRef], node: NodeRef| match parents.last() {
        // SAFETY: The builder is live.
        None => unsafe { web_html_fragment_fast_path_append_top_level_node(builder, node.cell()) },
        Some(&parent) => append_new_child_for_parser(parent, node),
    };

    let mut recent_long_strings = RecentLongStrings::default();
    let mut find_or_make_string = |start: u32, length: u32, is_ascii: bool| match input {
        Input::Latin1(units) => recent_long_strings
            .find_or_make(&units[start as usize..(start + length) as usize], || {
                make_string(input, start, length, is_ascii)
            }),
        Input::Utf16(_) => make_string(input, start, length, is_ascii),
    };

    // OPTIMIZATION: Markup repeats a few attribute names, so the qualified name of each one is found once.
    // NB: A name that is found once is held until the nodes are built, and another until the element whose attribute
    //     it names has taken it.
    let mut known_attribute_names: Vec<KnownAttributeName> = Vec::new();
    let mut uncached_attribute_names: Vec<NonNull<QualifiedNameImpl>> = Vec::new();
    let mut attribute_names: Vec<*mut QualifiedNameImpl> = Vec::new();
    let mut attribute_values: Vec<usize> = Vec::new();

    let tag_names = fragment.tag_names();
    // OPTIMIZATION: Rust makes the elements of a class that has no C++ payload itself, as the builder would, with the
    //               state "uncustomized" and the flag for the document's global registry where that is their registry.
    //               The builder finds the element interface of each tag name once.
    let element_flags = match registry {
        Registry::None => Some(0),
        Registry::GlobalRegistryOfDocument => Some(ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY),
        Registry::Other => None,
    };
    let mut tag_elements = vec![TagElements::NotLookedUp; tag_names.len()];
    let attributes = fragment.attributes();
    for operation in fragment.operations() {
        match operation.kind {
            RustFfiHtmlFragmentOperationKind::OpenElement | RustFfiHtmlFragmentOperationKind::AppendVoidElement => {
                let tag_slot = usize::from(operation.tag_slot);
                let local_name = tag_names[tag_slot];
                if let (TagElements::NotLookedUp, Some(_)) = (tag_elements[tag_slot], element_flags) {
                    let mut class_id = NodeClassId::NotANode;
                    // SAFETY: The builder is live.
                    let name = unsafe {
                        web_html_fragment_fast_path_tag_interface(
                            builder,
                            operation.tag_slot,
                            local_name,
                            &mut class_id,
                        )
                    };
                    tag_elements[tag_slot] = match name {
                        Some(name) => TagElements::Rust(class_id, name),
                        None => TagElements::Builder,
                    };
                }
                let rust_element = match (tag_elements[tag_slot], element_flags) {
                    // SAFETY: The builder keeps the name alive until the nodes are built.
                    (TagElements::Rust(class_id, name), Some(flags)) => {
                        create_uncustomized_element_without_cxx_payload(
                            main_thread,
                            document,
                            class_id,
                            unsafe { name.as_ref() },
                            flags,
                        )
                    }
                    _ => None,
                };
                let element = match rust_element {
                    Some(element) => element,
                    None => {
                        tag_elements[tag_slot] = TagElements::Builder;
                        // SAFETY: The builder is live, and makes a live element.
                        unsafe {
                            let element =
                                web_html_fragment_fast_path_create_element(builder, operation.tag_slot, local_name);
                            NodeRef::from_cell(&*element, main_thread)
                        }
                    }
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
                                0 => known.known_name == 0 && input.names_are_equal(known.name, name),
                                known_name => known.known_name == known_name,
                            })
                            .map(|known| known.qualified_name);
                        let qualified_name = match known {
                            Some(qualified_name) => qualified_name,
                            None => {
                                let local_name = match attribute.known_name {
                                    0 => input.name(attribute.name_start, attribute.name_length),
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
                    //         that passes to the call. Guaranteed by the caller for the lists.
                    unsafe {
                        append_attributes_to_new_element(
                            main_thread,
                            element,
                            &attribute_names,
                            &attribute_values,
                            shared_lists,
                        );
                    }
                    // NB: The element holds references of its own to the names.
                    for name in uncached_attribute_names.drain(..) {
                        release_qualified_name(main_thread, name);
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
                append(&parents, element);
                if operation.kind == RustFfiHtmlFragmentOperationKind::OpenElement {
                    parents.push(element);
                }
            }
            RustFfiHtmlFragmentOperationKind::CloseElement => {
                parents.pop();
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
                match parents.last() {
                    None => {
                        let text = create_text(main_thread, document, data);
                        append(&parents, text);
                    }
                    Some(&parent) => append_new_text_for_parser(main_thread, parent, data),
                }
            }
        }
    }
    for known in known_attribute_names {
        release_qualified_name(main_thread, known.qualified_name);
    }
}

/// Scans `input` for the fragment fast path, and if it takes it, tells the builder so and builds its nodes with the node
/// document `document`, each node without a parent going to the builder. Gives whether it took the input.
///
/// # Safety
///
/// `input` must point at its live code units, `document` must be a live document, `builder` a live
/// FragmentFastPathBuilder that makes elements for it, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_parse_fragment_fast(
    input: RustFfiHtmlUtf16View,
    document: &NodeCell,
    builder: Builder,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let Some(fragment) = (unsafe { ScannedFragment::scan(input) }) else {
        return false;
    };
    // NB: Nothing here runs script, which could change the input, until the nodes are inserted.
    // SAFETY: Guaranteed by the caller.
    let input = unsafe {
        if input.length == 0 {
            Input::Latin1(&[])
        } else if !input.latin1.is_null() {
            Input::Latin1(ak::slice_from_raw_parts(input.latin1, input.length))
        } else {
            Input::Utf16(ak::slice_from_raw_parts(input.utf16, input.length))
        }
    };
    // NB: The builder gives the document's shared element data cache once it has done what it does for the input, which
    //     can change the document in ways that drop the cache.
    let mut registry = Registry::Other;
    // SAFETY: The builder is live.
    let shared_lists = unsafe { web_html_fragment_fast_path_did_accept(builder, &mut registry) };
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The document is live.
    let document = unsafe { NodeRef::from_cell(document, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    unsafe {
        build(
            &mut main_thread,
            &fragment,
            input,
            document,
            builder,
            registry,
            shared_lists,
        );
    }
    true
}
