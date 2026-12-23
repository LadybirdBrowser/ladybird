/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The IDL attributes of type Element? and FrozenArray<Element>? that reflect a content attribute of a reflected target,
//! an element or its ElementInternals, the explicitly set attr-elements that the targets keep for them, and the internal
//! content attribute map of an element, which its ElementInternals reflects.
//! https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
//!
//! An element keeps all of this in the rarer state of its rare extras, see dom/rare_extras.rs. The explicitly set
//! attr-elements are weak references, which the collector clears as their elements die.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::ptr::NonNull;

use libgc_api::WeakImpl;
use libwebcommon_rust::infra::strings::split_on_ascii_whitespace;

use crate::dom::attributes::remove_an_attribute_by_namespace_and_local_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::as_element;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::is_shadow_including_inclusive_descendant_of;
use crate::dom::rare_extras::RarerExtras;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::BorrowedString;
use crate::dom::tree_version::bump_dom_tree_version;
use crate::html::document_accessibility;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;

/// What an IDL attribute that reflects a content attribute is an attribute of.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflected-target
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflectedTarget {
    /// An element, which reflects its own content attributes.
    Element,
    /// The ElementInternals of an element, its target element, which reflects the element's internal content attribute
    /// map.
    ElementInternals,
}

/// A content attribute that an IDL attribute of type Element? reflects, for which the reflected target keeps an
/// explicitly set attr-element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflectedElementAttribute {
    /// https://html.spec.whatwg.org/multipage/popover.html#attr-popovertarget
    PopoverTarget,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#attr-button-commandfor
    CommandFor,
    /// https://w3c.github.io/aria/#dom-ariamixin-ariaactivedescendantelement
    AriaActiveDescendant,
}

impl ReflectedElementAttribute {
    /// The interned local name of the content attribute.
    const fn local_name(self) -> ak::Utf16FlyString {
        match self {
            Self::PopoverTarget => ak::fly_string!("popovertarget"),
            Self::CommandFor => ak::fly_string!("commandfor"),
            Self::AriaActiveDescendant => ak::fly_string!("aria-activedescendant"),
        }
    }

    /// The attribute whose interned local name has the raw word `local_name`, if it is one of them.
    #[inline(always)]
    pub fn from_local_name(local_name: usize) -> Option<Self> {
        [Self::PopoverTarget, Self::CommandFor, Self::AriaActiveDescendant]
            .into_iter()
            .find(|attribute| attribute.local_name().raw_identity() == local_name)
    }
}

/// A content attribute that an IDL attribute of type FrozenArray<Element>? reflects, for which the reflected target
/// keeps explicitly set attr-elements.
/// https://w3c.github.io/aria/#ARIAMixin
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflectedElementsAttribute {
    AriaControls,
    AriaDescribedBy,
    AriaDetails,
    AriaErrorMessage,
    AriaFlowTo,
    AriaLabelledBy,
    AriaOwns,
}

impl ReflectedElementsAttribute {
    /// The interned local name of the content attribute.
    pub(crate) const fn local_name(self) -> ak::Utf16FlyString {
        match self {
            Self::AriaControls => ak::fly_string!("aria-controls"),
            Self::AriaDescribedBy => ak::fly_string!("aria-describedby"),
            Self::AriaDetails => ak::fly_string!("aria-details"),
            Self::AriaErrorMessage => ak::fly_string!("aria-errormessage"),
            Self::AriaFlowTo => ak::fly_string!("aria-flowto"),
            Self::AriaLabelledBy => ak::fly_string!("aria-labelledby"),
            Self::AriaOwns => ak::fly_string!("aria-owns"),
        }
    }

    /// The attribute whose interned local name has the raw word `local_name`, if it is one of them.
    pub fn from_local_name(local_name: usize) -> Option<Self> {
        [
            Self::AriaControls,
            Self::AriaDescribedBy,
            Self::AriaDetails,
            Self::AriaErrorMessage,
            Self::AriaFlowTo,
            Self::AriaLabelledBy,
            Self::AriaOwns,
        ]
        .into_iter()
        .find(|attribute| attribute.local_name().raw_identity() == local_name)
    }
}

/// A weak reference to an element, or null.
#[derive(Default)]
struct WeakElement(Cell<Option<WeakImpl>>);

