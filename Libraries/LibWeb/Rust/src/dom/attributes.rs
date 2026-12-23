/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The attributes of an element: getting, changing, appending and removing them, on the attribute list of the element's
//! core, and handling their changes.
//! https://dom.spec.whatwg.org/#concept-element-attribute
//!
//! Rust allocates, grows and frees the list, and makes and interns the qualified names of its attributes, see
//! qualified_name.rs, so getting, appending, changing and removing an attribute, and detaching its Attr node, see
//! attr.rs, is done here, in place.
//!
//! Handling an attribute change runs steps that C++ owns: the editing history, mutation records and the attribute
//! change steps. Rust calls into C++ for them only when they have something to do, as the core flags tell: an element
//! in a document with no editing history and no one who hears of its attribute changes, and that has no attribute
//! change steps for the attribute's name, has nothing to do in C++. What is left of the attribute change steps is done here: the collection and tree versions, and, for an element the style
//! engine does not see, the steps for its id and its classes, which are core state.

use crate::stage::OnMainThread;
use core::cell::Cell;
use core::ptr::NonNull;
use smallvec::SmallVec;

use super::attr;
use super::collection::collection_attributes_changed;
use super::element_core::Attribute;
use super::element_core::ELEMENT_EXTRA_HAS_CLASS_LIST;
use super::element_core::ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS;
use super::element_core::ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS;
use super::element_core::ELEMENT_IS_CUSTOM;
use super::element_core::ELEMENT_IS_FORM_ASSOCIATED_CUSTOM;
use super::element_core::ElementCore;
use super::element_core::SharedElementData;
use super::element_steps;
use super::hooks;
use super::hooks::ATTRIBUTE_CHANGE_NEW_VALUE_IS_NULL;
use super::hooks::ATTRIBUTE_CHANGE_OLD_VALUE_IS_NULL;
use super::hooks::ATTRIBUTE_CHANGE_RUN_ATTRIBUTE_CHANGE_STEPS;
use super::hooks::ATTRIBUTE_CHANGE_STEPS;
use super::hooks::ATTRIBUTE_CHANGE_TELL_STYLE_ENGINE;
use super::hooks::ATTRIBUTE_CHANGE_VALUE_IS_UNCHANGED;
use super::id_map;
use super::mutation_observers::MutationRecordFacts;
use super::mutation_observers::MutationRecordType;
use super::mutation_observers::queue_a_mutation_record;
use super::node::NodeCell;
use super::node_class::NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS;
use super::node_class::NodeClassId;
use super::node_core::DOCUMENT_HAS_EDITING_HISTORY;
use super::node_core::DOCUMENT_HAS_MUTATION_LISTENER;
use super::node_core::DOCUMENT_IS_HTML_DOCUMENT;
use super::node_ref::NodeRef;
use super::qualified_name;
use super::qualified_name::LOCAL_NAME_COLLECTION_ATTRIBUTE_TYPES;
use super::qualified_name::LOCAL_NAME_HAS_BASE_STEPS;
use super::qualified_name::LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE;
use super::qualified_name::LOCAL_NAME_HAS_HTML_ELEMENT_STEPS;
use super::qualified_name::LOCAL_NAME_IS_CLASS;
use super::qualified_name::LOCAL_NAME_IS_ID;
use super::qualified_name::LOCAL_NAME_IS_NAME;
use super::qualified_name::LOCAL_NAME_IS_SLOT;
use super::qualified_name::LOCAL_NAME_REFLECTS_ARIA_ELEMENTS;
use super::qualified_name::QualifiedNameImpl;
use super::slots;
use super::slots::IsSlotName;
use super::strings::BorrowedString;
use super::strings::FlyStringField;
use super::strings::StringField;
use super::strings::ascii_lowercase_short_raw;
use super::strings::raw_strings_equal;
use super::strings::string_hash;
use super::strings::units_contain_ascii_uppercase;
use super::strings::units_equal;
use super::strings::units_equal_ascii;
use super::strings::units_equal_ascii_lowercased;
use super::strings::{is_short_raw, is_unique_raw};
use super::tree_version::bump_dom_tree_version;
use crate::css::declaration_block::DeclarationBlock;
use crate::css::style::dom_inputs;
use crate::dom::element::as_element;
use crate::editing::history;
use crate::html::attr_associated::aria_attribute_change_steps;
use crate::html::custom_element_reactions::enqueue_an_attribute_changed_callback_reaction;
use crate::html::input_attributes;
use crate::html::named_properties;
use crate::html::named_properties::ChangedAttribute;
use crate::html::reflected_token_lists;
use crate::stage::MainThread;
use crate::svg::reflected_objects;
use ak::Utf16StringUnits;
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

crate::stage::main_thread_ffi_entries!(without_host);

/// https://infra.spec.whatwg.org/#html-namespace
pub(crate) const HTML_NAMESPACE: &str = "http://www.w3.org/1999/xhtml";
pub(crate) const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// A qualified name to look an attribute up by.
#[derive(Clone, Copy)]
enum LookupName<'a> {
    /// The name, whose raw word is this. A short name in ASCII lowercase is one too.
    Exact(usize),
    /// The name in ASCII lowercase, of a name that is not short.
    Lowercased(BorrowedString<'a>),
}

impl<'a> LookupName<'a> {
    /// `qualified_name`, in ASCII lowercase where `lowercase` says so.
    #[inline(always)]
    fn new(qualified_name: BorrowedString<'a>, lowercase: bool) -> Self {
        if !lowercase {
            return Self::Exact(qualified_name.raw());
        }
        if is_short_raw(qualified_name.raw()) {
            return Self::Exact(ascii_lowercase_short_raw(qualified_name.raw()));
        }
        if !units_contain_ascii_uppercase(qualified_name.units()) {
            return Self::Exact(qualified_name.raw());
        }
        Self::Lowercased(qualified_name)
    }

    #[inline(always)]
    fn matches(self, attribute_qualified_name: usize) -> bool {
        match self {
            // SAFETY: The name looked up lives for the lookup, and the attribute's name as long as its list, which the
            //         caller borrows.
            Self::Exact(raw) => unsafe { raw_strings_equal(attribute_qualified_name, raw) },
            // SAFETY: The attribute's name lives as long as its list, which the caller borrows.
            Self::Lowercased(name) => units_equal_ascii_lowercased(
                unsafe { ak::utf16_string_units(&attribute_qualified_name) },
                name.units(),
            ),
        }
    }

    #[inline(always)]
    fn is_ascii(self, ascii: &str) -> bool {
        match self {
            // SAFETY: The raw word is that of a live string, or a short string in place.
            Self::Exact(raw) => units_equal_ascii(unsafe { ak::utf16_string_units(&raw) }, ascii),
            Self::Lowercased(name) => {
                units_equal_ascii_lowercased(Utf16StringUnits::Ascii(ascii.as_bytes()), name.units())
            }
        }
    }

    /// The interned local name to use when the lookup missed.
    fn intern(self) -> ak::Utf16FlyString {
        match self {
            // SAFETY: The caller lends the name for the lookup, including the append on a miss.
            Self::Exact(raw) => fly_string_of(unsafe { BorrowedString::from_raw(raw) }),
            Self::Lowercased(name) => {
                ak::Utf16FlyString::from_utf16_string(&name.to_utf16_string().to_ascii_lowercase())
            }
        }
    }
}

/// Whether the element is in the HTML namespace and its node document is an HTML document, where a qualified name to
/// look an attribute up by is first put in ASCII lowercase.
#[inline(always)]
pub(super) fn lowercases_qualified_names(element: NodeRef) -> bool {
    if element.document_core().flags() & DOCUMENT_IS_HTML_DOCUMENT == 0 {
        return false;
    }
    let core = element.element_core().expect("only an element has attributes");
    element.class_id().is_a(NodeClassId::HTMLElement)
        || core
            .qualified_name()
            .namespace()
            .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE))
}

/// Writes the declarations of the element's inline style to its style attribute, where script changed them since,
/// before the attribute named `is_style_attribute` says is read.
#[inline(always)]
pub(crate) fn synchronize_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    is_style_attribute: impl FnOnce() -> bool,
) {
    let core = element.element_core().expect("only an element has attributes");
    if core.style_attribute_is_dirty() && is_style_attribute() {
        hooks::synchronize_style_attribute(main_thread, element);
    }
}

/// The index of the first attribute in the element's attribute list whose qualified name is `name`.
#[inline(always)]
fn find_by_qualified_name(main_thread: &mut MainThread<'_>, element: NodeRef, name: LookupName) -> Option<usize> {
    synchronize_attribute(main_thread, element, || name.is_ascii("style"));
    let attributes = element
        .element_core()
        .expect("only an element has attributes")
        .attributes();
    let LookupName::Exact(raw) = name else {
        return attributes
            .iter()
            .position(|attribute| name.matches(attribute.name().as_string().raw_identity()));
    };
    // OPTIMIZATION: The name looked up is decoded once, rather than for each attribute it is compared with.
    // SAFETY: The name looked up lives for the lookup.
    let units = unsafe { ak::utf16_string_units(&raw) };
    let raw_is_unique = is_unique_raw(raw);
    attributes.iter().position(|attribute| {
        let attribute_name = attribute.name().as_string();
        let attribute_raw = attribute_name.raw_identity();
        // NB: The names compare as raw_strings_equal() compares them.
        attribute_raw == raw
            || (!(raw_is_unique && is_unique_raw(attribute_raw)) && units_equal(attribute_name.units(), units))
    })
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-name
#[inline(always)]
pub(crate) fn get_an_attribute_by_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    qualified_name: BorrowedString,
) -> Option<usize> {
    // 1. If element is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII lowercase.
    let name = LookupName::new(qualified_name, lowercases_qualified_names(element));

    // 2. Return the first attribute in element's attribute list whose qualified name is qualifiedName; otherwise null.
    find_by_qualified_name(main_thread, element, name)
}

