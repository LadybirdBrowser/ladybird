/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The facts that the class of an element decides of it for the style engine and layout, in a table by class id,
//! which the compiler builds from the classes listed here: the element style adjustment facts and the construction
//! facts that hold of every element of a class, and, for a class whose elements go by more than one name, those that
//! its elements' local names decide. A class takes the facts of the class it derives from, unless it is listed itself.
//! C++ adds the facts that hang on each element's state or place in the tree as it publishes the element.

use super::element::Element;
use super::node::Node;
use super::node::NodeCell;
use super::node_class::NODE_CLASS_ID_COUNT;
use super::node_class::NodeClassId;
use super::strings::units_equal_ascii;
use crate::css::style::bridge::element_adjustment_fact as adjustment;
use crate::css::style::bridge::element_construction_fact as construction;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::layout::math_formatting_context::MathLayoutKind;

crate::stage::main_thread_ffi_entries!(without_host);

/// The facts of an element: its element style adjustment facts (see `element_adjustment_fact`) and its construction
/// facts (see `element_construction_fact`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Facts {
    pub(crate) adjustment: u32,
    pub(crate) construction: u32,
}

/// The facts of a class of elements.
#[derive(Clone, Copy)]
struct ClassFacts {
    /// The facts every element of the class has.
    facts: Facts,
    /// The facts that the local name of an element of the class decides, for a class whose elements go by more than
    /// one name.
    by_name: Option<fn(Element<'_>) -> Facts>,
}

impl ClassFacts {
    const NONE: Self = Self::of(0, 0);

    const fn of(adjustment: u32, construction: u32) -> Self {
        Self {
            facts: Facts {
                adjustment,
                construction,
            },
            by_name: None,
        }
    }

    const fn adjustment(adjustment: u32) -> Self {
        Self::of(adjustment, 0)
    }

    const fn construction(construction: u32) -> Self {
        Self::of(0, construction)
    }

