/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a node that is no document, and making the node again.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::{Snapshot, SnapshotFlags, SnapshotInParts, Writer};

use crate::dom::attr::for_each_attribute_node;
use crate::dom::attributes::synchronize_attribute;
use crate::dom::bindings::{
    OnMainThreadByContract, main_thread_and_node, may_run_script_and_node, wrappable_main_world_wrapper_is_preserved,
};
use crate::dom::element::inline_style_declarations;
use crate::dom::element_core::*;
use crate::dom::element_factory::{ElementRegistry, create_an_uncustomized_element, with_qualified_name};
use crate::dom::element_interface::{html_element_interface, mathml_element_interface, svg_element_interface};
use crate::dom::inline_style::style_attribute_index;
use crate::dom::loaded_page::{SavedAttribute, can_have_element};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::*;
use crate::dom::node_objects;
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_link_element::SavedLinkElement;
use crate::dom::page_snapshot::saved_script_element::SavedScriptElement;
use crate::dom::page_snapshot::saved_style_element::SavedStyleSheet;
use crate::dom::prefix::*;
use crate::dom::rare_extras::rare_extras;
use crate::html::gauges::{MeterCore, ProgressCore, has_fill_of_earlier_range};
use crate::html::hyperlink::{AnchorCore, AreaCore, rel_list_if_any};
use crate::html::link::LinkCore;
use crate::html::script::ScriptCore;
use crate::html::style_element::StyleCore;
use crate::namespace;
use crate::stage::{MainThread, OnMainThread};
use crate::svg::animation::saved_timeline::SavedTimeline;

/// What a node is from the start, which its head in the file has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeToMake {
    Element {
        namespace: Option<Utf16FlyString>,
        prefix: Option<Utf16FlyString>,
        local_name: Utf16FlyString,
    },
    Text(Utf16String),
    CDATASection(Utf16String),
    Comment(Utf16String),
    ProcessingInstruction {
        target: Utf16FlyString,
        data: Utf16String,
    },
    DocumentType {
        name: Utf16FlyString,
        public_id: Utf16String,
        system_id: Utf16String,
    },
    DocumentFragment,
}

/// What an element has besides what every node has.
#[derive(Snapshot)]
pub struct SavedElement {
    #[snapshot("attributes")]
    pub attributes: Vec<SavedAttribute>,
    #[snapshot("link")]
    pub link: Option<SavedLinkElement>,
    #[snapshot("script")]
    pub script: Option<SavedScriptElement>,
    #[snapshot("style sheet")]
    pub style_sheet: Option<SavedStyleSheet>,
    #[snapshot("SVG timeline")]
    pub svg_timeline: Option<SavedTimeline>,
}

/// The classes of elements of which files have everything, besides those of SVG and MathML. Besides what every element
/// has, these have no state, or one that refuse_elements_that_files_lack() asks.
const CLASSES_OF_SAVED_ELEMENTS: &[NodeClassId] = &[
    NodeClassId::Element,
    NodeClassId::HTMLElement,
    NodeClassId::HTMLAnchorElement,
    NodeClassId::HTMLAreaElement,
    NodeClassId::HTMLBRElement,
    NodeClassId::HTMLBaseElement,
    NodeClassId::HTMLBodyElement,
    NodeClassId::HTMLDListElement,
    NodeClassId::HTMLDataElement,
    NodeClassId::HTMLDivElement,
    NodeClassId::HTMLFontElement,
    NodeClassId::HTMLHRElement,
    NodeClassId::HTMLHeadElement,
    NodeClassId::HTMLHeadingElement,
    NodeClassId::HTMLHtmlElement,
    NodeClassId::HTMLLIElement,
    NodeClassId::HTMLLabelElement,
    NodeClassId::HTMLLegendElement,
    NodeClassId::HTMLLinkElement,
    NodeClassId::HTMLMapElement,
    NodeClassId::HTMLMenuElement,
    NodeClassId::HTMLMetaElement,
    NodeClassId::HTMLMeterElement,
    NodeClassId::HTMLModElement,
    NodeClassId::HTMLOListElement,
    NodeClassId::HTMLParagraphElement,
    NodeClassId::HTMLPreElement,
    NodeClassId::HTMLProgressElement,
    NodeClassId::HTMLQuoteElement,
    NodeClassId::HTMLScriptElement,
    NodeClassId::HTMLSpanElement,
    NodeClassId::HTMLStyleElement,
    NodeClassId::HTMLTableCaptionElement,
    NodeClassId::HTMLTableCellElement,
    NodeClassId::HTMLTableColElement,
    NodeClassId::HTMLTableElement,
    NodeClassId::HTMLTableRowElement,
    NodeClassId::HTMLTableSectionElement,
    NodeClassId::HTMLTimeElement,
    NodeClassId::HTMLTitleElement,
    NodeClassId::HTMLUListElement,
    NodeClassId::HTMLUnknownElement,
];