/// What `read` makes of the value of the changed attribute `name`, if `element` still has it.
pub(crate) fn changed_attribute_value<R>(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    read: impl FnOnce(&StringField) -> R,
) -> Option<R> {
    let element = as_element(main_thread, element);
    element
        .attributes()
        .iter()
        .find(|attribute| {
            attribute.name().local_name().raw_identity() == name.local_name().raw_identity()
                && attribute.name().namespace().map(|namespace| namespace.raw_identity())
                    == name.namespace().map(|namespace| namespace.raw_identity())
        })
        .map(|attribute| read(attribute.value()))
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-get-by-namespace
/// The namespace and the local name are interned strings.
#[inline(always)]
pub(super) fn get_an_attribute_by_namespace_and_local_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    namespace: Option<BorrowedString>,
    local_name: BorrowedString,
) -> Option<usize> {
    // 1. If namespace is the empty string, then set it to null.
    let namespace = namespace.filter(|namespace| !namespace.units().is_empty());

    synchronize_attribute(main_thread, element, || {
        namespace.is_none() && local_name.raw() == ak::fly_string_raw!("style")
    });

    // 2. Return the attribute in element's attribute list whose namespace is namespace and local name is localName, if
    //    any; otherwise null.
    let core = element.element_core().expect("only an element has attributes");
    core.attributes().iter().position(|attribute| {
        let name = attribute.name();
        // NB: The names are interned, so they are equal exactly when their raw identities are.
        name.local_name().raw_identity() == local_name.raw()
            && match (name.namespace(), namespace) {
                (None, None) => true,
                (Some(attribute_namespace), Some(namespace)) => attribute_namespace.raw_identity() == namespace.raw(),
                _ => false,
            }
    })
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-change
pub(super) fn change_an_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    index: usize,
    value: ak::Utf16String,
) {
    let core = element.element_core().expect("only an element has attributes");
    let new_value = value.clone();

    // 1. Let oldValue be attribute's value.
    // 2. Set attribute's value to value.
    // SAFETY: Nothing borrows the attribute's value.
    let old_value = unsafe { core.data().replace_value(index, value) };

    // 3. Handle attribute changes for attribute with attribute's element, oldValue, and value.
    // NB: The name is held for the steps, which can take the attribute out of the list.
    let name = hold_qualified_name(core.attributes()[index].name().parts());
    handle_attribute_changes(
        main_thread,
        element,
        name,
        Some(old_value.raw_identity()),
        Some(new_value.raw_identity()),
    );
    release_qualified_name(main_thread, name);
}

/// Makes room in the attribute list of `element` for `count` more attributes than it holds.
pub(crate) fn reserve_attributes(element: NodeRef, count: usize) {
    element
        .element_core()
        .expect("only an element has attributes")
        .data()
        .reserve(count);
}

/// "Append an attribute" for an attribute whose local name, prefix and namespace are `local_name`, `prefix` and
/// `namespace`, and whose value is `value`, and `element`.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
pub(crate) fn append_an_attribute_with_interned_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: &ak::Utf16FlyString,
    prefix: Option<&ak::Utf16FlyString>,
    namespace: Option<&ak::Utf16FlyString>,
    value: ak::Utf16String,
) {
    let raw = |string: Option<&ak::Utf16FlyString>| string.map_or(0, ak::Utf16FlyString::raw_identity);
    // SAFETY: The interned strings are live for the call.
    let name = unsafe { qualified_name::ensure(main_thread, local_name.raw_identity(), raw(prefix), raw(namespace)) };
    append_an_attribute_named(main_thread, element, name, value);
    release_qualified_name(main_thread, name);
}

/// Script can give a run of elements the same first attribute before inserting them.
/// Share the list where only the collection and tree versions can have readers.
fn can_skip_first_attribute_change_steps(element: NodeRef, name: &QualifiedNameImpl) -> bool {
    let core = element.element_core().expect("only an element has attributes");
    !core.data().has_allocation()
        && !needs_steps_after_adoption(element.class_id().steps(), name)
        // Only the ID and class checks work unchanged on an element with a parent.
        && (element.parent().is_none() || name.local_name_facts() & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0)
        && !element.is_connected()
        && element.core().style_node_id().is_none()
        && adoption_is_unobserved(element)
}

/// Step 2.5 of cloning a single node, for the element `node` and its copy `copy`, which has no attributes.
/// https://dom.spec.whatwg.org/#clone-a-single-node
pub(super) fn copy_attributes(main_thread: &mut MainThread<'_>, node: NodeRef, copy: NodeRef) {
    // NB: The style attribute is written out first where script changed its declarations, as reading it does.
    synchronize_attribute(main_thread, node, || true);
    let source = node.element_core().expect("only an element has attributes");
    let count = source.attributes().len();
    if count == 0 {
        return;
    }

    // As in the fragment parser, no collection can have seen the new element yet. Share the
    // attributes, ID and classes until either element writes to them. Inline style can depend
    // on the source document, and an element with a NamedNodeMap cannot share its list.
    let mut index = if adoption_is_unobserved(copy)
        && source.data().inline_declarations().is_none()
        && let Some(steps) = SharedAttributeSteps::for_copy(source, copy)
        && let Some(list) = source.data().share()
    {
        // Extra filter bits from descendants of the source can only give false positives.
        steps.adopt(main_thread, copy, &list, source.subtree_name_filter());
        list.release(main_thread);
        count
    } else {
        copy.element_core()
            .expect("only an element has attributes")
            .data()
            .reserve(count);
        0
    };

    // 5. For each attribute of node's attribute list:
    // NB: Handling an attribute change can run script that changes node's attributes, so the list is read anew for
    //     each attribute.
    while let Some(attribute) = source.attributes().get(index) {
        index += 1;

        // 1. Let copyAttribute be the result of cloning a single node given attribute, document, and null.
        // NB: An attribute that is no Attr node has a namespace, namespace prefix, local name and value, which the copy
        //     shares.
        let name = hold_qualified_name(attribute.name().parts());
        let value = attribute.value().to_utf16_string();

        // 2. Append copyAttribute to copy.
        append_an_attribute_named(main_thread, copy, name, value);
        release_qualified_name(main_thread, name);
    }
}

/// Appends an attribute named `name`, which the caller holds a reference to, whose value is `value`, to `element`.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
fn append_an_attribute_named(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    value: ak::Utf16String,
) {
    // 1. Append attribute to element's attribute list.
    // SAFETY: The caller holds the name for the change steps.
    let parts = unsafe { name.as_ref() };
    let skip_change_steps = can_skip_first_attribute_change_steps(element, parts);
    append_named_to_list(main_thread, element, parts, &value, skip_change_steps);

    // 2. Set attribute's element to element.
    // 3. Set attribute's node document to element's node document.
    // 4. Handle attribute changes for attribute with element, null, and attribute's value.
    if skip_change_steps {
        // The list supplies the ID and parsed classes. Collections may already have seen the element.
        note_attribute_change(main_thread, element, parts.local_name_facts());
    } else {
        handle_attribute_changes(main_thread, element, name, None, Some(value.raw_identity()));
    }
}

/// Look for a shared list before allocating one or making a private copy.
/// Run any remaining steps after releasing the borrow of the document's cache.
fn append_named_to_list(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    value: &ak::Utf16String,
    skip_change_steps: bool,
) {
    let mut append = || {
        append_to_attribute_list(element, hold_qualified_name(name), value.clone());
        if skip_change_steps {
            set_id_or_classes(main_thread, element, name, value.raw_identity());
        }
    };
    // Don't share the list before steps that could set its ID, classes or inline style.
    if !skip_change_steps
        && (name.namespace().is_some()
            || name.local_name_facts() & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS | LOCAL_NAME_HAS_BASE_STEPS) != 0
            || element.first_child().is_some())
    {
        return append();
    }

    let core = element.element_core().expect("only an element has attributes");
    let new_attribute = || ParserAttribute {
        name: NonNull::from(name),
        value: value.clone(),
    };
    let attributes: &[ParserAttribute] = match core.attributes() {
        [] if !core.data().has_allocation() => &[new_attribute()],
        [first]
            if core.data().is_shared()
                && name_needs_no_attribute_changes_on_adoption(first.name().parts())
                && core.data().inline_declarations().is_none() =>
        {
            &[
                ParserAttribute {
                    name: NonNull::from(first.name().parts()),
                    value: first.value().to_utf16_string(),
                },
                new_attribute(),
            ]
        }
        _ => return append(),
    };
    let key = shared_element_data_key(attributes);
    if key == 0 {
        return append();
    }
    let lists = super::document::shared_element_data_cache(element.document()).cast::<SharedElementDataCache>();
    // SAFETY: No script runs and no other code borrows the cache during the append.
    let Some(lists) = (unsafe { lists.as_mut() }) else {
        return append();
    };
    if let Some((list, filter_bits, _)) = lists.find(key, attributes) {
        // SAFETY: Nothing borrows the attributes through this element across the append.
        unsafe { core.data().replace_shared(main_thread, list) };
        add_to_subtree_name_filter(element, filter_bits);
    } else {
        append();
        lists.remember(
            main_thread,
            key,
            core,
            attributes,
            name_needs_no_attribute_changes_on_adoption(name),
        );
    }
}

/// Appends an attribute named `name`, which the caller holds a reference to, whose value is `value`, to `element`, an
/// element that the parser just made and has not inserted yet.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
///
/// NB: The element is new, has no parent, is not connected, has no style node, is not custom and has no Attr nodes.
///     No script can run as the parser appends these attributes. Handling the change does what handle_attribute_changes() does, with
///     these steps left out, as they can do nothing for such an element:
///     - Moving the element between the entries of its tree's map of elements by ID, which only a connected element
///       is in, and telling the style engine of the change, which only hears of a connected or styled element.
///     - Moving the versions of the attributes that the collections read. Those are versions of the node document, but
///       no collection can be rooted at the new element, so one that could hold it is rooted at a node whose subtree
///       the element only joins after the change, and then also finds that the children of a node changed: the element
///       tree version of the document, the generation of the root's children or the node tree version move as the
///       element joins them.
///     - Moving the DOM tree version of the element's tree. The element is the root of its tree, which shares its
///       versions with the other trees whose root is an element of its node document, see tree_version.rs. No one can
///       have looked at the element's tree yet, and none of the others changed, so no cache needs to find them changed.
///       Nor would the move change the document's version of its tree positions, which only ever equals a version of
///       the document's own tree.
///     The editing history, the mutation record, the custom element reaction and the attribute change steps of the
///     element, in C++ and in Rust, still run as they do for every element, as do the steps of slots and slottables.
///     Those of the element's id and classes then set its ID and its classes alone.
fn append_an_attribute_to_new_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: &ParserAttribute,
    skip_change_steps: bool,
) {
    debug_assert!(element.parent().is_none() && !element.is_connected());
    debug_assert!(element.core().style_node_id().is_none());

    // 1. Append attribute to element's attribute list.
    // SAFETY: The parser holds the name and value across the steps, which can remove the attribute.
    let name = unsafe { attribute.name.as_ref() };
    append_to_attribute_list(element, hold_qualified_name(name), attribute.value.clone());

    // 2. Set attribute's element to element.
    // 3. Set attribute's node document to element's node document.
    // 4. Handle attribute changes for attribute with element, null, and attribute's value.
    let raw = attribute.value.raw_identity();
    if !skip_change_steps {
        handle_attribute_changes_of(
            main_thread,
            element,
            attribute.name,
            None,
            Some(raw),
            ChangedElement::NewFromParser,
        );
        return;
    }
    set_id_or_classes(main_thread, element, name, raw);
}

fn set_id_or_classes(main_thread: &mut MainThread<'_>, element: NodeRef, name: &QualifiedNameImpl, raw: usize) {
    let facts = name.local_name_facts();
    if facts & LOCAL_NAME_IS_ID != 0 {
        set_id(element, Some(raw));
    } else if facts & LOCAL_NAME_IS_CLASS != 0 {
        set_classes(main_thread, element, Some(raw));
    }
}