    const fn by_name(adjustment: u32, by_name: fn(Element<'_>) -> Facts) -> Self {
        Self {
            by_name: Some(by_name),
            ..Self::adjustment(adjustment)
        }
    }
}

// https://html.spec.whatwg.org/multipage/rendering.html#concept-rendering-elements-with-margins
// The elements with default margins are the following elements: blockquote, dir, dl, h1, h2, h3, h4, h5, h6, listing,
// menu, ol, p, plaintext, pre, ul, xmp.
// AD-HOC: Only the block-end margins of p, and of the elements laid out as preformatted text, are quirky. See
//         https://github.com/whatwg/html/issues/10296.
const QUIRKY_BLOCK_START_MARGIN: u32 = construction::HAS_QUIRKY_BLOCK_START_MARGIN;
const QUIRKY_BLOCK_MARGINS: u32 =
    construction::HAS_QUIRKY_BLOCK_START_MARGIN | construction::HAS_QUIRKY_BLOCK_END_MARGIN;

// https://drafts.csswg.org/css-display-3/#unbox-svg
// - All other SVG container elements that are also renderable elements
// - SVG text content child elements
// - <use>
//     display: contents strips the element from the formatting tree, and hoists its contents up to display in its
//     place. These contents include the shadow-DOM content for use.
// - any other SVG elements
//     display: contents computes to display: none.
// NB: An <svg> element is the container every other SVG element requires, and only an <svg> element can be positioned.
const SVG_ELEMENT: u32 = adjustment::IS_SVG_ELEMENT
    | adjustment::REQUIRES_SVG_CONTAINER
    | adjustment::FORCE_POSITION_STATIC
    | adjustment::DISALLOW_DISPLAY_CONTENTS;
const SVG_GRAPHICS_ELEMENT: u32 = SVG_ELEMENT | adjustment::IS_SVG_GRAPHICS_ELEMENT;
/// An SVG graphics element that display: contents unboxes: a, g, switch, textPath, tspan and use.
const UNBOXABLE_SVG_GRAPHICS_ELEMENT: u32 = SVG_GRAPHICS_ELEMENT & !adjustment::DISALLOW_DISPLAY_CONTENTS;

/// An element that display: contents computes to display: none for.
const DISALLOW_DISPLAY_CONTENTS: u32 = adjustment::DISALLOW_DISPLAY_CONTENTS;

/// The classes that are listed, in the order of their ids, which puts each class after those it derives from.
const LISTED_CLASSES: &[(NodeClassId, ClassFacts)] = &[
    (NodeClassId::HTMLElement, ClassFacts::by_name(0, html_element_facts)),
    (NodeClassId::HTMLBRElement, ClassFacts::adjustment(adjustment::IS_BR)),
    (
        NodeClassId::HTMLBodyElement,
        ClassFacts::adjustment(adjustment::IS_HTML_BODY_ELEMENT),
    ),
    (
        NodeClassId::HTMLButtonElement,
        ClassFacts::of(adjustment::IS_BUTTON, construction::USES_BUTTON_LAYOUT),
    ),
    (
        NodeClassId::HTMLCanvasElement,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS),
    ),
    (
        NodeClassId::HTMLDListElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::HTMLDirectoryElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::HTMLFrameSetElement,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS | adjustment::IS_HTML_FRAMESET_ELEMENT),
    ),
    (
        NodeClassId::HTMLHeadingElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::HTMLHtmlElement,
        ClassFacts::of(adjustment::IS_HTML_HTML_ELEMENT, construction::IS_HTML_HTML_ELEMENT),
    ),
    (
        NodeClassId::HTMLImageElement,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS),
    ),
    (
        NodeClassId::HTMLInputElement,
        ClassFacts::construction(construction::IS_HTML_INPUT_ELEMENT),
    ),
    (
        NodeClassId::HTMLMediaElement,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS | adjustment::REWRITE_INLINE_FLOW),
    ),
    (
        NodeClassId::HTMLMenuElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::HTMLMeterElement,
        ClassFacts::of(
            DISALLOW_DISPLAY_CONTENTS,
            construction::IS_HTML_PROGRESS_OR_METER_ELEMENT,
        ),
    ),
    (
        NodeClassId::HTMLOListElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::HTMLParagraphElement,
        ClassFacts::construction(QUIRKY_BLOCK_MARGINS),
    ),
    (
        NodeClassId::HTMLPreElement,
        ClassFacts::construction(QUIRKY_BLOCK_MARGINS),
    ),
    (
        NodeClassId::HTMLProgressElement,
        ClassFacts::of(
            DISALLOW_DISPLAY_CONTENTS,
            construction::IS_HTML_PROGRESS_OR_METER_ELEMENT,
        ),
    ),
    (NodeClassId::HTMLQuoteElement, ClassFacts::by_name(0, quote_facts)),
    (
        NodeClassId::HTMLSelectElement,
        ClassFacts::of(
            adjustment::REWRITE_INLINE_FLOW | adjustment::FORCE_LINE_HEIGHT_NORMAL,
            construction::IS_HTML_SELECT_ELEMENT,
        ),
    ),
    (
        NodeClassId::HTMLTableCellElement,
        ClassFacts::by_name(0, table_cell_facts),
    ),
    (
        NodeClassId::HTMLTableElement,
        ClassFacts::adjustment(adjustment::IS_TABLE),
    ),
    (
        NodeClassId::HTMLTextAreaElement,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS | adjustment::REWRITE_INLINE_FLOW),
    ),
    (
        NodeClassId::HTMLUListElement,
        ClassFacts::construction(QUIRKY_BLOCK_START_MARGIN),
    ),
    (
        NodeClassId::NavigableContainer,
        ClassFacts::adjustment(DISALLOW_DISPLAY_CONTENTS),
    ),
    // https://drafts.csswg.org/css-display-3/#unbox-mathml
    // For all MathML elements, display: contents computes to display: none.
    (
        NodeClassId::MathMLElement,
        ClassFacts::by_name(adjustment::IS_MATHML | DISALLOW_DISPLAY_CONTENTS, mathml_element_facts),
    ),
    (NodeClassId::SVGElement, ClassFacts::adjustment(SVG_ELEMENT)),
    (
        NodeClassId::SVGGraphicsElement,
        ClassFacts::adjustment(SVG_GRAPHICS_ELEMENT),
    ),
    (
        NodeClassId::SVGAElement,
        ClassFacts::adjustment(UNBOXABLE_SVG_GRAPHICS_ELEMENT),
    ),
    (
        NodeClassId::SVGClipPathElement,
        ClassFacts::adjustment(SVG_GRAPHICS_ELEMENT | adjustment::IS_SVG_CLIP_PATH_ELEMENT),
    ),
    (
        NodeClassId::SVGForeignObjectElement,
        ClassFacts::adjustment(SVG_GRAPHICS_ELEMENT | adjustment::IS_SVG_FOREIGN_OBJECT_ELEMENT),
    ),
    (
        NodeClassId::SVGGElement,
        ClassFacts::adjustment(UNBOXABLE_SVG_GRAPHICS_ELEMENT),
    ),
    (
        NodeClassId::SVGGeometryElement,
        ClassFacts::of(
            SVG_GRAPHICS_ELEMENT,
            construction::IS_SVG_GEOMETRY_ELEMENT | construction::IS_SVG_CLIP_PATH_CONTENT_ELEMENT,
        ),
    ),
    (
        NodeClassId::SVGMaskElement,
        ClassFacts::adjustment(SVG_GRAPHICS_ELEMENT | adjustment::IS_SVG_MASK_ELEMENT),
    ),
    (
        NodeClassId::SVGSVGElement,
        ClassFacts::adjustment(
            adjustment::IS_SVG_ELEMENT | adjustment::IS_SVG_GRAPHICS_ELEMENT | adjustment::IS_SVG_CONTAINER,
        ),
    ),
    (
        NodeClassId::SVGSwitchElement,
        ClassFacts::adjustment(UNBOXABLE_SVG_GRAPHICS_ELEMENT | adjustment::IS_SVG_SWITCH_ELEMENT),
    ),
    (
        NodeClassId::SVGTextPathElement,
        ClassFacts::adjustment(UNBOXABLE_SVG_GRAPHICS_ELEMENT),
    ),
    (
        NodeClassId::SVGTSpanElement,
        ClassFacts::adjustment(UNBOXABLE_SVG_GRAPHICS_ELEMENT),
    ),
    (
        NodeClassId::SVGTextElement,
        ClassFacts::of(SVG_GRAPHICS_ELEMENT, construction::IS_SVG_CLIP_PATH_CONTENT_ELEMENT),
    ),
    (
        NodeClassId::SVGUseElement,
        ClassFacts::of(
            UNBOXABLE_SVG_GRAPHICS_ELEMENT,
            construction::IS_SVG_CLIP_PATH_CONTENT_ELEMENT,
        ),
    ),
    (
        NodeClassId::SVGPatternElement,
        ClassFacts::adjustment(SVG_ELEMENT | adjustment::IS_SVG_PATTERN_ELEMENT),
    ),
];