impl WeakElement {
    fn new(_main_thread: &MainThread<'_>, element: NodeRef) -> Self {
        // SAFETY: The element is a live cell, and the caller is on the main thread, which owns the heap.
        Self(Cell::new(Some(unsafe {
            WeakImpl::for_cell(NonNull::from(element.cell()).cast())
        })))
    }

    /// The element, or none where the reference is null or its element died.
    fn get(&self) -> Option<NodeRef> {
        // SAFETY: Only this module writes the field, never while it is read, and on the main thread.
        let weak = unsafe { &*self.0.as_ptr() };
        // SAFETY: The cell of a live weak reference is a live element.
        weak.as_ref()?
            .cell()
            .map(|cell| unsafe { NodeRef::from_cell_unchecked(cell.cast()) })
    }

    fn set(&self, main_thread: &MainThread<'_>, element: Option<NodeRef>) {
        let weak = element.and_then(|element| Self::new(main_thread, element).0.into_inner());
        drop(self.0.replace(weak));
    }
}

/// The explicitly set attr-elements of an element for the attributes that few elements but buttons have, by the content
/// attribute they are for.
#[derive(Default)]
pub(crate) struct ExplicitlySetAttrElements {
    popover_target: WeakElement,
    command_for: WeakElement,
}

/// The explicitly set attr-elements that a reflected target keeps for the attributes of ARIAMixin.
#[derive(Default)]
struct ExplicitlySetAriaAttrElements {
    active_descendant: WeakElement,
    /// The explicitly set attr-elements that are not null.
    elements: RefCell<Vec<(ReflectedElementsAttribute, Box<[WeakElement]>)>>,
}

/// The explicitly set attr-elements for the attributes of ARIAMixin of an element and of its ElementInternals, and its
/// internal content attribute map.
#[derive(Default)]
struct AriaReferences {
    of_element: ExplicitlySetAriaAttrElements,
    of_element_internals: ExplicitlySetAriaAttrElements,
    /// The entries, by the name of the content attribute, of which there are no more than IDL attributes that reflect
    /// one.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
    internal_content_attribute_map: RefCell<Vec<(ak::Utf16FlyString, ak::Utf16String)>>,
}

/// The field of the rarer extras of an element that holds its AriaReferences, from the first time it keeps something in
/// them.
// NB: Few elements have an ARIA element reference or an ElementInternals that a script gave semantics, and many have rarer
//     extras, so the references are a block of their own.
#[derive(Default)]
pub(crate) struct AriaReferencesField(OnceCell<Box<AriaReferences>>);

impl AriaReferencesField {
    fn get(&self, target: ReflectedTarget) -> Option<&ExplicitlySetAriaAttrElements> {
        self.0.get().map(|references| references.of(target))
    }

    fn ensure(&self, target: ReflectedTarget) -> &ExplicitlySetAriaAttrElements {
        self.0.get_or_init(Box::default).of(target)
    }
}

impl AriaReferences {
    fn of(&self, target: ReflectedTarget) -> &ExplicitlySetAriaAttrElements {
        match target {
            ReflectedTarget::Element => &self.of_element,
            ReflectedTarget::ElementInternals => &self.of_element_internals,
        }
    }
}

fn rarer_extras<'a>(element: NodeRef) -> Option<&'a RarerExtras> {
    rare_extras(element)?.rarer()
}

/// The explicitly set attr-element of `target` for `attribute`, if it is not null and its element lives.
fn explicitly_set_attr_element(
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
) -> Option<NodeRef> {
    let extras = rarer_extras(element)?;
    match attribute {
        ReflectedElementAttribute::PopoverTarget => extras.explicitly_set_attr_elements.popover_target.get(),
        ReflectedElementAttribute::CommandFor => extras.explicitly_set_attr_elements.command_for.get(),
        ReflectedElementAttribute::AriaActiveDescendant => extras.aria_references.get(target)?.active_descendant.get(),
    }
}