/// Appends an attribute named `name` whose value is `value`, whose references pass to the list, to `element`'s attribute
/// list, and adds its local name to the subtree name filters.
pub(super) fn append_to_attribute_list(element: NodeRef, name: NonNull<QualifiedNameImpl>, value: ak::Utf16String) {
    // SAFETY: The list's reference keeps the name's parts alive.
    add_to_subtree_name_filter(element, unsafe { name.as_ref() }.local_name_filter_bit());
    let core = element.element_core().expect("only an element has attributes");
    // SAFETY: Nothing borrows an attribute of the list.
    unsafe { core.data().append(name, value) };
}

/// https://dom.spec.whatwg.org/#concept-element-attributes-remove
pub(super) fn remove_an_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, index: usize) {
    // 1. Let element be attribute's element.
    let core = element.element_core().expect("only an element has attributes");

    // 2. Remove attribute from element's attribute list.
    // SAFETY: Nothing borrows an attribute of the list.
    let (name, old_value) = unsafe { core.data().take(index) };

    // 3. Set attribute's element to null.
    // NB: Only an attribute that has an Attr node keeps its element, in the node.
    // SAFETY: The list's reference to the name passed to this function.
    attr::detach_attribute_node(element, unsafe { name.as_ref() }, &old_value);

    // 4. Handle attribute changes for attribute with element, attribute's value, and null.
    handle_attribute_changes(main_thread, element, name, Some(old_value.raw_identity()), None);
    release_qualified_name(main_thread, name);
}

/// Takes a reference to the parts of a qualified name, which release_qualified_name() drops.
#[inline(always)]
pub(super) fn hold_qualified_name(parts: &QualifiedNameImpl) -> NonNull<QualifiedNameImpl> {
    // SAFETY: The parts are live, and only the main thread counts the references to them.
    unsafe { parts.add_reference() };
    NonNull::from(parts)
}

/// Drops a reference to the parts of a qualified name, which the caller holds.
#[inline(always)]
pub(crate) fn release_qualified_name(main_thread: &mut MainThread<'_>, name: NonNull<QualifiedNameImpl>) {
    // SAFETY: The caller holds the reference, on the main thread.
    unsafe { qualified_name::release(main_thread, name) }
}

/// https://dom.spec.whatwg.org/#handle-attribute-changes
/// The caller holds a reference to the parts of the name, and to the values.
pub(super) fn handle_attribute_changes(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    old_value: Option<usize>,
    new_value: Option<usize>,
) {
    handle_attribute_changes_of(main_thread, element, name, old_value, new_value, ChangedElement::Any);
}

/// The element whose attribute changes, which tells handle_attribute_changes_of() which of its steps can do anything.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChangedElement {
    /// Any element.
    Any,
    /// An element that the parser just made and appends an attribute to, see
    /// append_an_attribute_to_new_element().
    NewFromParser,
    /// A new element that adopted a complete attribute list, including the ID and parsed classes.
    NewWithCompleteList,
}

/// https://dom.spec.whatwg.org/#handle-attribute-changes
/// The caller holds a reference to the parts of the name, and to the values.
#[inline(always)]
fn handle_attribute_changes_of(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: NonNull<QualifiedNameImpl>,
    old_value: Option<usize>,
    new_value: Option<usize>,
    changed_element: ChangedElement,
) {
    let value_changed = match (old_value, new_value) {
        // SAFETY: The caller holds a reference to the values.
        (Some(old_value), Some(new_value)) => !unsafe { raw_strings_equal(old_value, new_value) },
        (None, None) => false,
        _ => true,
    };
    let element_flags = element.element_core().expect("only an element has attributes").flags();

    let mut steps = 0;
    if old_value.is_none() {
        steps |= ATTRIBUTE_CHANGE_OLD_VALUE_IS_NULL;
    }
    if new_value.is_none() {
        steps |= ATTRIBUTE_CHANGE_NEW_VALUE_IS_NULL;
    }
    // NB: Mutations during a recorded editing command must go through the Editing proxy functions.
    if element.document_core().flags() & DOCUMENT_HAS_EDITING_HISTORY != 0 {
        history::notify_dom_mutation(element.document());
    }

    // SAFETY: The caller holds a reference to the name's parts.
    let parts = unsafe { name.as_ref() };
    // OPTIMIZATION: The namespace is read and the local name decoded once, for every step below that acts on them.
    // OPTIMIZATION: What the steps below need to know of the name was worked out as the name was made, so none of them
    //               compares the local name to the names it acts on.
    let has_namespace = parts.namespace().is_some();
    let name_facts = parts.local_name_facts();

    // 1. Queue a mutation record of "attributes" for element with attribute's local name, attribute's namespace,
    //    oldValue, « », « », null, and null.
    let facts = MutationRecordFacts {
        name: parts.local_name().raw_identity(),
        namespace_uri: parts.namespace().map_or(0, |namespace| namespace.raw_identity()),
        old_value: old_value.unwrap_or(0),
        record_type: MutationRecordType::Attributes,
        old_value_is_null: old_value.is_none(),
    };
    queue_a_mutation_record(main_thread, element, &facts, &[], &[], None, None);

    // NB: The style engine hears of a change to an attribute of an element that is connected or that it styles, which
    //     the attribute change steps tell it of where they run.
    let style_engine_hears =
        changed_element == ChangedElement::Any && (element.is_connected() || element.core().style_node_id().is_some());

    // 3. Run the attribute change steps with element, attribute's local name, oldValue, newValue, and attribute's
    //    namespace.
    // NB: The attribute change steps of every element keep the element's ID, see set_id(), which C++ reads. A
    //     connected element whose ID changes also moves between the entries of its tree's map of elements by ID, see
    //     id_map.rs, and the style engine hears of its new ID. All of these happen before C++ hears of the change,
    //     whose steps for the id only tell the other systems keyed by the ID.
    let keeps_id_and_classes = changed_element != ChangedElement::NewWithCompleteList;
    if keeps_id_and_classes && value_changed && name_facts & LOCAL_NAME_IS_ID != 0 {
        let old_id = set_id(element, new_value);
        // NB: Setting the ID an element already has, as an empty value does where it had none, moves nothing.
        let new_id = element.element_core().expect("only an element has an ID").id();
        let id_changed =
            old_id.as_ref().map(ak::Utf16FlyString::raw_identity) != new_id.map(FlyStringField::raw_identity);
        if changed_element == ChangedElement::Any && element.is_connected() {
            id_map::element_id_changing(main_thread, element, old_value, new_value);
            if id_changed {
                named_properties::element_id_or_name_changed(main_thread, element, ChangedAttribute::Id);
            }
        }
        if style_engine_hears && id_changed {
            let element_read = as_element(main_thread, element);
            if dom_inputs::record_element_id_change(element_read) {
                hooks::style_engine_staged_first_input(main_thread, element.document());
            }
        }
    }
    // NB: A connected element whose name changes can join or leave the potentially named elements of its document.
    if value_changed
        && !has_namespace
        && name_facts & LOCAL_NAME_IS_NAME != 0
        && changed_element == ChangedElement::Any
        && element.is_connected()
    {
        named_properties::element_id_or_name_changed(main_thread, element, ChangedAttribute::Name);
    }
    // https://html.spec.whatwg.org/multipage/infrastructure.html#html-attribute-change-steps
    // If element is not on a stack of open elements of an HTML parser, and either localName is id, or localName is
    // name and element is an a element, then process internal resource links given element's node document.
    // NB: An element still on the parser's stack is processed for too: popping it only processes the links whose
    //     target it may be by its ID or name then, which a change before may have taken away from it.
    if value_changed
        && !has_namespace
        && changed_element == ChangedElement::Any
        && element.is_connected()
        && (name_facts & LOCAL_NAME_IS_ID != 0
            || (name_facts & LOCAL_NAME_IS_NAME != 0 && element.class_id().is_a(NodeClassId::HTMLAnchorElement)))
    {
        crate::html::link::process_internal_resource_links(main_thread, element.document());
    }
    // NB: So do those that keep the element's classes, see set_classes(), after which the style engine hears of each
    //     class that joined or left them.
    if keeps_id_and_classes && value_changed && name_facts & LOCAL_NAME_IS_CLASS != 0 {
        if style_engine_hears {
            let core = element.element_core().expect("only an element has classes");
            // SAFETY: Nothing borrows the element's classes across the change.
            let old_classes = unsafe { core.class_names().take() };
            set_classes(main_thread, element, new_value);
            let element_read = as_element(main_thread, element);
            let staged_first_input = dom_inputs::record_element_class_change(element_read, old_classes.as_slice());
            old_classes.release(main_thread);
            if staged_first_input {
                hooks::style_engine_staged_first_input(main_thread, element.document());
            }
        } else {
            set_classes(main_thread, element, new_value);
        }
    }
    let class_step = if !has_namespace && name_facts & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0 {
        NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS
    } else if changed_element != ChangedElement::Any {
        NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS
    } else {
        NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS
    };
    let class_has_steps = element.class_id().steps() & class_step != 0;
    let has_own_steps = class_has_steps && has_own_cxx_attribute_change_steps(element, parts);
    if !style_engine_hears
        && !has_own_steps
        && (run_core_attribute_change_steps(element, name_facts)
            || (changed_element != ChangedElement::Any && base_steps_need_existing_element(parts)))
    {
        // NB: These were all the attribute change steps for the change.
    } else if has_attribute_change_steps(
        has_own_steps,
        element.class_id().is_a(NodeClassId::HTMLElement),
        has_namespace,
        name_facts,
        value_changed,
    ) {
        steps |= ATTRIBUTE_CHANGE_RUN_ATTRIBUTE_CHANGE_STEPS;
    } else if value_changed && style_engine_hears {
        steps |= ATTRIBUTE_CHANGE_TELL_STYLE_ENGINE;
    }
    // SAFETY: The caller holds a reference to the old value.
    let borrowed_old_value = old_value.map(|old_value| unsafe { BorrowedString::from_raw(old_value) });
    if class_has_steps {
        element_steps::run_attribute_change_steps_before_cxx(
            main_thread,
            element,
            parts,
            borrowed_old_value,
            value_changed,
        );
    }

    // 2. If element is custom, then enqueue a custom element callback reaction with element, callback name
    //    "attributeChangedCallback", and « attribute's local name, oldValue, newValue, attribute's namespace ».
    // NB: Enqueuing the reaction runs no script, so it can follow the parts of step 3 above.
    if element_flags & ELEMENT_IS_CUSTOM != 0 {
        // SAFETY: The caller holds a reference to the values.
        let to_string = |value| unsafe { BorrowedString::from_raw(value) }.to_utf16_string();
        enqueue_an_attribute_changed_callback_reaction(
            main_thread,
            element,
            parts.local_name().raw_identity(),
            parts.namespace().map_or(0, |namespace| namespace.raw_identity()),
            || (old_value.map(to_string), new_value.map(to_string)),
        );
    }

    if steps & ATTRIBUTE_CHANGE_STEPS != 0 {
        if !value_changed {
            steps |= ATTRIBUTE_CHANGE_VALUE_IS_UNCHANGED;
        }
        hooks::attribute_changed(
            main_thread,
            element,
            name,
            old_value.unwrap_or(0),
            new_value.unwrap_or(0),
            steps,
        );
    }
    // OPTIMIZATION: Only a class with attribute change steps of its own can have some in Rust, as every form-associated
    //               class does, and a form-associated custom element.
    if class_has_steps || element_flags & ELEMENT_IS_FORM_ASSOCIATED_CUSTOM != 0 {
        element_steps::run_attribute_change_steps(main_thread, element, parts, borrowed_old_value, value_changed);
    }
    if !has_namespace && name_facts & LOCAL_NAME_REFLECTS_ARIA_ELEMENTS != 0 {
        aria_attribute_change_steps(main_thread, element, parts.local_name().raw_identity());
    }
    // NB: The DOMTokenLists of the reflected IDL attributes of an element that keeps them in its rarer extras follow
    //     the changes to the content attributes they reflect.
    if !has_namespace
        && element
            .element_core()
            .expect("only an element has attributes")
            .extra_flags()
            & ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS
            != 0
    {
        reflected_token_lists::attribute_changed(main_thread, element, parts.local_name().units());
    }
    // NB: So do the objects of the reflecting IDL attributes of an SVG element that keeps them in its rarer extras.
    if !has_namespace
        && element
            .element_core()
            .expect("only an element has attributes")
            .extra_flags()
            & ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS
            != 0
    {
        reflected_objects::attribute_changed(element, parts.local_name().units());
    }

    // NB: The attribute change steps of every element that C++ does not run: those of slots and slottables, which
    //     return early where the value stays the same, the collections whose filters read the attribute, and the DOM
    //     tree version.
    if value_changed {
        let name_steps = name_facts;
        if name_steps & LOCAL_NAME_IS_SLOT != 0 {
            slots::run_name_attribute_change_steps(main_thread, element, IsSlotName::No, old_value, new_value);
        } else if name_steps & LOCAL_NAME_IS_NAME != 0 && slots::is_slot(element) {
            slots::run_name_attribute_change_steps(main_thread, element, IsSlotName::Yes, old_value, new_value);
        }
        // NB: See append_an_attribute_to_new_element() for why no collection needs to hear of a change to a new element
        //     from the parser, and why its tree version stays.
        if changed_element == ChangedElement::Any {
            note_attribute_change(main_thread, element, name_steps);
        }
    }
}