static ELEMENT_KIND_FACTS: [ClassFacts; NODE_CLASS_ID_COUNT] = {
    let mut table = [ClassFacts::NONE; NODE_CLASS_ID_COUNT];
    let mut listed = 0;
    while listed < LISTED_CLASSES.len() {
        let (class, facts) = LISTED_CLASSES[listed];
        assert!(
            listed == 0 || LISTED_CLASSES[listed - 1].0.index() < class.index(),
            "LISTED_CLASSES must be in the order of the class ids"
        );
        // NB: The classes that derive from a class have the ids right after its own, and those listed after it
        //     overwrite the facts of their own.
        let mut index = class.index();
        while index <= class.last_descendant().index() {
            table[index] = facts;
            index += 1;
        }
        listed += 1;
    }
    table
};

/// The facts that the local name of an HTML element decides, for the classes whose elements go by many names.
fn html_element_facts(element: Element<'_>) -> Facts {
    let name = element.local_name().units();
    if units_equal_ascii(name, "wbr") {
        return Facts {
            adjustment: adjustment::IS_WBR,
            construction: 0,
        };
    }
    if units_equal_ascii(name, "plaintext") {
        return Facts {
            adjustment: 0,
            construction: QUIRKY_BLOCK_MARGINS,
        };
    }
    // NB: An HTML element by the name of th in another case is no table cell, but still takes the th style
    //     adjustments.
    if equals_ignoring_case(name, "th") {
        return Facts {
            adjustment: adjustment::IS_TH,
            construction: 0,
        };
    }
    Facts::default()
}

