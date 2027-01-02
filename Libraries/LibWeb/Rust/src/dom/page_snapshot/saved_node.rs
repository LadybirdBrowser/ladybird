/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of a node that is no document, and making the node again.

use ak::{Utf16FlyString, Utf16String};
use libsnapshot_rust::{Snapshot, SnapshotFlags, Writer};

use crate::dom::attributes::synchronize_attribute;
use crate::dom::bindings::{main_thread_and_node, may_run_script_and_node};
use crate::dom::element_core::*;
use crate::dom::element_factory::{ElementRegistry, create_an_uncustomized_element, with_qualified_name};
use crate::dom::element_interface::{html_element_interface, mathml_element_interface, svg_element_interface};
use crate::dom::loaded_page::SavedAttribute;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::*;
use crate::dom::node_objects;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::*;
use crate::namespace;
use crate::stage::OnMainThread;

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
}

/// The classes of elements of which files have everything. Besides what every element has, these have nothing.
const CLASSES_OF_SAVED_ELEMENTS: [NodeClassId; 7] = [
    NodeClassId::HTMLBodyElement,
    NodeClassId::HTMLDivElement,
    NodeClassId::HTMLHeadElement,
    NodeClassId::HTMLHtmlElement,
    NodeClassId::HTMLParagraphElement,
    NodeClassId::HTMLSpanElement,
    NodeClassId::HTMLTitleElement,
];

/// Refuses the page for an element that has a state of its own which no file has.
pub(super) fn refuse_elements_of_other_classes(element: NodeRef, writer: &mut Writer<'_>) {
    if !CLASSES_OF_SAVED_ELEMENTS.contains(&element.class_id()) {
        let name = element
            .element_core()
            .map(|core| core.qualified_name().parts().local_name().to_fly_string().to_utf8());
        writer.refuse(format!("the element {}", name.unwrap_or_default()));
    }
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
    #[snapshot(refused = "the classList of an element")]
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
    #[snapshot(refused = "a DOMTokenList of an element")]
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
    #[snapshot(made_again = "as the attributes are appended, and a policy refuses its document")]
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
