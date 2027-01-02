/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The state of a node that Rust keeps in its node rare data: one allocation, which Rust makes as the node first keeps
//! something in it, and which its rare data owns, see rare_data.rs. It holds the collections the node
//! keeps (see collection.rs), the state of forms and form-associated elements (see html/form_owner.rs), the custom
//! element registry, definition and is value of elements (see html/custom_element_registry.rs), their custom element
//! reaction queues (see html/custom_element_reactions.rs), the pseudo-elements of elements (see pseudo_element.rs) and
//! the style state that few elements have (see element.rs), and behind one more pointer, the state that even fewer
//! nodes keep: the url of the SVG and MathML a elements (see html/hyperlink.rs), the explicitly set attr-elements and
//! the internal content attribute map of elements (see html/attr_associated.rs), the state of popovers and the popover
//! lists of documents (see html/popover.rs), the open dialogs lists of documents (see html/dialog.rs), the top layers
//! of documents (see top_layer.rs), the lists whose items documents are to number again (see
//! list_item_renumbering.rs), the lists of pending fullscreen events of documents (see fullscreen.rs), and the
//! constraint validation state of submittable elements (see html/constraint_validation.rs), the submission value and
//! the state of form-associated custom elements (see html/form_associated_custom_element.rs), the attached internals of
//! custom elements, the DOMTokenLists of the reflected IDL attributes of elements (see html/reflected_token_lists.rs)
//! and the objects that nodes keep once they made them, such as those of [SameObject] attributes (see
//! svg/reflected_objects.rs), the scripts that documents are going to execute (see html/script.rs), the lists of
//! speculative fetch URLs of documents (see html/speculative_html_parser.rs), the state of navigable containers (see
//! html/navigable_container.rs), the nonces of elements (see html/html_or_svg_element.rs), and the segmenters of Text
//! nodes (see character_data.rs). Most nodes have none of these, so a node spends no more than the one pointer of its
//! rare data on them.
//!
//! SVG elements and documents keep SvgExtras instead: the state of use and animation elements (see svg/use_element.rs
//! and svg/animation.rs) and of SVG script elements (see html/script.rs), and a pointer to the extras above. Text nodes
//! keep TextExtras, which start with their TextCore.
//!
//! The extras are freed with the rare data, as the node is destroyed, never in a finalizer.

use core::cell::Cell;
use core::cell::OnceCell;
use core::ffi::c_void;

use libgc_api::Trace;
use libsnapshot_rust::{SnapshotInParts, Writer};

use super::character_data::SegmentersField;
use super::collection::CachedCollections;
use super::collection::CollectionsByTagName;
use super::collection::CollectionsOfNamedElements;
use super::cssom_view::ElementScrollState;
use super::element::ElementStyleExtras;
use super::fullscreen::PendingFullscreenEventsField;
use super::list_item_renumbering::ListItemRenumbersField;
use super::node_class::NodeClassId;
use super::node_core::ElementMember;
use super::node_core::TextCore;
use super::node_ref::NodeRef;
use super::pseudo_element::PseudoElementsField;
use super::top_layer::TopLayerField;
use super::trace::WrappableMember;
use super::view_transition_tree::ViewTransitionField;
use super::weak_node::WeakNode;
use crate::css::scroll_state::DocumentScrollStateField;
use crate::css::style::element_parts::PartNamesField;
use crate::dom::inspector_overlays::InspectorOverlaysField;
use crate::html::attr_associated::AriaReferencesField;
use crate::html::attr_associated::ExplicitlySetAttrElements;
use crate::html::constraint_validation::ConstraintValidationState;
use crate::html::custom_element_reactions::CustomElementReactionQueueField;
use crate::html::custom_element_registry::CustomElementFields;
use crate::html::custom_states::CustomStatesField;
use crate::html::date_time_fields::DateTimeFieldsField;
use crate::html::dialog::DialogListsField;
use crate::html::document_followers::DocumentFollowersField;
use crate::html::focus::DocumentFocusField;
use crate::html::form_associated_custom_element::FormValuesField;
use crate::html::form_owner::FormAssociation;
use crate::html::form_owner::FormListsField;
use crate::html::fragment_scrolling::DocumentFragmentField;
use crate::html::html_canvas_element::CanvasContextField;
use crate::html::html_or_svg_element::NonceField;
use crate::html::hyperlink::HyperlinkUrlField;
use crate::html::input_extras::InputExtrasField;
use crate::html::marquee::PendingMarqueeFrames;
use crate::html::navigable_container::NavigableContainerField;
use crate::html::popover::PopoverField;
use crate::html::popover::PopoverListsField;
use crate::html::radio_button_group::RadioButtonGroupsField;
use crate::html::script::DocumentScriptsField;
use crate::html::script::SvgScriptCoreField;
use crate::html::speculative_html_parser::SpeculativeFetchUrlsField;
use crate::stage::MainThread;
use crate::svg::animation::SmilField;
use crate::svg::reflected_objects::ReflectedObjectsField;
use crate::svg::use_element::SvgUseField;
use crate::translation::DocumentTranslatorField;