fn quote_facts(element: Element<'_>) -> Facts {
    Facts {
        adjustment: 0,
        construction: match units_equal_ascii(element.local_name().units(), "blockquote") {
            true => QUIRKY_BLOCK_START_MARGIN,
            false => 0,
        },
    }
}

fn table_cell_facts(element: Element<'_>) -> Facts {
    Facts {
        adjustment: match units_equal_ascii(element.local_name().units(), "th") {
            true => adjustment::IS_TH,
            false => 0,
        },
        construction: 0,
    }
}

/// The layout algorithms that MathML elements' local names select.
const MATH_LAYOUT_KINDS: &[(&str, MathLayoutKind)] = &[
    ("math", MathLayoutKind::Math),
    ("mtext", MathLayoutKind::Mtext),
    ("mi", MathLayoutKind::Token),
    ("mn", MathLayoutKind::Token),
    ("ms", MathLayoutKind::Token),
    ("annotation", MathLayoutKind::Token),
    ("annotation-xml", MathLayoutKind::Token),
    ("mo", MathLayoutKind::Mo),
    ("mspace", MathLayoutKind::Mspace),
    ("mfrac", MathLayoutKind::Mfrac),
    ("msqrt", MathLayoutKind::Msqrt),
    ("mroot", MathLayoutKind::Mroot),
    ("msub", MathLayoutKind::Msub),
    ("msup", MathLayoutKind::Msup),
    ("msubsup", MathLayoutKind::Msubsup),
    ("munder", MathLayoutKind::Munder),
    ("mover", MathLayoutKind::Mover),
    ("munderover", MathLayoutKind::Munderover),
    ("mmultiscripts", MathLayoutKind::Mmultiscripts),
    ("mprescripts", MathLayoutKind::Mprescripts),
    ("none", MathLayoutKind::None),
    ("mpadded", MathLayoutKind::Mpadded),
];

fn mathml_element_facts(element: Element<'_>) -> Facts {
    let name = element.local_name().units();
    let mut adjustment = 0;
    if units_equal_ascii(name, "mtable") {
        adjustment |= adjustment::IS_MATHML_MTABLE;
    }
    if equals_ignoring_case(name, "mtr") {
        adjustment |= adjustment::IS_MATHML_MTR;
    }
    if equals_ignoring_case(name, "mtd") {
        adjustment |= adjustment::IS_MATHML_MTD;
    }
    // https://w3c.github.io/mathml-core/#new-display-math-value
    // Unknown MathML elements behave the same as the <mrow> element.
    let layout_kind = MATH_LAYOUT_KINDS
        .iter()
        .find(|(candidate, _)| units_equal_ascii(name, candidate))
        .map_or(MathLayoutKind::Mrow, |&(_, kind)| kind);
    Facts {
        adjustment,
        construction: (layout_kind as u32) << construction::MATHML_LAYOUT_KIND_SHIFT,
    }
}

