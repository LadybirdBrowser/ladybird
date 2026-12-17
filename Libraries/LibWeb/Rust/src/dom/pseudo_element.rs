/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The pseudo-elements of an element. A synthetic pseudo-element has a style of its own. An element-reference
//! pseudo-element stands for an element of the internal shadow tree of its originating element, and has the style of
//! that element. A pseudo-element is named by its number in CSS::PseudoElement.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;
use core::ptr::NonNull;

use libgc_api::Trace;

use super::cssom_view::scroll_offset_host;
use super::element_core::ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS;
use super::element_core::InstalledStyleField;
use super::entry_node::EntryNode;
use super::layout_invalidation::publish_dom_paint_facts;
use super::node_core::ElementMember;
use super::node_ref::NodeRef;
use super::node_ref::RawNullableNodeRef;
use super::rare_extras::ensure_rare_extras;
use super::rare_extras::rare_extras;
use crate::css::css_pixels::{CssPixelPoint, FfiCssPixelPoint};
use crate::css::selector::PseudoElementType;
use crate::css::style::bridge::FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND;
use crate::css::style::bridge::LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND;
use crate::css::style::element_facts::ELEMENT_FACTS_ALL;
use crate::css::style::element_facts::record_element_facts;
use crate::css::style::pipeline::Record;
use crate::layout::layout_changes;
use crate::layout::node_data::GENERATED_FOR_LAST_SYNTHETIC;
use crate::stage::MainThread;

const ELEMENT_REFERENCE_COUNT: usize =
    (LAST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND - FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND + 1) as usize;

#[derive(Default)]
struct SyntheticPseudoElement {
    installed_style: InstalledStyleField,
    scroll_offset: Cell<CssPixelPoint>,
}

impl Drop for SyntheticPseudoElement {
    fn drop(&mut self) {
        // SAFETY: Nothing borrows from what is being dropped.
        unsafe { self.installed_style.clear() };
    }
}

#[derive(Default)]
pub(crate) struct PseudoElements {
    // NB: An element has few synthetic pseudo-elements, usually ::before or ::after, so they are kept in a short list
    //     searched in order. They are boxed because C++ points at the style of one while others are made, and none is
    //     removed.
    synthetic: RefCell<Vec<(u8, Box<SyntheticPseudoElement>)>>,
    /// The elements that the element-reference pseudo-elements stand for, by their numbers.
    referenced_elements: OnceCell<Box<[ElementMember; ELEMENT_REFERENCE_COUNT]>>,
    /// The element-reference pseudo-element of its shadow host that the element is.
    associated_shadow_host_pseudo_element: Cell<Option<PseudoElementType>>,
}

#[derive(Default)]
pub(crate) struct PseudoElementsField(OnceCell<Box<PseudoElements>>);

// SAFETY: Visits the referenced elements in place, in an allocation that the element owns, and that nothing frees or
//         moves while it lives.
unsafe impl Trace for PseudoElementsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(referenced_elements) = self.0.get().and_then(|elements| elements.referenced_elements.get()) {
            for element in referenced_elements.iter() {
                element.trace(visitor);
            }
        }
    }
}

#[inline(always)]
fn pseudo_elements<'a>(element: NodeRef) -> Option<&'a PseudoElements> {
    rare_extras(element)?
        .pseudo_elements
        .0
        .get()
        .map(|elements| &**elements)
}

fn ensure_pseudo_elements<'a>(main_thread: &mut MainThread<'_>, element: NodeRef) -> &'a PseudoElements {
    ensure_rare_extras(main_thread, element)
        .pseudo_elements
        .0
        .get_or_init(Box::default)
}

impl PseudoElements {
    fn synthetic(&self, pseudo_element: u8) -> Option<&SyntheticPseudoElement> {
        let synthetic = self.synthetic.borrow();
        let (_, found) = synthetic.iter().find(|(candidate, _)| *candidate == pseudo_element)?;
        // SAFETY: The list never lets go of a pseudo-element while it lives, and moving a box leaves what it holds.
        Some(unsafe { NonNull::from(&**found).as_ref() })
    }
}