// NB: The SVG elements that files lack say so with their steps, see can_have_element().
fn is_class_of_saved_elements(class: NodeClassId) -> bool {
    class.is_a(NodeClassId::SVGElement)
        || class.is_a(NodeClassId::MathMLElement)
        || CLASSES_OF_SAVED_ELEMENTS.contains(&class)
}

/// Refuses the page for an element that the file could not make again as it is, for reasons that none of the fields of
/// its core can tell.
///
/// # Safety
///
/// The call must be made on the main thread.
pub(super) unsafe fn refuse_elements_that_files_lack(element: NodeRef, writer: &mut Writer<'_>) {
    // SAFETY: Guaranteed by the caller.
    let cx = unsafe { OnMainThreadByContract::new() };
    let main_thread = &MainThread::of(cx);
    let core = element.element_core().expect("the caller has an element");
    let class = element.class_id();
    if element
        .shadow_root()
        .is_some_and(|root| !root.is_user_agent_internal_shadow_root())
    {
        writer.refuse("a shadow root");
    } else if !is_class_of_saved_elements(class) || !can_have_element(cx, element.cell()) {
        let name = core.qualified_name().parts().local_name().to_fly_string();
        writer.refuse(format!("the element {}", name.to_utf8()));
        return;
    }
    // SAFETY: These are the payloads of the classes.
    unsafe {
        match class {
            NodeClassId::HTMLAnchorElement => element.payload::<AnchorCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLAreaElement => element.payload::<AreaCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLLinkElement => element.payload::<LinkCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLMeterElement => element.payload::<MeterCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLProgressElement => element.payload::<ProgressCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLScriptElement => element.payload::<ScriptCore>().refuse_what_files_lack(writer),
            NodeClassId::HTMLStyleElement => element.payload::<StyleCore>().refuse_what_files_lack(writer),
            _ => {}
        }
    }
    if class == NodeClassId::HTMLMeterElement && has_fill_of_earlier_range(main_thread, element) {
        writer.refuse("a meter that has lost its range");
    }
    if let Some(svg_element) = element.svg_element_state() {
        svg_element.refuse_what_files_lack(writer);
    } else if core.class_state() != 0 {
        writer.refuse("a state that only some classes of elements have");
    }
    if core.custom_element_state() != CUSTOM_ELEMENT_STATE_UNCUSTOMIZED {
        writer.refuse("an element that awaits its definition as a custom element");
    }
    if core.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY == 0 {
        writer.refuse("an element with another custom element registry than its document");
    }
    // NB: The user agent gives the elements of some documents such a style.
    if !core.style_attribute_is_dirty()
        && style_attribute_index(core).is_none()
        && inline_style_declarations(main_thread, element).is_some_and(|style| !style.is_empty())
    {
        writer.refuse("an inline style that no attribute has");
    }
    // NB: The element makes its Attr nodes again, and one that script has refuses the page itself.
    for_each_attribute_node(element, |attribute| {
        // SAFETY: An Attr node is a live node, and nothing changes it meanwhile.
        let has_more_than_attribute = unsafe {
            wrappable_main_world_wrapper_is_preserved(NonNull::from(attribute.cell()).cast())
                || prefix_of::<NodePrefix, _>(attribute.cell()).has_data_of_few_nodes()
        };
        if has_more_than_attribute {
            writer.refuse("an Attr node that script has changed");
        }
    });
}