/// A field of the rare data of a node that owns the extras of the node, or is null while it keeps nothing in them.
pub(super) struct RareExtrasField {
    /// The RareExtras of the node, or, with IS_SVG_EXTRAS set, the SvgExtras of an SVG element or a document, or, with
    /// IS_TEXT_EXTRAS set, the TextExtras of a Text node.
    extras: Cell<*mut c_void>,
}

/// The bit of a pointer to extras, whose address leaves it zero, that tells SvgExtras from RareExtras.
const IS_SVG_EXTRAS: usize = 1 << 0;
/// The bit of a pointer to extras, whose address leaves it zero, that tells TextExtras from RareExtras.
const IS_TEXT_EXTRAS: usize = 1 << 1;

impl Default for RareExtrasField {
    fn default() -> Self {
        Self {
            extras: Cell::new(core::ptr::null_mut()),
        }
    }
}

/// What the extras of an SVG element or a document hold beside the extras that any node can have.
// NB: These are apart from the others so that they cost other nodes nothing, and so that the many use elements a page
//     can have need no other extras.
#[derive(Default, SnapshotInParts)]
#[repr(align(8))]
pub(crate) struct SvgExtras {
    /// The element instances of an SVG element, the state of a use element, or the use elements of a document.
    #[snapshot(in_parts)]
    pub(crate) svg_use: SvgUseField,
    /// The state of an SVG animation element, the timeline of an outermost svg element, or what a document does for
    /// them.
    #[snapshot(in_parts)]
    pub(crate) smil: SmilField,
    /// The state of an SVG script element.
    #[snapshot(in_parts)]
    pub(crate) svg_script_core: SvgScriptCoreField,
    /// The extras that any node can have, from the first time the node keeps something in them.
    #[snapshot(in_parts)]
    extras: OnceCell<Box<RareExtras>>,
}

/// What the extras of a Text node hold beside the extras that any node can have.
// NB: A page can have many Text nodes that are assigned to a slot, and that need no other extras.
#[derive(Default, SnapshotInParts)]
#[repr(align(8))]
pub(super) struct TextExtras {
    #[snapshot(in_parts)]
    pub(super) core: TextCore,
    /// The extras that any node can have, from the first time the node keeps something in them.
    #[snapshot(in_parts)]
    extras: OnceCell<Box<RareExtras>>,
}