fn note_attribute_change(main_thread: &mut MainThread<'_>, element: NodeRef, name_facts: u16) {
    let attribute_types = (name_facts & LOCAL_NAME_COLLECTION_ATTRIBUTE_TYPES) as u8;
    if attribute_types != 0 {
        collection_attributes_changed(main_thread, element, attribute_types);
    }
    bump_dom_tree_version(main_thread, element);
}

/// Element::run_attribute_change_steps() updates spell checking for these names and the
/// input method for a focused readonly control. An element the fragment parser just made
/// has no text to check, no focus and no style node. Its class still runs its own steps.
fn base_steps_need_existing_element(name: &QualifiedNameImpl) -> bool {
    name.local_name_facts() & LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE != 0
        && name.namespace().is_none()
        && matches!(
            name.local_name().units(),
            Utf16StringUnits::Ascii(b"spellcheck" | b"readonly" | b"disabled" | b"type")
        )
}

/// Answers whether the attribute change steps of every element for a change to its attribute without a namespace whose
/// local name is the ASCII `local_name` change only the element's core, which handle_attribute_changes() has already
/// kept. They do for the element's id, and for its classes where no DOMTokenList reflects them.
#[inline(always)]
fn run_core_attribute_change_steps(element: NodeRef, name_facts: u16) -> bool {
    if name_facts & LOCAL_NAME_IS_ID != 0 {
        return true;
    }
    let core = element.element_core().expect("only an element has attributes");
    name_facts & LOCAL_NAME_IS_CLASS != 0 && core.extra_flags() & ELEMENT_EXTRA_HAS_CLASS_LIST == 0
}

/// The interned string with the code units of the string `string`.
#[inline(always)]
pub(super) fn fly_string_of(string: BorrowedString) -> ak::Utf16FlyString {
    if is_unique_raw(string.raw()) {
        // SAFETY: A short string and a static string are their own interned strings, and own no storage.
        return unsafe { ak::Utf16FlyString::from_raw_owned(string.raw()) };
    }
    ak::Utf16FlyString::from_utf16_string(&string.to_utf16_string())
}

/// Keeps the element's ID for the value `value` of its id attribute, as the attribute change steps of every element do,
/// and answers the ID it had.
/// https://dom.spec.whatwg.org/#concept-id
fn set_id(element: NodeRef, value: Option<usize>) -> Option<ak::Utf16FlyString> {
    // SAFETY: The caller borrows the value for the call.
    let value = value.map(|value| unsafe { BorrowedString::from_raw(value) });
    // An element's unique identifier (ID) is its id attribute's value, if it has one and its value is not the empty
    // string; otherwise the element has no ID.
    let id = value.filter(|value| !value.units().is_empty()).map(fly_string_of);
    let core = element.element_core().expect("only an element has an ID");
    // SAFETY: Nothing borrows the element's ID across the change.
    unsafe { core.id_field().replace(id) }
}

/// Sets the element's classes to the tokens of the value `value`, of its class attribute, and adds them to the subtree
/// name filters.
/// https://dom.spec.whatwg.org/#concept-class
fn set_classes(main_thread: &mut MainThread<'_>, element: NodeRef, value: Option<usize>) {
    let classes = element
        .element_core()
        .expect("only an element has classes")
        .class_names();
    // SAFETY: Nothing borrows the element's classes across the change.
    unsafe { classes.clear(main_thread) };
    let Some(value) = value else {
        return;
    };
    // SAFETY: The caller borrows the value for the call.
    let value = unsafe { BorrowedString::from_raw(value) };
    let units = value.units();

    // OPTIMIZATION: Markup often gives an element an empty class attribute value, which has no classes, and needs
    //               neither splitting nor a look at the classes of the last values.
    let length = units.len();
    if length == 0 {
        return;
    }

    // OPTIMIZATION: A value kept in place is a few ASCII code units, and its own interned string, so a value kept in
    //               place without ASCII whitespace is the element's one class, and one of nothing but ASCII whitespace
    //               has no classes. Neither needs splitting nor a look at the classes of the last values.
    if is_short_raw(value.raw())
        && let Utf16StringUnits::Ascii(short_units) = units
    {
        if short_units.iter().all(|&unit| is_ascii_whitespace(unit)) {
            return;
        }
        if !short_units.iter().any(|&unit| is_ascii_whitespace(unit)) {
            // SAFETY: A short string is its own interned string, and owns no storage.
            let class = unsafe { ak::Utf16FlyString::from_raw_owned(value.raw()) };
            // SAFETY: The class is a live string.
            let filter_bit = unsafe { name_filter_bit(class.raw_identity()) };
            // SAFETY: Nothing borrows the element's classes across the change.
            unsafe { classes.append(class) };
            add_to_subtree_name_filter(element, filter_bit);
            return;
        }
    }

    // OPTIMIZATION: Markup gives many elements the same class attribute value, and so does cloning, so the elements
    //               with a value share its classes, and an element with a value that a live element has gets its
    //               classes and their filter bits without splitting the value, interning each class and hashing it.
    // SAFETY: Nothing borrows the element's classes across the change.
    if let Some(filter_bits) = unsafe { classes.share_classes_of_value(main_thread, value) } {
        add_to_subtree_name_filter(element, filter_bits);
        return;
    }

    let mut filter_bits = 0u64;
    let mut parsed_classes = SmallVec::<[ak::Utf16FlyString; 8]>::new();
    let append_class = |start: usize, end: usize| {
        let class = match units {
            _ if start == 0 && end == length => fly_string_of(value),
            Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) if units[start..end].is_ascii() => {
                // SAFETY: ASCII is UTF-8.
                ak::Utf16FlyString::from_utf8(unsafe { core::str::from_utf8_unchecked(&units[start..end]) })
            }
            Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                let code_units: Vec<u16> = units[start..end].iter().map(|&unit| u16::from(unit)).collect();
                ak::Utf16FlyString::from_utf16(&code_units)
            }
            Utf16StringUnits::Utf16(units) => ak::Utf16FlyString::from_utf16(&units[start..end]),
        };
        // SAFETY: The class is a live string.
        filter_bits |= unsafe { name_filter_bit(class.raw_identity()) };
        parsed_classes.push(class);
    };
    // OPTIMIZATION: Each storage is split in a loop of its own, rather than telling the storage apart for each code
    //               unit.
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            for_each_ascii_whitespace_separated_token(units, append_class);
        }
        Utf16StringUnits::Utf16(units) => for_each_ascii_whitespace_separated_token(units, append_class),
    }
    add_to_subtree_name_filter(element, filter_bits);
    if !parsed_classes.is_empty() {
        // SAFETY: Nothing borrows the element's classes across the change, and no list is of the value, see above.
        unsafe {
            classes.set_classes_of_value(
                main_thread,
                value.to_utf16_string(),
                parsed_classes.into_iter(),
                filter_bits,
            );
        }
    }
}