/// Answers `read` of the explicitly set attr-elements of `target` for `attribute` that live, or none where they are
/// null.
pub(crate) fn with_explicitly_set_attr_elements<R>(
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    read: impl FnOnce(&mut dyn Iterator<Item = NodeRef>) -> R,
) -> Option<R> {
    let elements = rarer_extras(element)?.aria_references.get(target)?.elements.borrow();
    let (_, elements) = elements.iter().find(|(name, _)| *name == attribute)?;
    Some(read(&mut elements.iter().filter_map(WeakElement::get)))
}

fn set_explicitly_set_attr_elements(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    elements: Option<Box<[WeakElement]>>,
) {
    let mut had_elements = false;
    if let Some(references) = rarer_extras(element).and_then(|extras| extras.aria_references.get(target)) {
        let mut entries = references.elements.borrow_mut();
        let count = entries.len();
        entries.retain(|(name, _)| *name != attribute);
        had_elements = entries.len() != count;
    }
    let has_elements = elements.is_some();
    if let Some(elements) = elements {
        ensure_rare_extras(main_thread, element)
            .ensure_rarer()
            .aria_references
            .ensure(target)
            .elements
            .borrow_mut()
            .push((attribute, elements));
    }
    // NB: The elements that ARIA attributes refer to are cached per DOM tree version, see document_accessibility.rs.
    if had_elements || has_elements {
        bump_dom_tree_version(main_thread, element);
    }
}

/// The value of the entry of the internal content attribute map of `element` whose key is `name`, the raw word of an
/// interned name, if it exists.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
pub(crate) fn internal_content_attribute(element: NodeRef, name: usize) -> Option<ak::Utf16String> {
    let map = rarer_extras(element)?
        .aria_references
        .0
        .get()?
        .internal_content_attribute_map
        .borrow();
    map.iter()
        .find(|(key, _)| key.raw_identity() == name)
        .map(|(_, value)| value.clone())
}

/// Sets the entry of the internal content attribute map of `element` whose key is `name` to `value`, or removes it.
/// https://html.spec.whatwg.org/multipage/custom-elements.html#internal-content-attribute-map
pub(crate) fn set_internal_content_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: ak::Utf16FlyString,
    value: Option<ak::Utf16String>,
) {
    if let Some(value) = value {
        let references = ensure_rare_extras(main_thread, element)
            .ensure_rarer()
            .aria_references
            .0
            .get_or_init(Box::default);
        let mut map = references.internal_content_attribute_map.borrow_mut();
        match map.iter_mut().find(|(key, _)| *key == name) {
            Some((_, current)) => *current = value,
            None => map.push((name, value)),
        }
    } else if let Some(references) = rarer_extras(element).and_then(|extras| extras.aria_references.0.get()) {
        references
            .internal_content_attribute_map
            .borrow_mut()
            .retain(|(key, _)| *key != name);
    }

    // AD-HOC: A change to the internal content attribute map changes the default ARIA semantics of the element, so ask
    //         the client to rebuild the accessibility tree, as a DOM mutation does.
    document_accessibility::default_semantics_changed(main_thread, element);
}

/// Runs `target`'s get the content attribute, for the content attribute without a namespace whose name is `name`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#get-the-content-attribute
fn get_the_content_attribute(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    name: &ak::Utf16FlyString,
) -> Option<ak::Utf16String> {
    match target {
        ReflectedTarget::Element => attribute_in_no_namespace(as_element(main_thread, element), name.raw_identity())
            .map(|value| value.to_utf16_string()),
        ReflectedTarget::ElementInternals => internal_content_attribute(element, name.raw_identity()),
    }
}

/// Runs `target`'s set the content attribute with the empty string.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#set-the-content-attribute
fn set_the_content_attribute_to_the_empty_string(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    name: ak::Utf16FlyString,
) {
    let value = ak::Utf16String::default();
    match target {
        ReflectedTarget::Element => {
            set_an_attribute_value(main_thread, element, BorrowedString::of(&name), value, None, None);
        }
        ReflectedTarget::ElementInternals => set_internal_content_attribute(main_thread, element, name, Some(value)),
    }
}

/// Runs `target`'s delete the content attribute.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#delete-the-content-attribute
fn delete_the_content_attribute(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    name: ak::Utf16FlyString,
) {
    match target {
        ReflectedTarget::Element => {
            let borrowed_name = BorrowedString::of(&name);
            remove_an_attribute_by_namespace_and_local_name(main_thread, element, None, borrowed_name);
        }
        ReflectedTarget::ElementInternals => set_internal_content_attribute(main_thread, element, name, None),
    }
}

