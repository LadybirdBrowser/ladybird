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
use super::node_class::NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS;
use super::node_class::NODE_CLASS_HAS_BOX_KIND;
use super::node_class::NODE_CLASS_HAS_PRESENTATIONAL_HINTS;
use super::node_class::NODE_CLASS_ID_COUNT;
use super::node_class::NodeClassId;
use super::node_ref::NodeRef;
use super::qualified_name::QualifiedNameImpl;
use super::strings::BorrowedString;
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style_value_arc::StyleValueArc;
use crate::html::attribute_change_steps;
use crate::html::box_kinds;
use crate::html::presentational_hints as html;
use crate::mathml::presentational_hints as mathml;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether an attribute of an element, whose qualified name is given, is a presentational hint for the element.
pub(crate) type IsPresentationalHintStep = fn(Element<'_>, Utf16StringUnits<'_>) -> bool;

/// Appends the presentational hints of the attributes of an element.
pub(crate) type PresentationalHintsStep = fn(Element<'_>, &mut PresentationalHints);

/// The attribute change steps of a class, which run after those of every element and every HTML element, for a change
/// to the attribute of an element whose qualified name is given, which changes its value where the flag says so.
/// https://dom.spec.whatwg.org/#concept-element-attributes-change-ext
pub(crate) type AttributeChangeStep = fn(&mut MainThread<'_>, NodeRef, &QualifiedNameImpl, bool);

/// Which principal box an element of a class asks for, before its computed style has a say.
#[derive(Clone, Copy)]
pub(crate) enum BoxKindStep {
    /// Every element of the class asks for this box.
    Is(ElementBoxKind),
    /// The function works out the box from the element.
    Of(fn(Element<'_>) -> ElementBoxKind),
}

/// The steps that Rust runs for a class of elements.
#[derive(Clone, Copy)]
pub(crate) struct ElementSteps {
    pub(crate) is_presentational_hint: Option<IsPresentationalHintStep>,
    pub(crate) presentational_hints: Option<PresentationalHintsStep>,
    /// The box an element of a class that Rust has none for asks for is the one its C++ class works out, or else the
    /// one its computed display decides.
    pub(crate) box_kind: Option<BoxKindStep>,
    /// The attribute change steps of a class that Rust has none for are those of its C++ class, which the C++
    /// attribute change steps of every element run.
    pub(crate) attribute_change_steps: Option<AttributeChangeStep>,
}

impl ElementSteps {
    /// The steps of a class for which Rust runs none.
    pub(crate) const NONE: Self = Self {
        is_presentational_hint: None,
        presentational_hints: None,
        box_kind: None,
        attribute_change_steps: None,
    };

    /// The steps of a class whose elements all ask for the box `box_kind`, and for which Rust runs no other step.
    const fn box_kind(box_kind: ElementBoxKind) -> Self {
        Self::NONE.with_box_kind(BoxKindStep::Is(box_kind))
    }

    /// These steps, with `attribute_change_steps` as the attribute change steps.
    const fn with_attribute_change_steps(self, attribute_change_steps: AttributeChangeStep) -> Self {
        Self {
            attribute_change_steps: Some(attribute_change_steps),
            ..self
        }
    }

    /// These steps, with `box_kind` as the box kind step.
    const fn with_box_kind(self, box_kind: BoxKindStep) -> Self {
        Self {
            box_kind: Some(box_kind),
            ..self
        }
    }
}

/// The classes that list steps of their own, in the order of their ids, which puts each class after those it derives
/// from.
///
/// NB: A class whose C++ class works out the box its elements ask for is listed without Rust steps where it would take
///     those of the class it derives from.
const LISTED_CLASSES: &[(NodeClassId, ElementSteps)] = &[
    (
        NodeClassId::HTMLElement,
        ElementSteps::NONE.with_box_kind(BoxKindStep::Of(box_kinds::html_element)),
    ),
    (
        NodeClassId::HTMLBRElement,
        html::BR.with_box_kind(BoxKindStep::Is(ElementBoxKind::Break)),
    ),
    (
        NodeClassId::HTMLCanvasElement,
        ElementSteps::box_kind(ElementBoxKind::Canvas),
    ),
    (NodeClassId::HTMLDivElement, html::DIV),
    (
        NodeClassId::HTMLFieldSetElement,
        ElementSteps::box_kind(ElementBoxKind::FieldSet),
    ),
    (NodeClassId::HTMLFontElement, html::FONT),
    (
        NodeClassId::HTMLFrameSetElement,
        ElementSteps::box_kind(ElementBoxKind::FrameSet),
    ),
    (NodeClassId::HTMLHRElement, html::HR),
    (NodeClassId::HTMLHeadingElement, html::HEADING),
    (NodeClassId::HTMLImageElement, ElementSteps::NONE),
    (NodeClassId::HTMLInputElement, ElementSteps::NONE),
    (
        NodeClassId::HTMLLIElement,
        html::LI.with_attribute_change_steps(attribute_change_steps::li),
    ),
    (
        NodeClassId::HTMLLegendElement,
        ElementSteps::box_kind(ElementBoxKind::Legend),
    ),
    (NodeClassId::HTMLMarqueeElement, html::MARQUEE),
    (
        NodeClassId::HTMLAudioElement,
        ElementSteps::box_kind(ElementBoxKind::Audio),
    ),
    (
        NodeClassId::HTMLVideoElement,
        ElementSteps::box_kind(ElementBoxKind::Video),
    ),
    (NodeClassId::HTMLOListElement, html::OLIST),
    (
        NodeClassId::HTMLOptGroupElement,
        ElementSteps::NONE.with_attribute_change_steps(attribute_change_steps::optgroup),
    ),
    (NodeClassId::HTMLParagraphElement, html::PARAGRAPH),
    (NodeClassId::HTMLPreElement, html::PRE),
    (NodeClassId::HTMLTableCaptionElement, html::TABLE_CAPTION),
    (NodeClassId::HTMLTableColElement, html::TABLE_COL),
    (
        NodeClassId::HTMLTextAreaElement,
        ElementSteps::box_kind(ElementBoxKind::TextArea),
    ),
    (NodeClassId::HTMLUListElement, html::ULIST),
    (NodeClassId::NavigableContainer, ElementSteps::NONE),
    (
        NodeClassId::HTMLFrameElement,
        ElementSteps::NONE.with_box_kind(BoxKindStep::Of(box_kinds::frame)),
    ),
    (
        NodeClassId::HTMLIFrameElement,
        ElementSteps::box_kind(ElementBoxKind::NavigableContainerViewport),
    ),
    (NodeClassId::MathMLElement, mathml::MATHML_ELEMENT),
    (NodeClassId::MathMLMiElement, mathml::MI),
    (NodeClassId::MathMLMspaceElement, mathml::MSPACE),
    (NodeClassId::SVGElement, ElementSteps::box_kind(ElementBoxKind::NoBox)),
    (NodeClassId::SVGAElement, ElementSteps::NONE),
    (NodeClassId::SVGForeignObjectElement, ElementSteps::NONE),
    (
        NodeClassId::SVGGElement,
        ElementSteps::box_kind(ElementBoxKind::SvgGraphics),
    ),
    (
        NodeClassId::SVGGeometryElement,
        ElementSteps::box_kind(ElementBoxKind::SvgGeometry),
    ),
    (
        NodeClassId::SVGImageElement,
        ElementSteps::box_kind(ElementBoxKind::SvgImage),
    ),
    (
        NodeClassId::SVGSVGElement,
        ElementSteps::box_kind(ElementBoxKind::SvgSvg),
    ),
    (
        NodeClassId::SVGSwitchElement,
        ElementSteps::box_kind(ElementBoxKind::SvgGraphics),
    ),
    (NodeClassId::SVGSymbolElement, ElementSteps::NONE),
    (
        NodeClassId::SVGTextPathElement,
        ElementSteps::box_kind(ElementBoxKind::SvgTextPath),
    ),
    (NodeClassId::SVGTSpanElement, ElementSteps::NONE),
    (NodeClassId::SVGTextElement, ElementSteps::NONE),
    (
        NodeClassId::SVGUseElement,
        ElementSteps::box_kind(ElementBoxKind::SvgGraphics),
    ),
];

static ELEMENT_STEPS: [ElementSteps; NODE_CLASS_ID_COUNT] = ELEMENT_STEPS_BY_CLASS;

const ELEMENT_STEPS_BY_CLASS: [ElementSteps; NODE_CLASS_ID_COUNT] = {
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

/// The NODE_CLASS_HAS_* bits of the steps that Rust runs for each class, by class id, which NodeClassId::steps() tells
/// along with those of its C++ class.
pub(super) const RUST_CLASS_STEPS: [u16; NODE_CLASS_ID_COUNT] = {
    let mut bits = [0; NODE_CLASS_ID_COUNT];
    let mut index = 0;
    while index < NODE_CLASS_ID_COUNT {
        let steps = &ELEMENT_STEPS_BY_CLASS[index];
        if steps.is_presentational_hint.is_some() || steps.presentational_hints.is_some() {
            bits[index] |= NODE_CLASS_HAS_PRESENTATIONAL_HINTS;
        }
        if steps.box_kind.is_some() {
            bits[index] |= NODE_CLASS_HAS_BOX_KIND;
        }
        if steps.attribute_change_steps.is_some() {
            bits[index] |= NODE_CLASS_HAS_ATTRIBUTE_CHANGE_STEPS;
        }
        index += 1;
    }
    bits
};

#[inline(always)]
fn element_steps(class: NodeClassId) -> &'static ElementSteps {
    &ELEMENT_STEPS[class.index()]
}

/// Checks that no class has a step both in Rust and in C++, whose C++ code nothing would run, as C++ registers its
/// hooks.
pub(super) fn verify_steps_are_not_in_cxx_too() {
    for (index, rust_steps) in RUST_CLASS_STEPS.iter().enumerate() {
        assert!(
            NodeClassId::from_index(index).cxx_steps() & rust_steps == 0,
            "a class has a step both in Rust and in C++"
        );
    }
}

/// Whether the attribute change steps of the class `class`, which has some, are in Rust.
#[inline(always)]
pub(super) fn has_rust_attribute_change_steps(class: NodeClassId) -> bool {
    element_steps(class).attribute_change_steps.is_some()
}

/// Runs the attribute change steps of the class of `element` that Rust has, for a change to its attribute whose
/// qualified name is `name`, which changes its value where `value_changed` says so. The caller has checked that the
/// class has attribute change steps.
#[inline(always)]
pub(super) fn run_attribute_change_steps(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name: &QualifiedNameImpl,
    value_changed: bool,
) {
    if let Some(attribute_change_steps) = element_steps(element.class_id()).attribute_change_steps {
        attribute_change_steps(main_thread, element, name, value_changed);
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

/// Which principal box `element` asks for, before its computed style has a say, as a CSS::ElementBoxKind.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_box_kind(element: &NodeCell) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    let class = element.class_id();
    let box_kind = match element_steps(class).box_kind {
        Some(BoxKindStep::Is(box_kind)) => box_kind,
        Some(BoxKindStep::Of(box_kind)) => box_kind(
            element
                .read(&main_thread)
                .as_element()
                .expect("only an element asks for a box"),
        ),
        None if class.steps() & NODE_CLASS_HAS_BOX_KIND != 0 => return hooks::box_kind(&mut main_thread, element),
        None => ElementBoxKind::FromDisplay,
    };
    box_kind as u8
}