/// Calls `each` with the start and the end of each token of `units` that ASCII whitespace separates, in order.
/// https://infra.spec.whatwg.org/#split-on-ascii-whitespace
#[inline(always)]
fn for_each_ascii_whitespace_separated_token<T: Copy + Into<u32>>(units: &[T], mut each: impl FnMut(usize, usize)) {
    let mut index = 0;
    while index < units.len() {
        if is_ascii_whitespace(units[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < units.len() && !is_ascii_whitespace(units[index]) {
            index += 1;
        }
        each(start, index);
    }
}

/// The bit of the subtree name filters for the interned string whose raw word is `name`, as DOM::Element's
/// name_filter_bit() works it out.
#[inline(always)]
///
/// # Safety
///
/// `name` must be the raw word of a live string, which lives for the call.
pub(crate) unsafe fn name_filter_bit(name: usize) -> u64 {
    // SAFETY: Guaranteed by the caller.
    1 << (unsafe { string_hash(name) } % 64)
}

/// Adds `bits` to the subtree name filter of the element and of its inclusive ancestor elements, as DOM::Element's
/// add_to_subtree_name_filter() does.
pub(super) fn add_to_subtree_name_filter(element: NodeRef, bits: u64) {
    // NB: An element's filter holds those of its children, so the walk up ends at the first that has the bits.
    let mut current = Some(element);
    while let Some(node) = current {
        let Some(core) = node.element_core() else {
            break;
        };
        let filter = core.subtree_name_filter_cell();
        if filter.get() & bits == bits {
            break;
        }
        filter.set(filter.get() | bits);
        current = node.parent();
    }
}

/// Whether `element`, whose class has attribute change steps, has some in C++ beyond those of every element and every
/// HTML element for a change to its attribute named `name`: those of its C++ class, which overrides
/// attribute_changed(), for every attribute in a namespace and for those whose local names the class may act on.
#[inline(always)]
fn has_own_cxx_attribute_change_steps(element: NodeRef, name: &QualifiedNameImpl) -> bool {
    let class_id = element.class_id();
    if class_id.cxx_steps() & NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS == 0 {
        return false;
    }
    if name.namespace().is_some() {
        return true;
    }
    // OPTIMIZATION: A class that lists the local names its steps act on has the subtree name filter bits of those
    //               names, so a change to an attribute whose bit it lacks skips the steps of the class, which do
    //               nothing for it. Those of every element and every HTML element still run for it where they act on
    //               it.
    let mask = class_id.cxx_attribute_change_name_mask();
    if mask & name.local_name_filter_bit() == 0 {
        return false;
    }
    // OPTIMIZATION: No class lists the id or class attribute, which NodeClassSteps.cpp asserts, so a class that lists
    //               names, whose mask is not every bit, has no steps of its own for those, even where the bit of one
    //               of its names is that of id or class, as the bit of type is that of class.
    !(mask != u64::MAX && name.local_name_facts() & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0)
}

/// Whether the attribute change steps for a change to the attribute of an element whose name has the LOCAL_NAME_* facts
/// `name_facts`, in a namespace where `has_namespace` says so, which changes its value where `value_changed` says so,
/// do anything, which they do in C++: those of the element itself where `has_own_steps` says it has some, and those
/// that every element, and every HTML element where `is_html_element` says it is one, has for the names they act on.
#[inline(always)]
fn has_attribute_change_steps(
    has_own_steps: bool,
    is_html_element: bool,
    has_namespace: bool,
    name_facts: u16,
    value_changed: bool,
) -> bool {
    if has_own_steps {
        return true;
    }
    // NB: Every namespaced attribute's change runs in C++, which xml:lang's needs.
    if has_namespace {
        return true;
    }
    has_base_attribute_change_steps(name_facts, is_html_element, value_changed)
}

/// Whether the attribute change steps of every element, or of every HTML element where `is_html_element` says so, do
/// something for a change to an attribute without a namespace whose name has the LOCAL_NAME_* facts `name_facts`, which
/// changes its value where `value_changed` says so.
#[inline(always)]
fn has_base_attribute_change_steps(name_facts: u16, is_html_element: bool, value_changed: bool) -> bool {
    name_facts & LOCAL_NAME_HAS_BASE_STEPS != 0
        || (value_changed && name_facts & LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE != 0)
        || (is_html_element && name_facts & LOCAL_NAME_HAS_HTML_ELEMENT_STEPS != 0)
}

/// The index of the attribute the element has whose qualified name is `qualified_name`, or -1 for none, for the C++ of
/// "get an attribute by name".
///
/// # Safety
///
/// The element must be live, `qualified_name` the raw word of a live string, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_get_an_attribute_by_name(element: &NodeCell, qualified_name: usize) -> isize {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The string is live for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(qualified_name) };
    get_an_attribute_by_name(&mut main_thread, element, qualified_name).map_or(-1, |index| index as isize)
}

/// The index of the attribute the element has whose namespace and local name are `namespace_uri` (0 for null) and
/// `local_name`, or -1 for none, for the C++ of "get an attribute by namespace and local name".
///
/// # Safety
///
/// The element must be live, `namespace_uri` the raw word of a live interned string or 0, `local_name` that of a live
/// interned string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_get_an_attribute_by_namespace_and_local_name(
    element: &NodeCell,
    namespace_uri: usize,
    local_name: usize,
) -> isize {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The strings are live for the call.
    let (namespace_uri, local_name) = unsafe {
        (
            (namespace_uri != 0).then(|| BorrowedString::from_raw(namespace_uri)),
            BorrowedString::from_raw(local_name),
        )
    };
    get_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_uri, local_name)
        .map_or(-1, |index| index as isize)
}

/// Steps 2 and 4 to 7 of setAttribute(qualifiedName, value), with the verified value. The caller runs steps 1 and 3
/// before.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
pub(super) fn set_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    qualified_name: BorrowedString,
    verified_value: ak::Utf16String,
) {
    // 2. If this is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII lowercase.
    let qualified_name = LookupName::new(qualified_name, lowercases_qualified_names(element));

    // 4. Let attribute be the first attribute in this's attribute list whose qualified name is qualifiedName, and
    //    null otherwise.
    let attribute = find_by_qualified_name(main_thread, element, qualified_name);

    // 5. If attribute is non-null, then change attribute to verifiedValue and return.
    if let Some(index) = attribute {
        change_an_attribute(main_thread, element, index, verified_value);
        return;
    }

    // 6. Set attribute to the result of creating an attribute given this's node document, qualifiedName, null, null,
    //    and verifiedValue.
    // 7. Append attribute to this.
    append_an_attribute_with_interned_name(
        main_thread,
        element,
        &qualified_name.intern(),
        None,
        None,
        verified_value,
    );
}

/// `qualified_name` in ASCII lowercase where the element is in the HTML namespace and its node document is an HTML
/// document, as step 2 of setAttribute(qualifiedName, value) sets it.
/// https://dom.spec.whatwg.org/#dom-element-setattribute
pub(super) fn qualified_name_to_set(element: NodeRef, qualified_name: &ak::Utf16String) -> ak::Utf16String {
    if !lowercases_qualified_names(element) {
        return qualified_name.clone();
    }
    qualified_name.to_ascii_lowercase()
}

/// "Set an attribute value". `local_name` is the raw word of a live interned string, `prefix` and `namespace_uri` those
/// of live interned strings or 0.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
pub(crate) fn set_an_attribute_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    local_name: usize,
    value: ak::Utf16String,
    prefix: usize,
    namespace_uri: usize,
) {
    // SAFETY: The caller lends the strings for the call.
    let (namespace_string, local_name_string) = unsafe {
        (
            (namespace_uri != 0).then(|| BorrowedString::from_raw(namespace_uri)),
            BorrowedString::from_raw(local_name),
        )
    };

    // 1. Let attribute be the result of getting an attribute given namespace, localName, and element.
    let attribute =
        get_an_attribute_by_namespace_and_local_name(main_thread, element, namespace_string, local_name_string);

    // 2. If attribute is null, create an attribute whose namespace is namespace, namespace prefix is prefix, local
    //    name is localName, value is value, and node document is element's node document, then append this attribute
    //    to element, and then return.
    let Some(index) = attribute else {
        // SAFETY: As above, the caller lends the prefix for the call.
        let prefix = (prefix != 0).then(|| unsafe { BorrowedString::from_raw(prefix) });
        append_an_attribute_with_interned_name(
            main_thread,
            element,
            &fly_string_of(local_name_string),
            prefix.map(fly_string_of).as_ref(),
            namespace_string.map(fly_string_of).as_ref(),
            value,
        );
        return;
    };

    // 3. Change attribute to value.
    change_an_attribute(main_thread, element, index, value);
}

/// "Set an attribute value", with the value, whose reference passes to the call.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
///
/// # Safety
///
/// The element must be live, `local_name` the raw word of a live interned string, `prefix` and `namespace_uri` those of
/// live interned strings or 0, `value` a reference to a string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_an_attribute_value(
    element: &NodeCell,
    local_name: usize,
    value: usize,
    prefix: usize,
    namespace_uri: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The caller passes its reference to the value.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    set_an_attribute_value(&mut main_thread, element, local_name, value, prefix, namespace_uri);
}

/// "Remove an attribute by name", answering whether there was an attribute to remove.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
pub(crate) fn remove_an_attribute_by_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    qualified_name: BorrowedString,
) -> bool {
    // 1. Let attr be the result of getting an attribute given qualifiedName and element.
    let attribute = get_an_attribute_by_name(main_thread, element, qualified_name);

    // 2. If attr is non-null, then remove attr.
    if let Some(index) = attribute {
        remove_an_attribute(main_thread, element, index);
    }

    // 3. Return attr.
    attribute.is_some()
}

/// "Remove an attribute by name", answering whether there was an attribute to remove.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
///
/// # Safety
///
/// The element must be live, `qualified_name` the raw word of a live string, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_an_attribute_by_name(element: &NodeCell, qualified_name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The string is live for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(qualified_name) };
    remove_an_attribute_by_name(&mut main_thread, element, qualified_name)
}

/// "Remove an attribute by namespace and local name", answering whether there was an attribute to remove. The namespace
/// and the local name are interned strings.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
pub(crate) fn remove_an_attribute_by_namespace_and_local_name(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    namespace_uri: Option<BorrowedString>,
    local_name: BorrowedString,
) -> bool {
    // 1. Let attr be the result of getting an attribute given namespace, localName, and element.
    let attribute = get_an_attribute_by_namespace_and_local_name(main_thread, element, namespace_uri, local_name);

    // 2. If attr is non-null, then remove attr.
    if let Some(index) = attribute {
        remove_an_attribute(main_thread, element, index);
    }

    // 3. Return attr.
    attribute.is_some()
}

/// "Remove an attribute by namespace and local name", answering whether there was an attribute to remove.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-namespace
///
/// # Safety
///
/// The element must be live, `namespace_uri` the raw word of a live interned string or 0, `local_name` that of a live
/// interned string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_remove_an_attribute_by_namespace_and_local_name(
    element: &NodeCell,
    namespace_uri: usize,
    local_name: usize,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The strings are live for the call.
    let (namespace_uri, local_name) = unsafe {
        (
            (namespace_uri != 0).then(|| BorrowedString::from_raw(namespace_uri)),
            BorrowedString::from_raw(local_name),
        )
    };
    remove_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_uri, local_name)
}

/// Steps 2 to 6 of toggleAttribute(qualifiedName, force). The caller runs step 1 before.
/// https://dom.spec.whatwg.org/#dom-element-toggleattribute
pub(super) fn toggle_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    qualified_name: BorrowedString,
    force: Option<bool>,
) -> bool {
    // 2. If this is in the HTML namespace and its node document is an HTML document, then set qualifiedName to
    //    qualifiedName in ASCII lowercase.
    let qualified_name = LookupName::new(qualified_name, lowercases_qualified_names(element));

    // 3. Let attribute be the first attribute in this's attribute list whose qualified name is qualifiedName, and
    //    null otherwise.
    let attribute = find_by_qualified_name(main_thread, element, qualified_name);

    // 4. If attribute is null:
    let Some(index) = attribute else {
        // 1. If force is not given or is true, then append the result of creating an attribute given this's node
        //    document and qualifiedName to this, and then return true.
        if force != Some(false) {
            append_an_attribute_with_interned_name(
                main_thread,
                element,
                &qualified_name.intern(),
                None,
                None,
                ak::Utf16String::default(),
            );
            return true;
        }

        // 2. Return false.
        return false;
    };

    // 5. If force is not given or is false, remove an attribute given qualifiedName and this, and then return false.
    if force != Some(true) {
        remove_an_attribute(main_thread, element, index);
        return false;
    }

    // 6. Return true.
    true
}