pub(crate) fn kind_facts(element: Element<'_>) -> Facts {
    let class_facts = &ELEMENT_KIND_FACTS[element.node().class_id().index()];
    let Some(by_name) = class_facts.by_name else {
        return class_facts.facts;
    };
    let named = by_name(element);
    Facts {
        adjustment: class_facts.facts.adjustment | named.adjustment,
        construction: class_facts.facts.construction | named.construction,
    }
}

/// The element style adjustment facts that the box type transformation reads.
const BOX_TYPE_ADJUSTMENT_FACTS: u32 = adjustment::IS_BR
    | adjustment::IS_WBR
    | adjustment::DISALLOW_DISPLAY_CONTENTS
    | adjustment::REWRITE_INLINE_FLOW
    | adjustment::IS_BUTTON
    | adjustment::FORCE_LINE_HEIGHT_NORMAL
    | adjustment::IS_TABLE
    | adjustment::FORCE_POSITION_STATIC
    | adjustment::IS_MATHML
    | adjustment::IS_MATHML_MTABLE
    | adjustment::IS_MATHML_MTR
    | adjustment::IS_MATHML_MTD
    | adjustment::IS_TH;

/// The facts that the class of an element decides of it, as C++ publishes them.
#[repr(C)]
pub struct FfiElementKindFacts {
    /// The element style adjustment facts.
    pub adjustment_facts: u32,
    /// Those of the element style adjustment facts that the box type transformation reads.
    pub box_type_adjustment_facts: u32,
    /// The construction facts.
    pub construction_facts: u32,
}

/// The facts that the class of `element` decides of it.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_kind_facts(element: &NodeCell) -> FfiElementKindFacts {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { Node::from_cell(element, &main_thread) }
        .as_element()
        .expect("only an element has kind facts");
    let facts = kind_facts(element);
    FfiElementKindFacts {
        adjustment_facts: facts.adjustment,
        box_type_adjustment_facts: facts.adjustment & BOX_TYPE_ADJUSTMENT_FACTS,
        construction_facts: facts.construction,
    }
}

// The categories of HTML elements that the class of an element puts it in, a bit each in the class's entry of
// ladybird_html_element_categories, which C++ reads through HTML::HTMLElement. A form-associated custom element is
// in the categories its custom element definition puts it in, which C++ adds; its class has none of these bits.
// https://html.spec.whatwg.org/multipage/forms.html#categories

/// Whether the class is form-associated.
/// https://html.spec.whatwg.org/multipage/forms.html#form-associated-element
pub const HTML_ELEMENT_IS_FORM_ASSOCIATED: u8 = 1 << 0;
/// Whether the class is listed.
/// https://html.spec.whatwg.org/multipage/forms.html#category-listed
pub const HTML_ELEMENT_IS_LISTED: u8 = 1 << 1;
/// Whether the class is submittable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-submit
pub const HTML_ELEMENT_IS_SUBMITTABLE: u8 = 1 << 2;
/// Whether the class is resettable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-reset
pub const HTML_ELEMENT_IS_RESETTABLE: u8 = 1 << 3;
/// Whether the class is autocapitalize-and-autocorrect inheriting.
/// https://html.spec.whatwg.org/multipage/forms.html#category-autocapitalize
pub const HTML_ELEMENT_IS_AUTOCAPITALIZE_AND_AUTOCORRECT_INHERITING: u8 = 1 << 4;
/// Whether the class is labelable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-label
pub const HTML_ELEMENT_IS_LABELABLE: u8 = 1 << 5;
/// Whether the class is a devolvable widget.
/// https://drafts.csswg.org/css-ui/#devolvable
pub const HTML_ELEMENT_IS_DEVOLVABLE_WIDGET: u8 = 1 << 6;
/// Whether the class is that of input elements, whose type attribute decides whether they are labelable and devolvable
/// widgets, which C++ works out from it.
pub const HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE: u8 = 1 << 7;