/// The objects that attributes of the node return each time, as far as it has made them: its childNodes, children and
/// attributes, its classList, style and dataset, and so on. Each of them only shows something of the node, so the
/// attribute makes it again, and only what script has put on it is missing then.
pub fn objects_of_attributes(cx: impl OnMainThread, node: &NodeCell) -> Vec<NonNull<c_void>> {
    let (_, node) = main_thread_and_node(cx, node);
    let mut objects = Vec::new();
    if let Some(data) = node.rare_data().get() {
        objects.extend(data.child_nodes.get());
        objects.extend(data.children.get());
        objects.extend(data.element.class_list.get().map(|list| list.cell()));
    }
    if let Some(extras) = rare_extras(node) {
        objects.extend(extras.collections.cells());
        if let Some(rarer) = extras.rarer() {
            objects.extend(rarer.reflected_objects.objects_of_attributes());
        }
    }
    let inline_style = node.element_core().and_then(|core| core.inline_style().get());
    objects.extend(inline_style.map(|style| style.cell()));
    objects.extend(node.attribute_map_cell().map(NonNull::cast));
    objects.extend(rel_list_if_any(node).map(|list| list.cell()));
    objects
}

fn data_of(node: NodeRef) -> Utf16String {
    // SAFETY: The caller has a node with character data, which starts with the prefix.
    unsafe { prefix_of::<CharacterDataPrefix, _>(node.cell()) }
        .core
        .data()
        .to_utf16_string()
}

impl NodeToMake {
    /// None for a node that no file can have yet: a document, which is never made for its record, a shadow root, or an
    /// Attr node.
    pub fn of(cx: impl OnMainThread, node: &NodeCell) -> Option<Self> {
        let (_, node) = main_thread_and_node(cx, node);
        Some(match node.node_type() {
            NodeType::ELEMENT_NODE => {
                let name = node.element_core()?.qualified_name().parts();
                Self::Element {
                    namespace: name.namespace().map(|namespace| namespace.to_fly_string()),
                    prefix: name.prefix().map(|prefix| prefix.to_fly_string()),
                    local_name: name.local_name().to_fly_string(),
                }
            }
            NodeType::TEXT_NODE => Self::Text(data_of(node)),
            NodeType::CDATA_SECTION_NODE => Self::CDATASection(data_of(node)),
            NodeType::COMMENT_NODE => Self::Comment(data_of(node)),
            NodeType::PROCESSING_INSTRUCTION_NODE => Self::ProcessingInstruction {
                target: node.processing_instruction_core()?.target().to_fly_string(),
                data: data_of(node),
            },
            NodeType::DOCUMENT_TYPE_NODE => {
                let core = node.document_type_core()?;
                Self::DocumentType {
                    name: core.name().to_fly_string(),
                    public_id: core.public_id().to_utf16_string(),
                    system_id: core.system_id().to_utf16_string(),
                }
            }
            NodeType::DOCUMENT_FRAGMENT_NODE if !node.is_shadow_root() => Self::DocumentFragment,
            _ => return None,
        })
    }