/// "Append an attribute" for an attribute named `name`, whose value is the string `value` gives a reference to, which
/// passes to the call, and `element`, for the C++ that creates elements with attributes.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
///
/// # Safety
///
/// The element must be live, `name` the parts of a live qualified name, `value` a reference to a string, and the call
/// must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_append_an_attribute(
    element: &NodeCell,
    name: NonNull<QualifiedNameImpl>,
    value: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The caller passes its reference to the value.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    // NB: The name is held for the steps, which can run script that drops the caller's.
    // SAFETY: The caller keeps the name's parts alive for the call.
    let name = hold_qualified_name(unsafe { name.as_ref() });
    append_an_attribute_named(&mut main_thread, element, name, value);
    release_qualified_name(&mut main_thread, name);
}

#[derive(Clone, Copy)]
enum SharedAttributeSteps {
    None,
    SetInputType(u8),
    RunLast,
}

impl SharedAttributeSteps {
    /// An attribute change step can read earlier attributes. Once the list supplies their IDs and
    /// classes, only the last attribute may have steps left, as only it sees the complete list.
    fn for_copy(source: &ElementCore, copy: NodeRef) -> Option<Self> {
        let (last, preceding) = source.attributes().split_last()?;
        let steps = copy.class_id().steps();
        let needs_steps = |attribute: &Attribute| needs_steps_after_adoption(steps, attribute.name().parts());
        if preceding.iter().any(needs_steps) {
            return None;
        }
        Some(Self::for_last_attribute(copy, source, needs_steps(last)))
    }

    // A new input that has only seen its ID and classes starts in the same state as one
    // made by the fragment parser. Neither its checkedness nor its value has changed yet.
    fn for_last_attribute(element: NodeRef, source: &ElementCore, needs_steps: bool) -> Self {
        if !needs_steps {
            Self::None
        } else if element.class_id() == NodeClassId::HTMLInputElement
            && let Some(state) = input_attributes::repeated_type_attribute(source)
        {
            Self::SetInputType(state)
        } else {
            Self::RunLast
        }
    }

    /// The new element has no parent or children and the caller keeps the list alive across the steps.
    fn adopt(self, main_thread: &mut MainThread<'_>, element: NodeRef, list: &SharedElementData, filter_bits: u64) {
        let core = element.element_core().expect("only an element has attributes");
        core.data().adopt(list);
        core.subtree_name_filter_cell().set(filter_bits);
        match self {
            Self::None => {}
            Self::SetInputType(state) => core.set_class_state(state),
            Self::RunLast => {
                // The reference we hold to the list keeps both the name and the value alive,
                // even if the steps change the element's attributes.
                let last = core.attributes().last().expect("only a nonempty run is shared");
                handle_attribute_changes_of(
                    main_thread,
                    element,
                    NonNull::from(last.name().parts()),
                    None,
                    Some(last.value().raw()),
                    ChangedElement::NewWithCompleteList,
                );
            }
        }
    }
}

/// A shared attribute list for one tag in one scanned fragment. The parser holds a reference until it finishes
/// building the fragment, even if a different list takes this one's place in the document's cache.
pub(crate) struct RepeatedAttributes {
    start: u32,
    class: NodeClassId,
    steps: SharedAttributeSteps,
    list: SharedElementData,
    filter_bits: u64,
}

impl RepeatedAttributes {
    /// Gives a new element the list for the nonempty run at `start` on the same tape, if it is the one we kept.
    /// The new element has the same steps as the one that shared the list. At most the
    /// last attribute needs them, with the whole list visible to it. For an input whose
    /// only step sets its type, the list supplies the state too.
    pub(crate) fn try_adopt(&self, main_thread: &mut MainThread<'_>, element: NodeRef, start: u32) -> bool {
        if self.start != start || self.class != element.class_id() || !adoption_is_unobserved(element) {
            return false;
        }
        self.steps.adopt(main_thread, element, &self.list, self.filter_bits);
        true
    }

    pub(crate) fn release(self, main_thread: &mut MainThread<'_>) {
        self.list.release(main_thread);
    }
}

/// One attribute of a start tag. The parser holds the qualified name while the
/// attribute change steps run, even if they remove it from the element.
pub(crate) struct ParserAttribute {
    pub(crate) name: NonNull<QualifiedNameImpl>,
    pub(crate) value: ak::Utf16String,
}

impl SharedElementData {
    fn holds(&self, attributes: &[ParserAttribute]) -> bool {
        self.attributes().len() == attributes.len()
            && self.attributes().iter().zip(attributes).all(|(held, attribute)| {
                NonNull::from(held.name().parts()) == attribute.name
                    // SAFETY: Both strings are live for the comparison.
                    && unsafe { super::strings::raw_strings_equal(held.value().raw(), attribute.value.raw_identity()) }
            })
    }
}

/// The common Element and HTMLElement steps only read the attribute being
/// appended on a new, disconnected element. SVG shapes also run their own
/// steps, but have no instances or presentation style to update yet. Their
/// geometry is read from the finished list.
fn parser_needs_partial_attribute_list(class: NodeClassId) -> bool {
    class.steps() & NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS != 0
        && !class.is_a(NodeClassId::SVGGeometryElement)
}

/// Whether the HTML parser can install the whole list before running the steps.
pub(crate) fn can_batch_parser_attributes(element: NodeRef) -> bool {
    !parser_needs_partial_attribute_list(element.class_id()) && adoption_is_unobserved(element)
}

/// Install the initial attributes, sharing the list with other elements of the document when possible.
/// The caller updates any versions that can already have readers.
///
/// The fragment parser also passes the index of the first attribute on the scanner's tape
/// and a slot for a repeated run of attributes of this tag.
/// https://dom.spec.whatwg.org/#concept-element-attributes-append
///
/// # Safety
///
/// The element must be disconnected, without a parent, children, attribute storage or style node and not
/// custom. The caller must hold each qualified name for the call and no script may run during it.
/// `shared_lists` must be null or the cache of the element's document. No one else may borrow it.
pub(crate) unsafe fn append_initial_attributes(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attributes: &[ParserAttribute],
    shared_lists: *mut core::ffi::c_void,
    repeated_run: Option<(u32, &mut Option<RepeatedAttributes>)>,
) {
    let count = attributes.len();
    let core = element.element_core().expect("only an element has attributes");
    // OPTIMIZATION: Markup gives many elements the same attributes, such as the elements at the same place in each
    //               item of a list. Those elements hold one attribute list between them, which also holds the ID and
    //               the classes that the values give them, so only the first of them makes a list, interns an ID and
    //               splits a class value.
    // NB: The lists are borrowed for each look at them alone, and never across the attribute change steps.
    let shared_lists = shared_lists.cast::<SharedElementDataCache>();
    // A new, disconnected element has no style node or children. The steps common to
    // all elements and HTML elements read only the attribute being appended, so it
    // doesn't matter if the rest of the list is visible to them.
    let class_steps = element.class_id().steps();
    // A list item has no list to renumber yet, nor an option group a select to notify.
    let class_has_steps = class_steps & NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS != 0;
    let unobserved = adoption_is_unobserved(element);
    let (mut skip, initial_type) =
        if unobserved && class_has_steps && class_steps & NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS == 0 {
            // SAFETY: Guaranteed by the caller.
            unsafe { leading_attributes_without_steps(element, attributes) }
        } else {
            (0, None)
        };
    if let Some(state) = initial_type {
        core.set_class_state(state);
    }
    if !unobserved || (count - skip > 1 && parser_needs_partial_attribute_list(element.class_id())) {
        // Earlier steps can observe a partial list. Append one attribute at a time.
        core.data().reserve(count);
        for (index, attribute) in attributes.iter().enumerate() {
            append_an_attribute_to_new_element(main_thread, element, attribute, index < skip);
        }
        return;
    }
    let key = if shared_lists.is_null() {
        0
    } else {
        shared_element_data_key(attributes)
    };
    let adopted = (key != 0)
        .then(|| {
            // SAFETY: Guaranteed by the caller.
            let (shared, filter_bits, names_need_no_changes) = unsafe { (*shared_lists).find(key, attributes) }?;
            core.data().adopt(shared);
            Some((filter_bits, names_need_no_changes))
        })
        .flatten();
    let names_need_no_changes = adopted.map(|(_, no_changes)| no_changes).unwrap_or_else(|| {
        attributes.iter().all(|attribute| {
            // SAFETY: The caller holds a reference to the name's parts.
            name_needs_no_attribute_changes_on_adoption(unsafe { attribute.name.as_ref() })
        })
    });
    if !class_has_steps && names_need_no_changes {
        skip = count;
    }

    if let Some((filter_bits, _)) = adopted {
        core.subtree_name_filter_cell().set(filter_bits);
        // OPTIMIZATION: Reuse the list for repeated runs. We can either set the initial input
        //               type or run the last attribute's steps, but cannot replay both.
        if let Some((start, repeated)) = repeated_run
            && repeated.is_none()
            && (skip == count || (initial_type.is_none() && count - skip == 1))
        {
            *repeated = core.data().share().map(|list| RepeatedAttributes {
                start,
                class: element.class_id(),
                steps: match initial_type {
                    Some(state) => SharedAttributeSteps::SetInputType(state),
                    None => SharedAttributeSteps::for_last_attribute(element, core, skip < count),
                },
                list,
                filter_bits,
            });
        }
    } else {
        // Install all the attributes, the ID and the parsed classes before running any
        // remaining steps. Use the original names and values for those steps in case
        // they change the element's attributes.
        core.data().reserve(count);
        for attribute in attributes {
            append_an_attribute_to_new_element(main_thread, element, attribute, true);
        }
    }

    for attribute in &attributes[skip..] {
        handle_attribute_changes_of(
            main_thread,
            element,
            attribute.name,
            None,
            Some(attribute.value.raw_identity()),
            ChangedElement::NewWithCompleteList,
        );
    }
    if adopted.is_some() {
        return;
    }

    if key != 0 {
        // SAFETY: A nonzero key means we have a cache. The caller guarantees exclusive access.
        unsafe { &mut *shared_lists }.remember(main_thread, key, core, attributes, names_need_no_changes);
    }
}