const FORM_ASSOCIATED: u8 = HTML_ELEMENT_IS_FORM_ASSOCIATED;
const LISTED: u8 = FORM_ASSOCIATED | HTML_ELEMENT_IS_LISTED;
const SUBMITTABLE: u8 = HTML_ELEMENT_IS_SUBMITTABLE;
const RESETTABLE: u8 = HTML_ELEMENT_IS_RESETTABLE;
const AUTOCAPITALIZE_INHERITING: u8 = HTML_ELEMENT_IS_AUTOCAPITALIZE_AND_AUTOCORRECT_INHERITING;
const LABELABLE: u8 = HTML_ELEMENT_IS_LABELABLE;
const DEVOLVABLE: u8 = HTML_ELEMENT_IS_DEVOLVABLE_WIDGET;

/// The classes in categories, in the order of their ids. A class is in the categories listed for it, and those of the
/// class it derives from are not its own.
const CATEGORIZED_CLASSES: &[(NodeClassId, u8)] = &[
    // https://html.spec.whatwg.org/multipage/rendering.html#the-button-element-2:button-layout-2
    // https://html.spec.whatwg.org/multipage/rendering.html#button-layout
    // When an element uses button layout, it is a devolvable widget [...]
    (
        NodeClassId::HTMLButtonElement,
        LISTED | SUBMITTABLE | AUTOCAPITALIZE_INHERITING | LABELABLE | DEVOLVABLE,
    ),
    (NodeClassId::HTMLFieldSetElement, LISTED | AUTOCAPITALIZE_INHERITING),
    (NodeClassId::HTMLImageElement, FORM_ASSOCIATED),
    (
        NodeClassId::HTMLInputElement,
        LISTED | SUBMITTABLE | RESETTABLE | AUTOCAPITALIZE_INHERITING | HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE,
    ),
    // https://html.spec.whatwg.org/multipage/rendering.html#the-meter-element-2
    // The meter element is a devolvable widget.
    (NodeClassId::HTMLMeterElement, LABELABLE | DEVOLVABLE),
    (
        NodeClassId::HTMLOutputElement,
        LISTED | RESETTABLE | AUTOCAPITALIZE_INHERITING | LABELABLE,
    ),
    // https://html.spec.whatwg.org/multipage/rendering.html#the-progress-element-2
    // The progress element is a devolvable widget.
    (NodeClassId::HTMLProgressElement, LABELABLE | DEVOLVABLE),
    // https://html.spec.whatwg.org/multipage/rendering.html#the-select-element-2
    // When the element renders as a list box, it is a devolvable widget [...]
    // When the element renders as a drop-down box, it is a devolvable widget [...]
    (
        NodeClassId::HTMLSelectElement,
        LISTED | SUBMITTABLE | RESETTABLE | AUTOCAPITALIZE_INHERITING | LABELABLE | DEVOLVABLE,
    ),
    // https://html.spec.whatwg.org/multipage/rendering.html#the-textarea-element-2
    // The textarea element is a devolvable widget [...]
    (
        NodeClassId::HTMLTextAreaElement,
        LISTED | SUBMITTABLE | RESETTABLE | AUTOCAPITALIZE_INHERITING | LABELABLE | DEVOLVABLE,
    ),
    (NodeClassId::HTMLObjectElement, LISTED),
];

/// The categories of HTML elements that each class of nodes puts its elements in, by class id, see
/// HTML_ELEMENT_IS_FORM_ASSOCIATED and the bits after it.
#[unsafe(no_mangle)]
pub static ladybird_html_element_categories: [u8; NODE_CLASS_ID_COUNT] = {
    let mut table = [0; NODE_CLASS_ID_COUNT];
    let mut listed = 0;
    while listed < CATEGORIZED_CLASSES.len() {
        let (class, categories) = CATEGORIZED_CLASSES[listed];
        assert!(
            listed == 0 || CATEGORIZED_CLASSES[listed - 1].0.index() < class.index(),
            "CATEGORIZED_CLASSES must be in the order of the class ids"
        );
        table[class.index()] = categories;
        listed += 1;
    }
    table
};