/// The extras that any node can have.
#[derive(Default, SnapshotInParts)]
#[repr(align(8))]
pub(crate) struct RareExtras {
    /// The collections the node keeps.
    #[snapshot(made_again = "by the attributes that return them, see objects_of_attributes()")]
    pub(super) collections: CachedCollections,
    /// The collections getElementsByTagName() returned.
    #[snapshot(made_again = "a cache, and a collection that script has refuses the page itself")]
    pub(super) collections_by_tag_name: OnceCell<Box<CollectionsByTagName>>,
    /// The form owner of a form-associated element, and its flags.
    #[snapshot(refused = "a form control")]
    pub(crate) form_association: FormAssociation,
    /// The lists of a form element, or of a document.
    #[snapshot(made_again = "as the nodes are inserted")]
    pub(crate) form_lists: FormListsField,
    /// The custom element registry, the custom element definition and the is value of an element.
    #[snapshot(in_parts)]
    pub(crate) custom_element: CustomElementFields,
    /// The custom element reaction queue of an element.
    // NB: Pages can have many custom elements that keep nothing else in their extras, so these are not among the rarer
    //     extras, whose allocation is much larger.
    #[snapshot(in_parts)]
    pub(crate) custom_element_reaction_queue: CustomElementReactionQueueField,
    /// The pseudo-elements of an element.
    #[snapshot(made_again = "as style runs again")]
    pub(super) pseudo_elements: PseudoElementsField,
    // NB: Pages can have many animated elements, so this is not among the rarer extras either.
    #[snapshot(in_parts)]
    pub(super) element_style: OnceCell<Box<ElementStyleExtras>>,
    /// The state that even fewer nodes keep, from the first time the node keeps some.
    #[snapshot(in_parts)]
    rarer: OnceCell<Box<RarerExtras>>,
}

