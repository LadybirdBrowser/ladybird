/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The steps of each class of elements, in a table by class id, which the compiler builds from the classes that list
//! steps of their own here.
//!
//! Each entry holds, for each step, the Rust function that runs the step for elements of the class, or none where Rust
//! does not run it. For a step Rust does not run, the NODE_CLASS_HAS_* bit of the class tells whether its C++ class
//! has the step, which Rust then calls into C++ for, or has none, for which Rust does nothing. A class takes the steps
//! of the class it derives from, but for those that it lists here itself.

use core::ffi::c_void;

use ak::Utf16StringUnits;
use smallvec::SmallVec;

use super::element::Element;
use super::hooks;
use super::node::NodeCell;
use super::node_class::NODE_CLASS_HAS_PRESENTATIONAL_HINTS;
use super::node_class::NODE_CLASS_ID_COUNT;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::strings::BorrowedString;
use crate::css::style_value_arc::StyleValueArc;
use crate::html::presentational_hints as html;
use crate::mathml::presentational_hints as mathml;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether an attribute of an element, whose qualified name is given, is a presentational hint for the element.
pub(crate) type IsPresentationalHintStep = fn(Element<'_>, Utf16StringUnits<'_>) -> bool;

/// Appends the presentational hints of the attributes of an element.
pub(crate) type PresentationalHintsStep = fn(Element<'_>, &mut PresentationalHints);

/// The steps that Rust runs for a class of elements.
#[derive(Clone, Copy)]
pub(crate) struct ElementSteps {
    pub(crate) is_presentational_hint: Option<IsPresentationalHintStep>,
    pub(crate) presentational_hints: Option<PresentationalHintsStep>,
}

impl ElementSteps {
    /// The steps of a class for which Rust runs none.
    pub(crate) const NONE: Self = Self {
        is_presentational_hint: None,
        presentational_hints: None,
    };
}

/// The classes that list steps of their own, in the order of their ids, which puts each class after those it derives
/// from.
const LISTED_CLASSES: &[(NodeClassId, ElementSteps)] = &[
    (NodeClassId::HTMLBRElement, html::BR),
    (NodeClassId::HTMLDivElement, html::DIV),
    (NodeClassId::HTMLFontElement, html::FONT),
    (NodeClassId::HTMLHRElement, html::HR),
    (NodeClassId::HTMLHeadingElement, html::HEADING),
    (NodeClassId::HTMLMarqueeElement, html::MARQUEE),
    (NodeClassId::HTMLOListElement, html::OLIST),
    (NodeClassId::HTMLParagraphElement, html::PARAGRAPH),
    (NodeClassId::HTMLPreElement, html::PRE),
    (NodeClassId::HTMLTableCaptionElement, html::TABLE_CAPTION),
    (NodeClassId::HTMLTableColElement, html::TABLE_COL),
    (NodeClassId::HTMLUListElement, html::ULIST),
    (NodeClassId::MathMLElement, mathml::MATHML_ELEMENT),
    (NodeClassId::MathMLMiElement, mathml::MI),
    (NodeClassId::MathMLMspaceElement, mathml::MSPACE),
];

static ELEMENT_STEPS: [ElementSteps; NODE_CLASS_ID_COUNT] = {
    let mut table = [ElementSteps::NONE; NODE_CLASS_ID_COUNT];
    let mut listed = 0;
    while listed < LISTED_CLASSES.len() {
        let (class, steps) = LISTED_CLASSES[listed];
        assert!(
            listed == 0 || LISTED_CLASSES[listed - 1].0.index() < class.index(),
            "LISTED_CLASSES must be in the order of the class ids"
        );
        // NB: The classes that derive from a class have the ids right after its own, and those listed after it
        //     overwrite the steps they list themselves.
        let mut index = class.index();
        while index <= class.last_descendant().index() {
            table[index] = steps;
            index += 1;
        }
        listed += 1;
    }
    table
};

#[inline(always)]
fn element_steps(class: NodeClassId) -> &'static ElementSteps {
    &ELEMENT_STEPS[class.index()]
}