/// The attribute change steps of a class can read the other attributes, as an input's type
/// change steps read its value. Such an element can still adopt a complete list if only
/// the last attribute has steps to run. The list already supplies the ID and classes.
/// The fragment parser leaves an input's value and checked attributes to its reset algorithm.
/// A type attribute after them still sees them when it runs its steps. Before them the
/// type change only sets the state, which we can supply alongside the prefix length.
///
/// # Safety
///
/// The parts of each qualified name must be live. The caller has checked that the
/// class has no steps for id or class in no namespace.
unsafe fn leading_attributes_without_steps(element: NodeRef, attributes: &[ParserAttribute]) -> (usize, Option<u8>) {
    let mut initial_type = None;
    let mut saw_value_or_checked = false;
    let count = attributes
        .iter()
        .take_while(|attribute| {
            // SAFETY: Guaranteed by the caller.
            let name = unsafe { attribute.name.as_ref() };
            if name.namespace().is_some() {
                return false;
            }
            if name.local_name_facts() & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0 {
                return true;
            }
            if element.class_id() != NodeClassId::HTMLInputElement || has_own_cxx_attribute_change_steps(element, name)
            {
                return false;
            }
            let Utf16StringUnits::Ascii(local) = name.local_name().units() else {
                return false;
            };
            if !saw_value_or_checked && local == b"type" {
                initial_type = input_attributes::initial_parser_type(element, attribute.value.as_units());
                return initial_type.is_some();
            }
            saw_value_or_checked = true;
            input_attributes::waits_for_parser_reset(element, local)
                && name_needs_no_attribute_changes_on_adoption(name)
        })
        .count();
    (count, initial_type)
}

/// Check the steps of the element class as well as those for the attribute name.
/// A detached list item has no list to renumber and an option group no select to notify.
fn needs_steps_after_adoption(class_steps: u16, name: &QualifiedNameImpl) -> bool {
    if name.local_name_facts() & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0 {
        class_steps & NODE_CLASS_HAS_ID_OR_CLASS_CHANGE_STEPS != 0
    } else {
        class_steps & NODE_CLASS_HAS_PARENTLESS_ATTRIBUTE_CHANGE_STEPS != 0
            || !name_needs_no_attribute_changes_on_adoption(name)
    }
}

/// Whether handle_attribute_changes_of() does nothing for an attribute named `name` that an element gets as it adopts a
/// shared list, where adoption_is_unobserved() holds for the element. See there for why.
#[inline(always)]
fn name_needs_no_attribute_changes_on_adoption(name: &QualifiedNameImpl) -> bool {
    let facts = name.local_name_facts();
    name.namespace().is_none()
        && facts & (LOCAL_NAME_IS_SLOT | LOCAL_NAME_IS_NAME) == 0
        && (facts & (LOCAL_NAME_IS_ID | LOCAL_NAME_IS_CLASS) != 0
            || facts
                & (LOCAL_NAME_HAS_BASE_STEPS
                    | LOCAL_NAME_HAS_BASE_STEPS_FOR_NEW_VALUE
                    | LOCAL_NAME_HAS_HTML_ELEMENT_STEPS)
                == 0)
}

/// Whether adopting an attribute list is unobserved, for an attribute for which neither
/// the element class nor the attribute name requires change steps.
/// NB: These are all the things that handle_attribute_changes_of() does, and why each does nothing here:
///     - The editing history hears of the change through the attribute_changed hook, only in a document that has one,
///       which this checks for.
///     - A mutation listener hears of every change in the document. An observer must be registered on the
///       element or one of its ancestors, which this checks for.
///     - The custom element reaction is enqueued only for a custom element, which this checks for.
///     - The style engine hears of the change only for ChangedElement::Any.
///     - The complete list already supplies the element's ID and classes.
///     - The caller rules out the C++ steps of the class. The id and class attributes run the core steps alone, which do
///       nothing more where no DOMTokenList reflects the classes, which this checks for. Every other name has no
///       namespace, so the steps of every element and every HTML element act on it only where its facts say so,
///       which name_needs_no_attribute_changes_on_adoption() rules out.
///     - The hook that runs those C++ steps is called only where one of the above has it run something.
///     - The caller rules out the Rust steps of the class. This checks for form-associated custom elements.
///     - The DOMTokenLists of reflected IDL attributes follow the change only for an element that has some, which this
///       checks for.
///     - So do the objects of the reflecting IDL attributes of SVG.
///     - The steps of slots and slottables act only on the slot and name attributes, which
///       name_needs_no_attribute_changes_on_adoption() rules out.
///     - Collections and the DOM tree version hear of the change only for ChangedElement::Any.
#[inline(always)]
fn adoption_is_unobserved(element: NodeRef) -> bool {
    let core = element.element_core().expect("only an element has attributes");
    element.document_core().flags() & (DOCUMENT_HAS_EDITING_HISTORY | DOCUMENT_HAS_MUTATION_LISTENER) == 0
        && !super::mutation_observers::has_observed_inclusive_ancestor(element)
        && core.flags() & (ELEMENT_IS_CUSTOM | ELEMENT_IS_FORM_ASSOCIATED_CUSTOM) == 0
        && core.extra_flags()
            & (ELEMENT_EXTRA_HAS_CLASS_LIST
                | ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS
                | ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS)
            == 0
}

/// Create the cache of initial attribute lists shared by elements of a document.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_shared_element_data_cache_create() -> *mut core::ffi::c_void {
    Box::into_raw(Box::new(SharedElementDataCache::new())).cast()
}

/// Drops the lists that rust_dom_shared_element_data_cache_create() made. The elements that share one of them keep it.
///
/// # Safety
///
/// `shared_lists` must be lists that rust_dom_shared_element_data_cache_create() made, which are not used again, and
/// the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_shared_element_data_cache_destroy(shared_lists: *mut core::ffi::c_void) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let SharedElementDataCache { entries } = *unsafe { Box::from_raw(shared_lists.cast::<SharedElementDataCache>()) };
    for entry in entries {
        if let Some(list) = entry.list {
            list.release(&mut main_thread);
        }
    }
}

/// Shared initial attribute lists, indexed by a hash of the names and values of their attributes.
struct SharedElementDataCache {
    entries: [SharedElementDataEntry; SHARED_ELEMENT_DATA_COUNT],
}

/// The number of attribute lists that are kept for new elements to share.
const SHARED_ELEMENT_DATA_COUNT: usize = 64;

// NB: The entry of a key is picked by the top bits of the key, see SharedElementDataCache::entry_index().
const _: () = assert!(SHARED_ELEMENT_DATA_COUNT.is_power_of_two() && SHARED_ELEMENT_DATA_COUNT > 1);

/// The number of attributes of the longest list that is kept, so that the kept lists hold on to little.
const MAX_SHARED_ATTRIBUTE_COUNT: usize = 8;

/// The number of code units of the longest value of a list that is kept, so that the kept lists hold on to little.
const MAX_SHARED_VALUE_LENGTH: usize = 256;

struct SharedElementDataEntry {
    /// The key of the attributes of the list, or without a list, of the attributes that an element last had here, or 0
    /// for none.
    key: u64,
    /// The key of other attributes that an element had here since an element last shared the list, or 0 for none.
    /// Attributes that come twice before the list is shared again take its place, so that the lists of markup that a
    /// page no longer makes give way to the lists of the markup it makes now.
    challenger: Cell<u64>,
    /// The list of an element with those attributes, once a second element came with them: the attributes of most
    /// elements are theirs alone, and a list that an element shares is copied as the element changes its attributes.
    list: Option<SharedElementData>,
    /// The subtree name filter bits of the list's attribute names and classes.
    filter_bits: u64,
    /// Whether name_needs_no_attribute_changes_on_adoption() holds for every name of the list's attributes.
    names_need_no_changes: bool,
}

impl SharedElementDataCache {
    const fn new() -> Self {
        Self {
            entries: [const {
                SharedElementDataEntry {
                    key: 0,
                    challenger: Cell::new(0),
                    list: None,
                    filter_bits: 0,
                    names_need_no_changes: false,
                }
            }; SHARED_ELEMENT_DATA_COUNT],
        }
    }

    /// The index of the entry for the attributes whose key is `key`.
    ///
    /// NB: The top bits of a key depend on every name and value that went into it, and its lowest bit is always set,
    ///     see shared_element_data_key(), so the top bits pick the entry: the low ones would pick an odd entry alone.
    #[inline(always)]
    const fn entry_index(key: u64) -> usize {
        (key >> (u64::BITS - SHARED_ELEMENT_DATA_COUNT.trailing_zeros())) as usize
    }

    /// The kept list with exactly these attributes, its filter bits, and whether every
    /// name passes name_needs_no_attribute_changes_on_adoption().
    #[inline(always)]
    fn find(&self, key: u64, attributes: &[ParserAttribute]) -> Option<(&SharedElementData, u64, bool)> {
        let entry = &self.entries[Self::entry_index(key)];
        if entry.key != key {
            return None;
        }
        let list = entry.list.as_ref()?;
        if !list.holds(attributes) {
            return None;
        }
        entry.challenger.set(0);
        Some((list, entry.filter_bits, entry.names_need_no_changes))
    }

    /// Cache repeated lists only if they still match after the attribute change steps.
    fn remember(
        &mut self,
        main_thread: &mut MainThread<'_>,
        key: u64,
        core: &ElementCore,
        attributes: &[ParserAttribute],
        names_need_no_changes: bool,
    ) {
        if !self.saw(key) {
            return;
        }
        let Some(shared) = core.data().share() else {
            return;
        };
        // NB: Adopting the list also adopts its inline declarations. See DOM::Element::attribute_changed().
        if !shared.holds(attributes) || !shared.inline_declarations_can_be_adopted() {
            shared.release(main_thread);
            return;
        }
        // Extra bits from any children can only give false positives.
        if let Some(replaced) = self.keep(key, shared, core.subtree_name_filter(), names_need_no_changes) {
            replaced.release(main_thread);
        }
    }

    /// Notes that an element came with the attributes whose key is `key`, and answers whether one came with them just
    /// before, so that its list is worth keeping.
    #[inline(always)]
    fn saw(&mut self, key: u64) -> bool {
        if key == 0 {
            return false;
        }
        let entry = &mut self.entries[Self::entry_index(key)];
        if entry.key == key {
            return true;
        }
        // NB: An entry without a list is one whose key was seen once. A list that is kept here stays until other
        //     attributes come twice with no element that shares it between, see keep().
        if entry.list.is_none() {
            entry.key = key;
            return false;
        }
        entry.challenger.replace(key) == key
    }

    /// Keeps `list` for the attributes whose key is `key`, and gives back the list it takes the place of.
    fn keep(
        &mut self,
        key: u64,
        list: SharedElementData,
        filter_bits: u64,
        names_need_no_changes: bool,
    ) -> Option<SharedElementData> {
        let entry = &mut self.entries[Self::entry_index(key)];
        entry.key = key;
        entry.challenger.set(0);
        entry.filter_bits = filter_bits;
        entry.names_need_no_changes = names_need_no_changes;
        entry.list.replace(list)
    }
}