/// The extras of a node that even fewer nodes keep than the others, which the extras hold behind one more pointer.
#[derive(Default, SnapshotInParts)]
pub(crate) struct RarerExtras {
    /// The url of an SVG or MathML a element.
    #[snapshot(made_again = "from the href attribute")]
    pub(crate) hyperlink_url: HyperlinkUrlField,
    /// The explicitly set attr-elements of an element.
    #[snapshot(refused = "popoverTargetElement or commandForElement that is set to an element")]
    pub(crate) explicitly_set_attr_elements: ExplicitlySetAttrElements,
    /// The elements that the ARIA attributes of an element and of its ElementInternals refer to, and the internal
    /// content attribute map of an element.
    #[snapshot(in_parts)]
    pub(crate) aria_references: AriaReferencesField,
    /// The collections that the named properties of a document and of its window are.
    #[snapshot(made_again = "a cache, and a collection that script has refuses the page itself")]
    pub(super) collections_of_named_elements: OnceCell<Box<CollectionsOfNamedElements>>,
    /// The state of an HTML element that was shown as a popover.
    #[snapshot(in_parts)]
    pub(crate) popover: PopoverField,
    /// The showing popover lists of a document.
    #[snapshot(in_parts)]
    pub(crate) popover_lists: PopoverListsField,
    /// The open dialogs list and the dialog pointerdown target of a document.
    #[snapshot(in_parts)]
    pub(crate) dialog_lists: DialogListsField,
    /// The top layer, the pending top layer removals and the pending membership changes of a document.
    #[snapshot(in_parts)]
    pub(crate) top_layer: TopLayerField,
    /// The list owners of a document whose items wait to be numbered again, or hold stale numbers.
    #[snapshot(made_again = "style and layout run again")]
    pub(super) list_item_renumbers: ListItemRenumbersField,
    /// The list of pending fullscreen events of a document.
    #[snapshot(waits_for = "an event about an element that fills the screen")]
    pub(crate) pending_fullscreen_events: PendingFullscreenEventsField,
    /// The custom validity error message of a submittable element, and the validity flags, the validation message and
    /// the validation anchor of a form-associated custom element.
    #[snapshot(refused = "a message about the validity of a form control")]
    pub(crate) constraint_validation: ConstraintValidationState,
    /// The submission value and the state of a form-associated custom element.
    #[snapshot(in_parts)]
    pub(crate) form_values: FormValuesField,
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#attached-internals
    #[snapshot(refused = "the ElementInternals of a custom element")]
    pub(crate) attached_internals: WrappableMember,
    /// The canvas context mode and the context of a canvas element.
    #[snapshot(refused = "a canvas")]
    pub(crate) canvas_context: CanvasContextField,
    /// The radio button groups of a form, document or shadow root.
    #[snapshot(made_again = "as the nodes are inserted")]
    pub(crate) radio_button_groups: RadioButtonGroupsField,
    /// The DOMTokenLists of the reflected IDL attributes of an element, the objects of the reflecting IDL attributes
    /// of an SVG element, and the objects a node keeps once it made them, see svg/reflected_objects.rs.
    #[snapshot(in_parts)]
    pub(crate) reflected_objects: ReflectedObjectsField,
    /// The fields of a date and time input.
    #[snapshot(in_parts)]
    pub(crate) date_time_fields: DateTimeFieldsField,
    /// The state of an input element that only inputs of some types keep.
    #[snapshot(in_parts)]
    pub(crate) input_extras: InputExtrasField,
    /// https://html.spec.whatwg.org/multipage/urls-and-fetching.html#cryptographicnonce
    #[snapshot(refused = "a nonce")]
    pub(crate) nonce: NonceField,
    /// The part names of an element.
    #[snapshot(made_again = "from the part attribute")]
    pub(crate) part_names: PartNamesField,
    /// The set entries of the CustomStateSet of an element.
    #[snapshot(in_parts)]
    pub(crate) custom_states: CustomStatesField,
    /// The scripts that a document is going to execute, and its ignore-destructive-writes counter.
    #[snapshot(in_parts)]
    pub(crate) document_scripts: DocumentScriptsField,
    /// The autofocus candidates of a document, and whether its focused container was focused itself.
    #[snapshot(in_parts)]
    pub(crate) document_focus: DocumentFocusField,
    /// What a document keeps of its fragment, see html/fragment_scrolling.rs.
    #[snapshot(in_parts)]
    pub(crate) document_fragment: DocumentFragmentField,
    /// The list of speculative fetch URLs of a document.
    #[snapshot(made_again = "the parser of a page that is saved is done")]
    pub(crate) speculative_fetch_urls: SpeculativeFetchUrlsField,
    /// What follows a document, see html/document_followers.rs.
    #[snapshot(made_again = "what follows the document registers as it is made")]
    pub(crate) document_followers: DocumentFollowersField,
    /// The node that a document last repainted its cursor in.
    #[snapshot(made_again = "the cursor starts to blink anew")]
    pub(super) last_repainted_cursor_node: Cell<Option<WeakNode>>,
    /// The frames of marquees that the next rendering update of a document runs.
    #[snapshot(refused = "a marquee element")]
    pub(crate) pending_marquee_frames: PendingMarqueeFrames,
    /// The element that an assistive technology shows its focus ring on in a document.
    #[snapshot(refused = "an element that an assistive technology shows its focus on")]
    pub(crate) accessibility_focus_target: ElementMember,
    /// What the developer tools have a document paint over its boxes.
    #[snapshot(in_parts)]
    pub(crate) inspector_overlays: InspectorOverlaysField,
    /// What an element has scrolled to.
    #[snapshot(refused = "an element that has scrolled")]
    pub(crate) element_scroll: OnceCell<Box<ElementScrollState>>,
    /// The pending scroll events, the snapped areas and the scroll-state() query containers of a document.
    #[snapshot(in_parts)]
    pub(crate) document_scroll_state: DocumentScrollStateField,
    /// The translator of a document.
    #[snapshot(refused = "a page that is translated")]
    pub(crate) document_translator: DocumentTranslatorField,
    /// The content navigable of a navigable container, and what it keeps about it.
    #[snapshot(in_parts)]
    pub(crate) navigable_container: NavigableContainerField,
    /// The segmenters of the data of a Text node, or those a document clones for its Text nodes.
    #[snapshot(made_again = "a cache")]
    pub(super) segmenters: SegmentersField,
    /// The manual slot assignment of a slottable.
    /// https://dom.spec.whatwg.org/#slottable-manual-slot-assignment
    #[snapshot(refused = "a node in a shadow host")]
    pub(super) manual_slot_assignment: ElementMember,
    /// The CONTENT_VISIBILITY_AUTO_* flags of an element, see element_visibility.rs.
    #[snapshot(refused = "an element with content-visibility: auto")]
    pub(super) content_visibility_auto_state: Cell<u8>,
    /// The view transition tree of a document, or the pseudo-element an element of such a tree stands for.
    #[snapshot(in_parts)]
    pub(crate) view_transition: ViewTransitionField,
}

impl RareExtras {
    /// The state that even fewer nodes keep, if the node keeps any.
    #[inline(always)]
    pub(crate) fn rarer(&self) -> Option<&RarerExtras> {
        self.rarer.get().map(|rarer| &**rarer)
    }