fn synthetic_pseudo_element<'a>(element: NodeRef, pseudo_element: u8) -> Option<&'a SyntheticPseudoElement> {
    pseudo_elements(element)?.synthetic(pseudo_element)
}

/// The element that the element-reference pseudo-element `pseudo_element` of `element` stands for.
pub(crate) fn referenced_element(element: NodeRef, pseudo_element: u8) -> Option<NodeRef> {
    let index = pseudo_element.checked_sub(FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND)?;
    let referenced = pseudo_elements(element)?
        .referenced_elements
        .get()?
        .get(usize::from(index))?
        .get()?;
    // SAFETY: The element keeps the elements it references alive.
    Some(unsafe { NodeRef::from_pointer(referenced) })
}

pub(super) fn installed_style<'a>(element: NodeRef, pseudo_element: u8) -> Option<&'a InstalledStyleField> {
    if let Some(referenced) = referenced_element(element, pseudo_element) {
        let style: *const InstalledStyleField = referenced
            .element_core()
            .expect("a pseudo-element stands for an element")
            .installed_style();
        // SAFETY: The element keeps the elements it references, and so their cores, alive.
        return Some(unsafe { &*style });
    }
    synthetic_pseudo_element(element, pseudo_element).map(|synthetic| &synthetic.installed_style)
}

/// The record of the style that the pseudo-element `pseudo_element` of `element` holds.
///
/// # Safety
///
/// The pseudo-element must keep the style, and `element` must stay alive, for as long as the record is borrowed.
pub(crate) unsafe fn installed_style_record<'a>(element: NodeRef, pseudo_element: u8) -> Option<&'a Record> {
    // SAFETY: Guaranteed by the caller.
    unsafe { installed_style(element, pseudo_element)?.get() }
}

/// Makes `element`, an element of the internal shadow tree of its shadow host, the element of `pseudo_element` of that
/// host.
pub(crate) fn set_associated_shadow_host_pseudo_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    pseudo_element: PseudoElementType,
) {
    let index = pseudo_element as u8 - FIRST_ELEMENT_REFERENCE_PSEUDO_ELEMENT_KIND;
    let host = element.root().host().expect("the element is in a shadow tree");
    ensure_pseudo_elements(main_thread, host)
        .referenced_elements
        .get_or_init(Box::default)[usize::from(index)]
    .set(Some(element.pointer()));
    stand_for_pseudo_element(main_thread, element, pseudo_element);
}

/// Has `element` stand for `pseudo_element` of the host of its tree, without the host knowing it by that: an element of
/// a view transition tree is one of many of its kind, and takes it before it joins the tree. See view_transition_tree.rs.
pub(super) fn stand_for_pseudo_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    pseudo_element: PseudoElementType,
) {
    ensure_pseudo_elements(main_thread, element)
        .associated_shadow_host_pseudo_element
        .set(Some(pseudo_element));
    if pseudo_element == PseudoElementType::Placeholder {
        publish_dom_paint_facts(main_thread, element);
    }
    record_element_facts(main_thread, element, ELEMENT_FACTS_ALL);
}

/// The element-reference pseudo-element of its shadow host that `element` is, if it is one.
pub(crate) fn associated_shadow_host_pseudo_element(element: NodeRef) -> Option<PseudoElementType> {
    pseudo_elements(element)?.associated_shadow_host_pseudo_element.get()
}

/// One more than the number of [`associated_shadow_host_pseudo_element`], or 0.
pub(crate) fn associated_shadow_host_pseudo_element_plus_one(element: NodeRef) -> u8 {
    associated_shadow_host_pseudo_element(element).map_or(0, |pseudo_element| pseudo_element as u8 + 1)
}

/// Has the element-reference pseudo-elements of `element` stand for no elements.
pub(crate) fn clear_element_reference_pseudo_elements(element: NodeRef) {
    if let Some(referenced_elements) = pseudo_elements(element).and_then(|elements| elements.referenced_elements.get())
    {
        for referenced in referenced_elements.iter() {
            referenced.set(None);
        }
    }
}