/// A hash of the names and values, or 0 for attributes whose list is not kept. A value hashes
/// by its code units, as each parse makes a string of its own for a value that is not kept in place.
#[inline(always)]
fn shared_element_data_key(attributes: &[ParserAttribute]) -> u64 {
    if attributes.is_empty() || attributes.len() > MAX_SHARED_ATTRIBUTE_COUNT {
        return 0;
    }
    let mut hash = attributes.len() as u64;
    for attribute in attributes {
        hash = mix_into_key(hash, attribute.name.as_ptr() as u64);
        let value = attribute.value.raw_identity();
        let value_hash = match is_short_raw(value) {
            true => value as u64,
            false => {
                let units = attribute.value.as_units();
                if units.len() > MAX_SHARED_VALUE_LENGTH {
                    return 0;
                }
                units_key_hash(units)
            }
        };
        hash = mix_into_key(hash, value_hash);
    }
    hash | 1
}

#[inline(always)]
fn mix_into_key(hash: u64, word: u64) -> u64 {
    (hash.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95)
}

/// A hash of the code units `units` for shared_element_data_key(). The same code units in another storage can hash
/// differently, which only keeps an element from sharing a list.
// OPTIMIZATION: The code units are hashed a word at a time. Most values that are not kept in place are hashed once, as
//               a value such as an identifier never repeats, so no hash is kept with the string.
#[inline(always)]
fn units_key_hash(units: Utf16StringUnits<'_>) -> u64 {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            let (words, rest) = units.as_chunks::<8>();
            let hash = words.iter().fold(units.len() as u64, |hash, word| {
                mix_into_key(hash, u64::from_le_bytes(*word))
            });
            // The tail of a long string fits in its last word. Leave out the bytes
            // we already hashed, including all eight when the length is a multiple of eight.
            let rest = if let Some(word) = units.last_chunk() {
                let shift = (8 - rest.len()) * 8;
                u64::from_le_bytes(*word).checked_shr(shift as u32).unwrap_or(0)
            } else {
                rest.iter()
                    .enumerate()
                    .fold(0u64, |word, (index, &unit)| word | u64::from(unit) << (8 * index))
            };
            mix_into_key(hash, rest)
        }
        Utf16StringUnits::Utf16(units) => {
            let (words, rest) = units.as_chunks::<4>();
            let hash = words.iter().fold(units.len() as u64, |hash, word| {
                let word = word
                    .iter()
                    .enumerate()
                    .fold(0u64, |word, (index, &unit)| word | u64::from(unit) << (16 * index));
                mix_into_key(hash, word)
            });
            let rest = rest
                .iter()
                .enumerate()
                .fold(0u64, |word, (index, &unit)| word | u64::from(unit) << (16 * index));
            mix_into_key(hash, rest)
        }
    }
}

/// Makes `declarations`, a block whose ownership passes to the call, or null, the declarations of `element`'s style
/// attribute, which its data keeps, and drops those it had. `are_shareable` says whether every element of the
/// element's node document whose style attribute has the value the element's has gets the same block from it.
///
/// # Safety
///
/// The element must be live, `declarations` null or a block that nothing else owns, nothing may borrow the declarations
/// the element had, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_set_inline_declarations(
    element: &NodeCell,
    declarations: *mut DeclarationBlock,
    are_shareable: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    let data = element
        .element_core()
        .expect("only an element has a style attribute")
        .data();
    // SAFETY: Guaranteed by the caller.
    unsafe { data.set_inline_declarations(declarations, are_shareable) };
}

/// Takes the declarations of `element`'s style attribute out of its data, and gives them back, whose ownership passes
/// to the caller, or null where it has none. Elements that share the data keep theirs.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_take_inline_declarations(element: &NodeCell) -> *mut DeclarationBlock {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    element
        .element_core()
        .expect("only an element has a style attribute")
        .data()
        .take_inline_declarations()
}

/// Replaces what the declarations of `element`'s style attribute hold with what `source` holds, where the element has
/// declarations. Elements that share the element's data keep theirs.
///
/// # Safety
///
/// The element must be live, nothing may borrow its declarations, `source` must be a live block that is not the
/// element's, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_replace_inline_declarations(element: &NodeCell, source: &DeclarationBlock) {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    let data = element
        .element_core()
        .expect("only an element has a style attribute")
        .data();
    // SAFETY: Guaranteed by the caller.
    unsafe { data.replace_inline_declarations(source) };
}

/// Sets the value of `element`'s attribute without a namespace whose local name is `local_name`, an interned string,
/// to the string `value` gives a reference to, which passes to the call, appending the attribute where the element has
/// none, without handling the change. C++ writes the declarations of an element's inline style to its style attribute
/// this way, and tells the style engine of it itself.
///
/// # Safety
///
/// The element must be live, `local_name` the raw word of a live interned string, `value` a reference to a string, and
/// the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_write_attribute_value_without_change_steps(
    element: &NodeCell,
    local_name: usize,
    value: usize,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The caller passes its reference to the value.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    let core = element.element_core().expect("only an element has attributes");
    let index = core.attributes().iter().position(|attribute| {
        let name = attribute.name();
        name.namespace().is_none() && name.local_name().raw_identity() == local_name
    });
    match index {
        // SAFETY: Nothing borrows the attribute's value.
        Some(index) => drop(unsafe { core.data().replace_value(index, value) }),
        None => {
            // SAFETY: The caller lends the local name for the call.
            let name = unsafe { qualified_name::ensure(&mut main_thread, local_name, 0, 0) };
            append_to_attribute_list(element, name, value);
        }
    }
}

// NB: The functions below are entry points for libweb_bindings_rust, which links libweb_rust and calls them as Rust
//     functions rather than through C++.

/// The local name of the element.
pub fn element_local_name(cx: impl OnMainThread, element: &NodeCell) -> ak::Utf16FlyString {
    let (_, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    element
        .element_core()
        .expect("the node is an element")
        .qualified_name()
        .local_name()
        .to_fly_string()
}

/// The value of the element's attribute whose namespace and local name are `namespace_uri` and `local_name`, or none
/// where it has no such attribute.
/// https://dom.spec.whatwg.org/#dom-element-getattributens
///
/// # Safety
///
/// The element must be live.
pub unsafe fn element_get_attribute_ns(
    cx: impl OnMainThread,
    element: &NodeCell,
    namespace_uri: Option<&ak::Utf16FlyString>,
    local_name: &ak::Utf16FlyString,
) -> Option<ak::Utf16String> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    let (namespace_uri, local_name) = (namespace_uri.map(BorrowedString::of), BorrowedString::of(local_name));
    // 1. Let attr be the result of getting an attribute given namespace, localName, and this.
    // 2. If attr is null, return null.
    let index = get_an_attribute_by_namespace_and_local_name(&mut main_thread, element, namespace_uri, local_name)?;
    // 3. Return attr's value.
    Some(attribute_value_at(element, index))
}

/// The value of the element's attribute whose qualified name is `qualified_name`, or none where it has no such
/// attribute.
/// https://dom.spec.whatwg.org/#dom-element-getattribute
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub unsafe fn element_get_attribute(element: &NodeCell, qualified_name: &ak::Utf16String) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller, who lends the string for the call.
    unsafe { element_get_attribute_by_raw_name(element, qualified_name.raw_identity()) }
}

/// The value of the element's attribute whose qualified name is the fly string `qualified_name`, as
/// element_get_attribute() gives it.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub unsafe fn element_get_attribute_by_fly_name(
    element: &NodeCell,
    qualified_name: &ak::Utf16FlyString,
) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller, who lends the string for the call.
    unsafe { element_get_attribute_by_raw_name(element, qualified_name.raw_identity()) }
}

unsafe fn element_get_attribute_by_raw_name(element: &NodeCell, qualified_name: usize) -> Option<ak::Utf16String> {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: The caller lends the string for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(qualified_name) };
    // 1. Let attr be the result of getting an attribute given qualifiedName and this.
    // 2. If attr is null, return null.
    let index = get_an_attribute_by_name(&mut main_thread, element, qualified_name)?;
    // 3. Return attr's value.
    Some(attribute_value_at(element, index))
}

/// The value of the attribute at `index` in the element's attribute list.
#[inline(always)]
pub(crate) fn attribute_value_at(element: NodeRef, index: usize) -> ak::Utf16String {
    element
        .element_core()
        .expect("only an element has attributes")
        .attributes()[index]
        .value()
        .to_utf16_string()
}

/// "Set an attribute value" with the element, `local_name` and `value`, and a null prefix and namespace.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub unsafe fn element_set_attribute_value(element: &NodeCell, local_name: &ak::Utf16FlyString, value: ak::Utf16String) {
    // SAFETY: Guaranteed by the caller, who lends the local name for the call and passes the value.
    unsafe { rust_dom_set_an_attribute_value(element, local_name.raw_identity(), value.into_raw(), 0, 0) }
}

/// "Set an attribute value" with the element, `local_name`, `value`, `prefix` and `namespace_uri`.
/// https://dom.spec.whatwg.org/#concept-element-attributes-set-value
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub unsafe fn element_set_attribute_value_ns(
    element: &NodeCell,
    local_name: &ak::Utf16FlyString,
    value: ak::Utf16String,
    prefix: &ak::Utf16FlyString,
    namespace_uri: &ak::Utf16FlyString,
) {
    // SAFETY: Guaranteed by the caller, who lends the names for the call and passes the value.
    unsafe {
        rust_dom_set_an_attribute_value(
            element,
            local_name.raw_identity(),
            value.into_raw(),
            prefix.raw_identity(),
            namespace_uri.raw_identity(),
        );
    }
}

/// "Remove an attribute by name" with `qualified_name` and the element.
/// https://dom.spec.whatwg.org/#concept-element-attributes-remove-by-name
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
pub unsafe fn element_remove_attribute(element: &NodeCell, qualified_name: &ak::Utf16FlyString) {
    // SAFETY: Guaranteed by the caller, who lends the name for the call.
    unsafe { rust_dom_remove_an_attribute_by_name(element, qualified_name.raw_identity()) };
}

/// The qualified name and the value of each attribute in the element's attribute list, in order.
pub fn element_attributes(cx: impl OnMainThread, element: &NodeCell) -> Vec<(ak::Utf16FlyString, ak::Utf16String)> {
    let (mut main_thread, element) = crate::dom::bindings::main_thread_and_node(cx, element);
    synchronize_attribute(&mut main_thread, element, || true);
    element
        .element_core()
        .expect("only an element has attributes")
        .attributes()
        .iter()
        .map(|attribute| {
            (
                attribute.name().as_string().to_fly_string(),
                attribute.value().to_utf16_string(),
            )
        })
        .collect()
}