    /// The state that even fewer nodes keep, which is allocated if the node keeps none yet.
    #[inline(always)]
    pub(crate) fn ensure_rarer(&self) -> &RarerExtras {
        self.rarer.get_or_init(Box::default)
    }
}

// SAFETY: Visits the collections and the lists in place, in the allocation the node owns, which nothing frees or moves
//         but the destruction of its rare data.
unsafe impl Trace for RareExtrasField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        if let Some(svg) = self.svg() {
            svg.svg_use.trace(visitor);
            svg.smil.trace(visitor);
            svg.svg_script_core.trace(visitor);
        }
        if let Some(text) = self.text() {
            text.core.trace(visitor);
        }
        if let Some(extras) = self.get() {
            extras.collections.trace(visitor);
            extras.form_lists.trace(visitor);
            extras.custom_element.trace(visitor);
            extras.custom_element_reaction_queue.trace(visitor);
            extras.pseudo_elements.trace(visitor);
            if let Some(rarer) = extras.rarer() {
                rarer.accessibility_focus_target.trace(visitor);
                rarer.popover.trace(visitor);
                rarer.popover_lists.trace(visitor);
                rarer.dialog_lists.trace(visitor);
                rarer.top_layer.trace(visitor);
                rarer.list_item_renumbers.trace(visitor);
                rarer.pending_fullscreen_events.trace(visitor);
                rarer.form_values.trace(visitor);
                rarer.attached_internals.trace(visitor);
                rarer.canvas_context.context.trace(visitor);
                rarer.radio_button_groups.trace(visitor);
                rarer.reflected_objects.trace(visitor);
                rarer.date_time_fields.trace(visitor);
                rarer.input_extras.trace(visitor);
                rarer.document_scripts.trace(visitor);
                rarer.document_focus.trace(visitor);
                rarer.document_fragment.trace(visitor);
                rarer.document_scroll_state.trace(visitor);
                rarer.document_translator.trace(visitor);
                rarer.navigable_container.trace(visitor);
                rarer.manual_slot_assignment.trace(visitor);
                rarer.view_transition.trace(visitor);
            }
        }
    }
}

impl SnapshotInParts for RareExtrasField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(svg) = self.svg() {
            svg.refuse_what_files_lack(writer);
        } else if let Some(text) = self.text() {
            text.refuse_what_files_lack(writer);
        } else if let Some(extras) = self.get() {
            extras.refuse_what_files_lack(writer);
        }
    }
}

impl RareExtrasField {
    /// The extras of an SVG element or a document, if this is the field of one that keeps any.
    #[inline(always)]
    fn svg<'a>(&self) -> Option<&'a SvgExtras> {
        let extras = self.extras.get();
        if extras.addr() & IS_SVG_EXTRAS == 0 {
            return None;
        }
        // SAFETY: The bit tells that the field points at SvgExtras, which only this module allocates and frees, and
        //         that live as long as the rare data.
        Some(unsafe { &*extras.map_addr(|address| address & !IS_SVG_EXTRAS).cast::<SvgExtras>() })
    }

    /// The extras of a Text node, if this is the field of one that keeps any.
    #[inline(always)]
    fn text<'a>(&self) -> Option<&'a TextExtras> {
        let extras = self.extras.get();
        if extras.addr() & IS_TEXT_EXTRAS == 0 {
            return None;
        }
        // SAFETY: The bit tells that the field points at TextExtras, which only this module allocates and frees, and
        //         that live as long as the rare data.
        Some(unsafe {
            &*extras
                .map_addr(|address| address & !IS_TEXT_EXTRAS)
                .cast::<TextExtras>()
        })
    }

    /// The extras that any node can have, if the node keeps any.
    #[inline(always)]
    fn get<'a>(&self) -> Option<&'a RareExtras> {
        if let Some(svg) = self.svg() {
            return svg.extras.get().map(|extras| &**extras);
        }
        if let Some(text) = self.text() {
            return text.extras.get().map(|extras| &**extras);
        }
        // SAFETY: Without the bits, the field is null or points at RareExtras, which only this module allocates and
        //         frees, and that live as long as the rare data.
        unsafe { self.extras.get().cast::<RareExtras>().as_ref() }
    }