    /// Makes the node, which is in no tree yet and has no attributes, for `document`. Runs no script.
    pub fn make(self, cx: impl OnMainThread, document: &NodeCell) -> NodeRef {
        let (mut main_thread, document) = may_run_script_and_node(cx, document);
        let main_thread = &mut main_thread;
        match self {
            Self::Element {
                namespace,
                prefix,
                local_name,
            } => with_qualified_name(
                main_thread,
                &local_name,
                prefix.as_ref(),
                namespace.as_ref(),
                |main_thread, name| {
                    let is = |other: &Utf16FlyString| namespace.as_ref() == Some(other);
                    let interface = if is(&namespace::HTML) {
                        html_element_interface(name.local_name())
                    } else if is(&namespace::SVG) {
                        svg_element_interface(name.local_name())
                    } else if is(&namespace::MATHML) {
                        mathml_element_interface(name.local_name())
                    } else {
                        NodeClassId::Element
                    };
                    let registry = ElementRegistry::of_document(document);
                    create_an_uncustomized_element(main_thread, document, interface.into(), name, registry)
                },
            ),
            Self::Text(data) => node_objects::create_text(main_thread, document, data),
            Self::CDATASection(data) => node_objects::create_cdata_section(main_thread, document, data),
            Self::Comment(data) => node_objects::create_comment(main_thread, document, data),
            Self::ProcessingInstruction { target, data } => {
                node_objects::create_processing_instruction(main_thread, document, data, target)
            }
            Self::DocumentType {
                name,
                public_id,
                system_id,
            } => node_objects::create_document_type(main_thread, document, name, public_id, system_id),
            Self::DocumentFragment => node_objects::create_document_fragment(main_thread, document),
        }
    }
}