/// Publishes `offset` to the layout, which holds it for the box a build binds to the pseudo-element.
fn publish_scroll_offset(main_thread: &MainThread<'_>, element: NodeRef, pseudo_element: u8, offset: CssPixelPoint) {
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    if let Some(host) = scroll_offset_host(main_thread, element, offset) {
        layout_changes::set_pseudo_element_scroll_offset(host, style_node, pseudo_element + 1, offset);
    }
}

pub(super) fn publish_scroll_offsets(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(elements) = pseudo_elements(element) else {
        return;
    };
    for (pseudo_element, synthetic) in elements.synthetic.borrow().iter() {
        let offset = synthetic.scroll_offset.get();
        if !offset.is_zero() {
            publish_scroll_offset(main_thread, element, *pseudo_element, offset);
        }
    }
}

/// The synthetic pseudo-elements of `element`, as a bit for the number of each.
fn synthetic_pseudo_element_bits(element: NodeRef) -> u32 {
    pseudo_elements(element).map_or(0, |elements| {
        elements
            .synthetic
            .borrow()
            .iter()
            .fold(0, |bits, (pseudo_element, _)| bits | 1 << pseudo_element)
    })
}

pub(crate) fn synthetic_pseudo_elements(element: NodeRef) -> impl Iterator<Item = u8> {
    let mut bits = synthetic_pseudo_element_bits(element);
    core::iter::from_fn(move || {
        let pseudo_element = bits.trailing_zeros() as u8;
        bits &= bits.checked_sub(1)?;
        Some(pseudo_element)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_synthetic_pseudo_elements(element: EntryNode<'_>) -> u32 {
    let (_, element) = element.enter();
    synthetic_pseudo_element_bits(element)
}

/// The style of the synthetic pseudo-element `pseudo_element` of `element`, which it is given if it has none yet.
pub(super) fn ensure_synthetic_pseudo_element<'a>(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    pseudo_element: u8,
) -> &'a InstalledStyleField {
    assert!(pseudo_element < GENERATED_FOR_LAST_SYNTHETIC);
    let elements = ensure_pseudo_elements(main_thread, element);
    if elements.synthetic(pseudo_element).is_none() {
        element
            .element_core()
            .expect("only an element has pseudo-elements")
            .set_flag(ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS, true);
        elements.synthetic.borrow_mut().push((pseudo_element, Box::default()));
    }
    let synthetic = elements.synthetic(pseudo_element).expect("the pseudo-element was made");
    &synthetic.installed_style
}

/// The style of the pseudo-element `pseudo_element` of `element`, or null if it has no such pseudo-element.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_pseudo_element_style(
    element: EntryNode<'_>,
    pseudo_element: u8,
) -> Option<NonNull<InstalledStyleField>> {
    let (_, element) = element.enter();
    installed_style(element, pseudo_element).map(NonNull::from)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_referenced_element(
    element: EntryNode<'_>,
    pseudo_element: u8,
) -> RawNullableNodeRef {
    let (_, element) = element.enter();
    referenced_element(element, pseudo_element).into()
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_associated_shadow_host_pseudo_element_plus_one(element: EntryNode<'_>) -> u8 {
    let (_, element) = element.enter();
    associated_shadow_host_pseudo_element_plus_one(element)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_pseudo_element_scroll_offset(
    element: EntryNode<'_>,
    pseudo_element: u8,
    offset: &mut FfiCssPixelPoint,
) {
    let (_, element) = element.enter();
    *offset = synthetic_pseudo_element(element, pseudo_element)
        .map_or_else(CssPixelPoint::default, |synthetic| synthetic.scroll_offset.get())
        .into();
}

/// Stores what the synthetic pseudo-element `pseudo_element` of `element` has scrolled to. Returns whether that changed
/// it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_store_pseudo_element_scroll_offset(
    element: EntryNode<'_>,
    pseudo_element: u8,
    offset: FfiCssPixelPoint,
) -> bool {
    let (main_thread, element) = element.enter();
    let offset = offset.into();
    let Some(synthetic) = synthetic_pseudo_element(element, pseudo_element) else {
        return false;
    };
    if synthetic.scroll_offset.replace(offset) == offset {
        return false;
    }
    publish_scroll_offset(&main_thread, element, pseudo_element, offset);
    true
}