    #[cold]
    #[inline(never)]
    fn allocate(&self, node: NodeRef) {
        self.extras.set(if keeps_svg_extras(node) {
            Box::into_raw(Box::new(SvgExtras::default()))
                .cast::<c_void>()
                .map_addr(|address| address | IS_SVG_EXTRAS)
        } else if node.class_id().is_a(NodeClassId::Text) {
            Box::into_raw(Box::new(TextExtras::default()))
                .cast::<c_void>()
                .map_addr(|address| address | IS_TEXT_EXTRAS)
        } else {
            Box::into_raw(Box::new(RareExtras::default())).cast()
        });
    }
}

fn keeps_svg_extras(node: NodeRef) -> bool {
    node.is_document() || node.class_id().is_a(NodeClassId::SVGElement)
}

/// The extras of `node` that any node can have, if it keeps any.
#[inline(always)]
pub(crate) fn rare_extras<'a>(node: NodeRef) -> Option<&'a RareExtras> {
    node.rare_data().get().and_then(|data| data.extras.get())
}

/// The extras of the SVG element or document `node`, if it keeps any.
#[inline(always)]
pub(crate) fn svg_extras<'a>(node: NodeRef) -> Option<&'a SvgExtras> {
    node.rare_data().get().and_then(|data| data.extras.svg())
}

/// The extras of the Text node `node`, if it keeps any, or none for any other node.
#[inline(always)]
pub(super) fn text_extras<'a>(node: NodeRef) -> Option<&'a TextExtras> {
    node.rare_data().get().and_then(|data| data.extras.text())
}

/// The field of `node`, which is given rare data and extras of its kind if it has none yet.
#[inline(always)]
fn ensure_field<'a>(main_thread: &mut MainThread<'_>, node: NodeRef) -> &'a RareExtrasField {
    let field = &node.rare_data().ensure(main_thread).extras;
    if field.extras.get().is_null() {
        field.allocate(node);
    }
    field
}

/// The extras of `node` that any node can have, which it is given if it has none yet.
#[inline(always)]
pub(crate) fn ensure_rare_extras<'a>(main_thread: &mut MainThread<'_>, node: NodeRef) -> &'a RareExtras {
    let field = ensure_field(main_thread, node);
    if let Some(svg) = field.svg() {
        return svg.extras.get_or_init(Box::default);
    }
    if let Some(text) = field.text() {
        return text.extras.get_or_init(Box::default);
    }
    field.get().expect("the extras were allocated")
}

/// The extras of the SVG element or document `node`, which it is given if it has none yet.
#[inline(always)]
pub(crate) fn ensure_svg_extras<'a>(main_thread: &mut MainThread<'_>, node: NodeRef) -> &'a SvgExtras {
    ensure_field(main_thread, node)
        .svg()
        .expect("only an SVG element or a document has SVG extras")
}

/// The extras of the Text node `node`, which it is given if it has none yet.
#[inline(always)]
pub(super) fn ensure_text_extras<'a>(main_thread: &mut MainThread<'_>, node: NodeRef) -> &'a TextExtras {
    ensure_field(main_thread, node)
        .text()
        .expect("only a Text node has text extras")
}

impl Drop for RareExtrasField {
    fn drop(&mut self) {
        let extras = *self.extras.get_mut();
        if extras.addr() & IS_SVG_EXTRAS != 0 {
            let extras = extras.map_addr(|address| address & !IS_SVG_EXTRAS);
            // SAFETY: The bit tells that these are SvgExtras, which were allocated as a Box, and nothing reads them
            //         anymore.
            drop(unsafe { Box::from_raw(extras.cast::<SvgExtras>()) });
        } else if extras.addr() & IS_TEXT_EXTRAS != 0 {
            let extras = extras.map_addr(|address| address & !IS_TEXT_EXTRAS);
            // SAFETY: As above, for TextExtras.
            drop(unsafe { Box::from_raw(extras.cast::<TextExtras>()) });
        } else if !extras.is_null() {
            // SAFETY: The extras were allocated as a Box, and nothing reads them anymore.
            drop(unsafe { Box::from_raw(extras.cast::<RareExtras>()) });
        }
    }
}