/// Whether `attr_element` is a descendant of any of `element`'s shadow-including ancestors.
fn is_descendant_of_any_shadow_including_ancestor(attr_element: NodeRef, element: NodeRef) -> bool {
    // NB: attrElement is a descendant of its root, so this holds exactly when that root is a shadow-including ancestor
    //     of element.
    let root = attr_element.root();
    root != attr_element && root != element && is_shadow_including_inclusive_descendant_of(element, root)
}

/// Runs the get the attr-associated element of `target` of `element` for `attribute`, whose reflected IDL attribute has
/// the type Element?.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-element
pub(crate) fn get_the_attr_associated_element(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
) -> Option<NodeRef> {
    // 1. Let element be the result of running reflectedTarget's get the element.
    // 2. Let contentAttributeValue be the result of running reflectedTarget's get the content attribute.
    let content_attribute_value = get_the_content_attribute(main_thread, element, target, &attribute.local_name());

    // 3. If reflectedTarget's explicitly set attr-element is not null:
    if let Some(attr_element) = explicitly_set_attr_element(element, target, attribute) {
        // 1. If reflectedTarget's explicitly set attr-element is a descendant of any of element's shadow-including
        //    ancestors, then return reflectedTarget's explicitly set attr-element.
        if is_descendant_of_any_shadow_including_ancestor(attr_element, element) {
            return Some(attr_element);
        }

        // 2. Return null.
        return None;
    }

    // 4. Otherwise, if contentAttributeValue is not null, return the first element candidate, in tree order, that meets
    //    the following criteria:
    //     * candidate's root is the same as element's root;
    //     * candidate's ID is contentAttributeValue; and
    //     * candidate implements T.
    //    If no such element exists, then return null.
    // NB: T is Element for every attribute here.
    if let Some(content_attribute_value) = content_attribute_value {
        return get_an_element_by_id(element.root(), content_attribute_value.as_units());
    }

    // 5. Return null.
    None
}

/// Runs the get the attr-associated elements of `target` of `element` for `attribute`, whose reflected IDL attribute has
/// the type FrozenArray<Element>?, calls `append` with each of the elements, and returns whether they are not null.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#attr-associated-elements
pub(crate) fn get_the_attr_associated_elements(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    mut append: impl FnMut(NodeRef),
) -> bool {
    // 1. Let elements be an empty list.
    // 2. Let element be the result of running reflectedTarget's get the element.
    // 3. If reflectedTarget's explicitly set attr-elements is not null:
    let has_explicitly_set_attr_elements =
        with_explicitly_set_attr_elements(element, target, attribute, |attr_elements| {
            // 1. For each attrElement in reflectedTarget's explicitly set attr-elements:
            for attr_element in attr_elements {
                // 1. If attrElement is not a descendant of any of element's shadow-including ancestors, then continue.
                if !is_descendant_of_any_shadow_including_ancestor(attr_element, element) {
                    continue;
                }

                // 2. Append attrElement to elements.
                append(attr_element);
            }
        });
    // 4. Otherwise:
    if has_explicitly_set_attr_elements.is_none() {
        // 1. Let contentAttributeValue be the result of running reflectedTarget's get the content attribute.
        // 2. If contentAttributeValue is null, then return null.
        let Some(content_attribute_value) =
            get_the_content_attribute(main_thread, element, target, &attribute.local_name())
        else {
            return false;
        };

        // 3. Let tokens be contentAttributeValue, split on ASCII whitespace.
        // 4. For each id of tokens:
        for id in split_on_ascii_whitespace(content_attribute_value.as_units()) {
            // 1. Let candidate be the first element, in tree order, that meets the following criteria:
            //     * candidate's root is the same as element's root;
            //     * candidate's ID is id; and
            //     * candidate implements T.
            //    If no such element exists, then continue.
            let Some(candidate) = get_an_element_by_id(element.root(), id) else {
                continue;
            };

            // 2. Append candidate to elements.
            append(candidate);
        }
    }

    // 5. Return elements.
    true
}