impl SavedElement {
    /// None for a node that is no element. NB: Script can't tell that this writes what it changed about the inline style
    /// to the style attribute.
    pub fn of(cx: impl OnMainThread, node: &NodeCell) -> Option<Self> {
        let (mut main_thread, element) = main_thread_and_node(cx, node);
        let core = element.element_core()?;
        synchronize_attribute(&mut main_thread, element, || true);
        let attributes = core.attributes().iter().map(|attribute| {
            let name = attribute.name().parts();
            SavedAttribute {
                namespace: name.namespace().map(|namespace| namespace.to_fly_string()),
                prefix: name.prefix().map(|prefix| prefix.to_fly_string()),
                local_name: name.local_name().to_fly_string(),
                value: attribute.value().to_utf16_string(),
            }
        });
        Some(Self {
            attributes: attributes.collect(),
            link: SavedLinkElement::of(element),
            script: SavedScriptElement::of(element),
            style_sheet: SavedStyleSheet::of(element),
            svg_timeline: SavedTimeline::of(element),
        })
    }
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum NodeFlags {
    #[snapshot(made_again = "as the node is inserted")]
    IsConnected = NODE_IS_CONNECTED,
    #[snapshot(made_again = "from contenteditable attributes, and designMode refuses its document")]
    InEditableSubtree = NODE_IN_EDITABLE_SUBTREE,
    #[snapshot(refused = "a MutationObserver that observes a node")]
    HasRegisteredObservers = NODE_HAS_REGISTERED_OBSERVERS,
    #[snapshot(refused = "a shadow root")]
    IsClosedShadowRoot = NODE_IS_CLOSED_SHADOW_ROOT,
    #[snapshot(waits_for = "steps that insert nodes")]
    AwaitsConnectionSteps = NODE_AWAITS_CONNECTION_STEPS,
    #[snapshot(refused = "the text of a password")]
    IsPasswordInputText = NODE_IS_PASSWORD_INPUT_TEXT,
    #[snapshot(refused = "a picture element")]
    IsSourceInPicture = NODE_IS_SOURCE_IN_PICTURE,
    #[snapshot(made_again = "as the spelling is checked again")]
    HasSpellingMarkers = NODE_HAS_SPELLING_MARKERS,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum ElementFlags {
    #[snapshot(made_again = "as the element is made")]
    UsesDocumentGlobalCustomElementRegistry = ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY,
    #[snapshot(refused = "a custom element")]
    IsFormAssociatedCustom = ELEMENT_IS_FORM_ASSOCIATED_CUSTOM,
    #[snapshot(made_again = "as style runs again")]
    IsInert = ELEMENT_IS_INERT,
    #[snapshot(made_again = "from the contenteditable attribute")]
    HasContentEditableState = ELEMENT_HAS_CONTENT_EDITABLE_STATE,
    #[snapshot(made_again = "as style runs again")]
    MayHaveSyntheticPseudoElements = ELEMENT_MAY_HAVE_SYNTHETIC_PSEUDO_ELEMENTS,
    #[snapshot(refused = "a custom element")]
    IsCustom = ELEMENT_IS_CUSTOM,
    #[snapshot(made_again = "as style runs again")]
    ChildStyleUsesTreeCountingFunction = ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION,
    #[snapshot(made_again = "as style runs again")]
    InitialStyleFeaturesPending = ELEMENT_INITIAL_STYLE_FEATURES_PENDING,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum ElementExtraFlags {
    #[snapshot(made_again = "by its attribute, see objects_of_attributes()")]
    HasClassList = ELEMENT_EXTRA_HAS_CLASS_LIST,
    #[snapshot(refused = "an element in the top layer")]
    ContainedInTopLayer = ELEMENT_EXTRA_CONTAINED_IN_TOP_LAYER,
    #[snapshot(refused = "an element in the top layer")]
    InTopLayer = ELEMENT_EXTRA_IN_TOP_LAYER,
    #[snapshot(refused = "an element in the top layer")]
    RenderedInTopLayer = ELEMENT_EXTRA_RENDERED_IN_TOP_LAYER,
    #[snapshot(refused = "an element that fills the screen")]
    Fullscreen = ELEMENT_EXTRA_FULLSCREEN,
    #[snapshot(refused = "an element that fills the screen")]
    FullscreenWebkitRequest = ELEMENT_EXTRA_FULLSCREEN_WEBKIT_REQUEST,
    #[snapshot(made_again = "by their attributes, see objects_of_attributes()")]
    HasReflectedTokenLists = ELEMENT_EXTRA_HAS_REFLECTED_TOKEN_LISTS,
    #[snapshot(refused = "an object of an SVG element")]
    HasSvgReflectedObjects = ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum ElementStateFlags {
    #[snapshot(in_part = SavedElement::attributes)]
    StyleAttributeIsDirty = ELEMENT_STATE_STYLE_ATTRIBUTE_IS_DIRTY,
    #[snapshot(waits_for = "a click")]
    BeingActivated = ELEMENT_STATE_BEING_ACTIVATED,
    #[snapshot(made_again = "from the focused area")]
    MarkedOnFocusWithinChain = ELEMENT_STATE_MARKED_ON_FOCUS_WITHIN_CHAIN,
    #[snapshot(waits_for = "a parser that runs")]
    OpenInParser = ELEMENT_STATE_OPEN_IN_PARSER,
    #[snapshot(made_again = "as the attributes are appended, and the bindings refuse what fails the check")]
    StyleAttributeAwaitsContentSecurityPolicyCheck = ELEMENT_STATE_STYLE_ATTRIBUTE_AWAITS_CONTENT_SECURITY_POLICY_CHECK,
    #[snapshot(made_again = "as the page is laid out")]
    ProximityToTheViewportIsDetermined = ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED,
    #[snapshot(made_again = "as the page is laid out")]
    IsCloseToTheViewport = ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT,
    #[snapshot(waits_for = "a view transition")]
    CapturedInAViewTransition = ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(in crate::dom) enum HtmlElementStateFlags {
    #[snapshot(made_again = "from the contenteditable attribute")]
    FirstBitOfContentEditableState = HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK & 1,
    #[snapshot(made_again = "from the contenteditable attribute")]
    SecondBitOfContentEditableState = HTML_ELEMENT_STATE_CONTENT_EDITABLE_MASK & 2,
    #[snapshot(waits_for = "a click")]
    ClickInProgress = HTML_ELEMENT_STATE_CLICK_IN_PROGRESS,
    #[snapshot(refused = "a popover that is open")]
    PopoverShowing = HTML_ELEMENT_STATE_POPOVER_SHOWING,
    #[snapshot(waits_for = "a popover that opens or closes")]
    PopoverShowingOrHiding = HTML_ELEMENT_STATE_POPOVER_SHOWING_OR_HIDING,
}