/// Checks that no class has a step both in Rust and in C++, whose C++ code nothing would run, as C++ registers its
/// hooks.
pub(super) fn verify_steps_are_not_in_cxx_too() {
    for (index, steps) in ELEMENT_STEPS.iter().enumerate() {
        let class = NodeClassId::from_index(index);
        if steps.is_presentational_hint.is_some() || steps.presentational_hints.is_some() {
            assert!(
                class.steps() & NODE_CLASS_HAS_PRESENTATIONAL_HINTS == 0,
                "a class whose presentational hints are in Rust has them in C++ too"
            );
        }
    }
}

/// A presentational hint, a value for a property that an attribute of an element maps to, as Rust hands it to C++,
/// with one reference to the value.
#[repr(C)]
pub struct FfiPresentationalHint {
    pub property_id: u16,
    pub value: *const c_void,
}

/// The presentational hints that the steps of a class append, in order.
/// https://html.spec.whatwg.org/multipage/rendering.html#presentational-hints
#[derive(Default)]
pub(crate) struct PresentationalHints(SmallVec<[(u16, StyleValueArc); 4]>);

impl PresentationalHints {
    /// Appends a hint that sets the property `property_id` to `value`.
    #[inline(never)]
    pub(crate) fn set(&mut self, property_id: u16, value: StyleValueArc) {
        self.0.push((property_id, value));
    }
}

/// Whether an attribute of `element` whose qualified name is `name` is a presentational hint for it.
///
/// # Safety
///
/// The element must be live, `name` the raw word of a live string, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_is_presentational_hint(element: &NodeCell, name: usize) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    // SAFETY: The string is live for the call.
    let name = unsafe { BorrowedString::from_raw(name) };
    let class = element.class_id();
    if let Some(is_presentational_hint) = element_steps(class).is_presentational_hint {
        let element = element
            .read(&main_thread)
            .as_element()
            .expect("only an element has presentational hints");
        return is_presentational_hint(element, name.units());
    }
    class.steps() & NODE_CLASS_HAS_PRESENTATIONAL_HINTS != 0
        && hooks::is_presentational_hint(&mut main_thread, element, name.raw())
}

/// Whether any attribute of `element` is a presentational hint for it.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_has_presentational_hint_attribute(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let class = element.class_id();
    if let Some(is_presentational_hint) = element_steps(class).is_presentational_hint {
        let element = element
            .read(&main_thread)
            .as_element()
            .expect("only an element has presentational hints");
        return element
            .attributes()
            .iter()
            .any(|attribute| is_presentational_hint(element, attribute.name().as_string().units()));
    }
    if class.steps() & NODE_CLASS_HAS_PRESENTATIONAL_HINTS == 0 {
        return false;
    }
    // NB: C++ is asked of one attribute at a time, by the raw word of its name, which the element holds while it does
    //     not change.
    let names: SmallVec<[usize; 8]> = element
        .read(&main_thread)
        .as_element()
        .expect("only an element has presentational hints")
        .attributes()
        .iter()
        .map(|attribute| attribute.name().as_string().raw_identity())
        .collect();
    names
        .into_iter()
        .any(|name| hooks::is_presentational_hint(&mut main_thread, element, name))
}

/// Appends the presentational hints of the attributes of `element` to `hints`, the C++ list that the
/// append_presentational_hints hook appends to.
///
/// # Safety
///
/// The element must be live, `hints` a list the hooks can append to, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_append_presentational_hints(element: &NodeCell, hints: *mut c_void) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let class = element.class_id();
    if let Some(presentational_hints) = element_steps(class).presentational_hints {
        let mut collected = PresentationalHints::default();
        presentational_hints(
            element
                .read(&main_thread)
                .as_element()
                .expect("only an element has presentational hints"),
            &mut collected,
        );
        if collected.0.is_empty() {
            return;
        }
        let collected: SmallVec<[FfiPresentationalHint; 4]> = collected
            .0
            .into_iter()
            .map(|(property_id, value)| FfiPresentationalHint {
                property_id,
                value: StyleValueArc::into_raw(value).cast(),
            })
            .collect();
        hooks::append_presentational_hints(&mut main_thread, hints, &collected);
        return;
    }
    if class.steps() & NODE_CLASS_HAS_PRESENTATIONAL_HINTS != 0 {
        hooks::apply_presentational_hints(&mut main_thread, element, hints);
    }
}