/// The setter steps of the IDL attribute of type Element? of `target` of `element` that reflects `attribute`, given
/// `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn set_the_attr_associated_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
    value: Option<NodeRef>,
) {
    // 1. If the given value is null:
    let Some(value) = value else {
        // 1. Set this's explicitly set attr-element to null.
        clear_explicitly_set_attr_element(main_thread, element, target, attribute);

        // 2. Run this's delete the content attribute.
        delete_the_content_attribute(main_thread, element, target, attribute.local_name());

        // 3. Return.
        return;
    };

    // 2. Run this's set the content attribute with the empty string.
    set_the_content_attribute_to_the_empty_string(main_thread, element, target, attribute.local_name());

    // 3. Set this's explicitly set attr-element to a weak reference to the given value.
    let extras = ensure_rare_extras(main_thread, element).ensure_rarer();
    match attribute {
        ReflectedElementAttribute::PopoverTarget => &extras.explicitly_set_attr_elements.popover_target,
        ReflectedElementAttribute::CommandFor => &extras.explicitly_set_attr_elements.command_for,
        ReflectedElementAttribute::AriaActiveDescendant => &extras.aria_references.ensure(target).active_descendant,
    }
    .set(main_thread, Some(value));
}

/// The setter steps of the IDL attribute of type FrozenArray<Element>? of `target` of `element` that reflects
/// `attribute`, given `value`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn set_the_attr_associated_elements(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementsAttribute,
    value: Option<&mut dyn Iterator<Item = NodeRef>>,
) {
    // 1. If the given value is null:
    let Some(value) = value else {
        // 1. Set this's explicitly set attr-elements to null.
        set_explicitly_set_attr_elements(main_thread, element, target, attribute, None);

        // 2. Run this's delete the content attribute.
        delete_the_content_attribute(main_thread, element, target, attribute.local_name());

        // 3. Return.
        return;
    };

    // 2. Run this's set the content attribute with the empty string.
    set_the_content_attribute_to_the_empty_string(main_thread, element, target, attribute.local_name());

    // 3. Let elements be an empty list.
    // 4. For each element in the given value:
    //    1. Append a weak reference to element to elements.
    let elements = value.map(|element| WeakElement::new(main_thread, element)).collect();

    // 5. Set this's explicitly set attr-elements to elements.
    set_explicitly_set_attr_elements(main_thread, element, target, attribute, Some(elements));
}

/// Sets the explicitly set attr-element of `target` of `element` for `attribute` to null, as the attribute change steps
/// of an element that keeps one do for a change to the attribute, and as the setter steps do.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes:concept-element-attributes-change-ext
pub(crate) fn clear_explicitly_set_attr_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    target: ReflectedTarget,
    attribute: ReflectedElementAttribute,
) {
    let Some(extras) = rarer_extras(element) else {
        return;
    };
    let explicitly_set_attr_element = match attribute {
        ReflectedElementAttribute::PopoverTarget => Some(&extras.explicitly_set_attr_elements.popover_target),
        ReflectedElementAttribute::CommandFor => Some(&extras.explicitly_set_attr_elements.command_for),
        ReflectedElementAttribute::AriaActiveDescendant => extras
            .aria_references
            .get(target)
            .map(|references| &references.active_descendant),
    };
    if let Some(explicitly_set_attr_element) = explicitly_set_attr_element {
        explicitly_set_attr_element.set(main_thread, None);
    }
}

/// The attribute change steps of every element for the attributes of ARIAMixin that reflect elements, for a change to
/// the attribute of `element` in no namespace whose interned local name has the raw word `local_name`, one of them.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn aria_attribute_change_steps(main_thread: &mut MainThread<'_>, element: NodeRef, local_name: usize) {
    // 1. If localName is not attr or namespace is not null, then return.
    // 2. Set element's explicitly set attr-elements to null.
    if let Some(attribute) = ReflectedElementsAttribute::from_local_name(local_name) {
        set_explicitly_set_attr_elements(main_thread, element, ReflectedTarget::Element, attribute, None);
        return;
    }

    // 2. Set element's explicitly set attr-element to null.
    clear_explicitly_set_attr_element(
        main_thread,
        element,
        ReflectedTarget::Element,
        ReflectedElementAttribute::AriaActiveDescendant,
    );
}
