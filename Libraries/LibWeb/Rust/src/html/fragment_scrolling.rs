/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/browsing-the-web.html#scrolling-to-a-fragment

use core::cell::{Cell, OnceCell, RefCell};
use core::ptr::NonNull;
use std::rc::Rc;

use libgc_api::{Trace, Visitor};
use liburl_rust::FfiOrigin;
use liburl_rust::origin::Origin;

use crate::css::state_invalidation::invalidate_after_pseudo_class_state_change;
use crate::css::style::bridge::FfiStateFact;
use crate::dom::attributes::HTML_NAMESPACE;
use crate::dom::bindings;
use crate::dom::cssom_view::snap_align_positions;
use crate::dom::dispatch::{EVENT_INIT_BUBBLES, fire_an_event};
use crate::dom::element::as_element;
use crate::dom::entry_node::EntryNode;
use crate::dom::find_in_page::FoundRange;
use crate::dom::hooks::{self, FocusStep, GeometryRead};
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::layout_invalidation::set_needs_repaint;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentLifecycleFlag;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::queries::flat_tree_parent;
use crate::dom::range::{
    RangeCell, RangeMember, boundary_points_intersect_node, range_boundary_points, range_common_ancestor,
};
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::{BorrowedString, units_equal};
use crate::editing::document_editing::WeakNode;
use crate::html::event_loop::task::{TaskSource, queue_a_global_task};
use crate::html::focus::{FocusTrigger, RequestedFocusVisibility, ScrollIntoViewOnFocus, run_focusing_steps};
use crate::html::html_element::set_attribute_value;
use crate::html::navigable::UserNavigationInvolvement;
use crate::html::presentational_hints::{attribute, attribute_in_no_namespace, has_attribute};
use crate::html::scroll_into_view::{ScrollIntoViewAlignment, ScrollIntoViewMode, scroll_element_into_view};
use crate::html::speculative_html_parser::{document_origin, document_url};
use crate::html::text_directive::{
    TextDirective, invoke_text_directives, is_in_namespace, local_name_is, parse_the_fragment_directive,
};
use crate::html::the_end;
use crate::stage::{MainThread, OnMainThread};

unsafe extern "C" {
    /// Has `document` record its display list again, but not its hit test items.
    fn web_dom_document_set_needs_to_record_display_list(document: RawNodeRef);
    /// https://drafts.csswg.org/cssom-view-1/#scroll-to-the-beginning-of-the-document
    fn web_dom_document_scroll_to_the_beginning(document: RawNodeRef);
    /// https://wicg.github.io/scroll-to-text-fragment/#urls-in-ua-features
    fn web_dom_document_update_text_fragment_indication_visibility(document: RawNodeRef, visible: bool);
    fn web_dom_document_has_text_directive_allowing_mime_type(document: RawNodeRef) -> bool;
    fn web_dom_document_browsing_context_group_has_multiple_contexts(document: RawNodeRef) -> bool;
}

const BEFOREMATCH: usize = ak::fly_string_raw!("beforematch");

/// What a document keeps of its fragment besides its target element.
#[derive(Default)]
struct DocumentFragment {
    /// https://wicg.github.io/scroll-to-text-fragment/#document-pending-text-directives
    pending_text_directives: RefCell<Option<Rc<[TextDirective]>>>,
    /// The ranges that the text directives last indicated.
    text_fragment_ranges: RefCell<Vec<RangeMember>>,
    pending_text_directive_scroll_allowed: Cell<bool>,
    parser_progress_search_is_pending: Cell<bool>,
    /// Each Document has a text directive user activation, which is a boolean, initially false.
    /// https://wicg.github.io/scroll-to-text-fragment/#document-text-directive-user-activation
    text_directive_user_activation: Cell<bool>,
    /// The element that was scrolled to as the document loaded, and where that left the viewport.
    element_scrolled_to_while_loading: Cell<Option<(WeakNode, (i32, i32))>>,
}

/// The field of the rare extras of a document that holds its DocumentFragment, once it has one.
#[derive(Default)]
pub(crate) struct DocumentFragmentField(OnceCell<Box<DocumentFragment>>);

// SAFETY: Visits the ranges in place, in memory that the document owns, which only the algorithms here grow, write and
//         free while it lives, never a finalizer or sweep callback.
unsafe impl Trace for DocumentFragmentField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        if let Some(fragment) = self.0.get() {
            // SAFETY: Tracing runs while the main thread, which alone writes the ranges, is stopped, and the main
            //         thread never allocates a cell while it borrows them mutably.
            let ranges = unsafe { fragment.text_fragment_ranges.try_borrow_unguarded() }
                .expect("the ranges are not borrowed mutably during a collection");
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(ranges) };
        }
    }
}

fn document_fragment<'a>(document: NodeRef) -> Option<&'a DocumentFragment> {
    rare_extras(document)?
        .rarer()?
        .document_fragment
        .0
        .get()
        .map(|fragment| &**fragment)
}

fn ensure_document_fragment<'a>(main_thread: &mut MainThread<'_>, document: NodeRef) -> &'a DocumentFragment {
    ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .document_fragment
        .0
        .get_or_init(Box::default)
}

pub(super) fn has_pending_text_directives(document: NodeRef) -> bool {
    document_fragment(document).is_some_and(|fragment| {
        let text_directives = fragment.pending_text_directives.borrow();
        text_directives
            .as_ref()
            .is_some_and(|directives| !directives.is_empty())
    })
}

pub(super) fn pending_text_directive_scroll_is_allowed(document: NodeRef) -> bool {
    document_fragment(document).is_some_and(|fragment| fragment.pending_text_directive_scroll_allowed.get())
}

pub(crate) fn for_each_text_fragment_range(document: NodeRef, mut callback: impl FnMut(&RangeCell)) {
    let Some(fragment) = document_fragment(document) else {
        return;
    };
    for range in &*fragment.text_fragment_ranges.borrow() {
        let range = range.get().expect("the ranges are not null");
        // SAFETY: The document keeps the range alive.
        callback(unsafe { range.as_ref() });
    }
}

fn first_text_fragment_range(document: NodeRef) -> Option<NonNull<RangeCell>> {
    document_fragment(document)?
        .text_fragment_ranges
        .borrow()
        .first()?
        .get()
}

pub(crate) fn has_text_fragment_ranges(document: NodeRef) -> bool {
    first_text_fragment_range(document).is_some()
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#target-element
fn set_target_element(main_thread: &mut MainThread<'_>, document: NodeRef, element: Option<NodeRef>) {
    let old_target_element = document.document_core().target_element();
    if old_target_element == element {
        return;
    }

    invalidate_after_pseudo_class_state_change(main_thread, FfiStateFact::Target, old_target_element, element);
    document.document_core().set_target_element(element);
    // SAFETY: The document is live.
    unsafe { web_dom_document_set_needs_to_record_display_list(document) };
    hooks::request_frame_for_pending_repaint(main_thread, document);
}

fn update_text_fragment_indication_visibility(_: &mut MainThread<'_>, document: NodeRef, visible: bool) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_update_text_fragment_indication_visibility(document, visible) };
}

fn invalidate_text_fragment_range_paint(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // Text-fragment indication spans are generated while recording foreground paint commands. Invalidate the paintables
    // covered by the ranges so cached commands cannot retain an old indication or omit a new one.
    for_each_text_fragment_range(document, |range| {
        let common_ancestor = NodeRef::from(range_common_ancestor(main_thread, range));
        let mut next = Some(common_ancestor);
        while let Some(node) = next {
            next = node.next_in_subtree(common_ancestor);
            if !node.class_id().is_a(NodeClassId::Text) {
                continue;
            }
            let (start, end) = range_boundary_points(main_thread, range);
            if boundary_points_intersect_node(start, end, node.read(main_thread)) {
                set_needs_repaint(main_thread, node);
            }
        }
    });
}

fn set_text_fragment_ranges(main_thread: &mut MainThread<'_>, document: NodeRef, ranges: &[FoundRange]) {
    if ranges.is_empty() && !has_text_fragment_ranges(document) {
        return;
    }
    invalidate_text_fragment_range_paint(main_thread, document);
    let members = ranges
        .iter()
        .map(|range| {
            let member = RangeMember::null();
            member.set(Some(NonNull::from(range.range())));
            member
        })
        .collect();
    ensure_document_fragment(main_thread, document)
        .text_fragment_ranges
        .replace(members);
    invalidate_text_fragment_range_paint(main_thread, document);
}

/// https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
pub(super) fn clear_pending_text_directives(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // 1. Set pending text directives to null.
    if let Some(fragment) = document_fragment(document) {
        fragment.pending_text_directives.replace(None);
    }
    if !has_text_fragment_ranges(document) {
        update_text_fragment_indication_visibility(main_thread, document, false);
    }
}

/// https://wicg.github.io/scroll-to-text-fragment/#indicating-the-text-match
fn dismiss_text_fragment_indication(main_thread: &mut MainThread<'_>, document: NodeRef) {
    set_text_fragment_ranges(main_thread, document, &[]);
    clear_pending_text_directives(main_thread, document);
}

/// https://wicg.github.io/scroll-to-text-fragment/#check-if-a-text-directive-can-be-scrolled
fn check_if_a_text_directive_can_be_scrolled(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    initiator_origin: Option<&Origin>,
    user_involvement: Option<UserNavigationInvolvement>,
) -> bool {
    // 1. If document's pending text directives field is null or empty, return false.
    if !has_pending_text_directives(document) {
        return false;
    }

    // 2. Let is user involved be true if document's text directive user activation is true, or user involvement is
    //    one of "activation" or "browser UI"; false otherwise.
    // 3. Set document's text directive user activation to false.
    let had_text_directive_user_activation = take_text_directive_user_activation(document);
    let is_user_involved = had_text_directive_user_activation
        || matches!(
            user_involvement,
            Some(UserNavigationInvolvement::Activation | UserNavigationInvolvement::BrowserUI)
        );

    // 4. If document's content type is not a text directive allowing MIME type, return false.
    // SAFETY: The document is live.
    if !unsafe { web_dom_document_has_text_directive_allowing_mime_type(document) } {
        return false;
    }

    // 5. If user involvement is "browser UI", return true.
    if user_involvement == Some(UserNavigationInvolvement::BrowserUI) {
        return true;
    }

    // 6. If is user involved is false, return false.
    if !is_user_involved {
        return false;
    }

    // 7. If document's node navigable has a parent, return false.
    if !hooks::focus_step(main_thread, document, FocusStep::IsTopLevelDocument).0 {
        return false;
    }

    // 8. If initiator origin is non-null and document's origin is same origin with initiator origin, return true.
    if initiator_origin.is_some_and(|origin| document_origin(document.cell()).is_same_origin(origin)) {
        return true;
    }

    // 9. If document's browsing context's browsing context group's browsing context set has length 1, return true.
    // SAFETY: The document is live.
    if !unsafe { web_dom_document_browsing_context_group_has_multiple_contexts(document) } {
        return true;
    }

    // 10. Otherwise, return false.
    false
}

/// Sets the text directive user activation of `document` to false, and answers what it was.
fn take_text_directive_user_activation(document: NodeRef) -> bool {
    document_fragment(document).is_some_and(|fragment| fragment.text_directive_user_activation.replace(false))
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-indicated-part-of-the-document
pub(super) enum IndicatedPart {
    Null,
    Element(NodeRef),
    Range(FoundRange),
    TopOfTheDocument,
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#the-indicated-part-of-the-document
/// https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
pub(super) fn determine_the_indicated_part(main_thread: &mut MainThread<'_>, document: NodeRef) -> IndicatedPart {
    // For an HTML document document, the following processing model must be followed to determine its indicated part:

    // 1. Let text directives be the document's pending text directives.
    let text_directives = document_fragment(document)
        .and_then(|fragment| fragment.pending_text_directives.borrow().clone())
        .filter(|text_directives| !text_directives.is_empty());

    // 2. If text directives is non-null then:
    if let Some(text_directives) = text_directives {
        // 1. Let ranges be a list that is the result of running the invoke text directives steps
        //    with text directives and the document.
        let ranges = invoke_text_directives(main_thread, &text_directives, document);
        set_text_fragment_ranges(main_thread, document, &ranges);

        // 2. If ranges is non-empty, then:
        //    1. Let firstRange be the first item of ranges.
        if let Some(first_range) = ranges.into_iter().next() {
            // 2. Visually indicate each range in ranges in an implementation-defined way. The
            //    indication must not be observable from author script. See Indicating The Text Match.
            // NB: The ranges are retained privately and painted in the text-fragment indication pass.
            update_text_fragment_indication_visibility(main_thread, document, true);

            // 3. Set firstRange as document's indicated part, return.
            return IndicatedPart::Range(first_range);
        }

        // AD-HOC: Do not fall back to an element fragment until parsing has stopped and the final
        //         text search has completed.
        return IndicatedPart::Null;
    }

    // 3. Let fragment be document's URL's fragment.
    let url = document_url(document.cell());
    let fragment = url.fragment();

    // 4. If fragment is the empty string, then return the special value top of the document.
    let Some(fragment) = fragment.filter(|fragment| !fragment.is_empty()) else {
        return IndicatedPart::TopOfTheDocument;
    };

    // 5. Let potentialIndicatedElement be the result of finding a potential indicated element given document and fragment.
    let potential_indicated_element =
        find_a_potential_indicated_element(main_thread, document, &ak::Utf16String::from_utf8(fragment));

    // 6. If potentialIndicatedElement is not null, then return potentialIndicatedElement.
    if let Some(potential_indicated_element) = potential_indicated_element {
        return IndicatedPart::Element(potential_indicated_element);
    }

    // 7. Let fragmentBytes be the result of percent-decoding fragment.
    let fragment_bytes = liburl_rust::url::percent_decode_bytes(fragment.as_bytes());

    // 8. Let decodedFragment be the result of running UTF-8 decode without BOM on fragmentBytes.
    let decoded_fragment = ak::Utf16String::from_utf8(&String::from_utf8_lossy(&fragment_bytes));

    // 9. Set potentialIndicatedElement to the result of finding a potential indicated element given document and decodedFragment.
    let potential_indicated_element = find_a_potential_indicated_element(main_thread, document, &decoded_fragment);

    // 10. If potentialIndicatedElement is not null, then return potentialIndicatedElement.
    if let Some(potential_indicated_element) = potential_indicated_element {
        return IndicatedPart::Element(potential_indicated_element);
    }

    // 11. If decodedFragment is an ASCII case-insensitive match for the string top, then return the top of the document.
    if decoded_fragment.as_units().eq_ignore_ascii_case("top") {
        return IndicatedPart::TopOfTheDocument;
    }

    // 12. Return null.
    IndicatedPart::Null
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#find-a-potential-indicated-element
fn find_a_potential_indicated_element(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    fragment: &ak::Utf16String,
) -> Option<NodeRef> {
    // To find a potential indicated element given a Document document and a string fragment, run these steps:

    // 1. If there is an element in the document tree whose root is document and that has an ID equal to
    //    fragment, then return the first such element in tree order.
    if let Some(element) = get_an_element_by_id(document, fragment.as_units()) {
        return Some(element);
    }

    // 2. If there is an a element in the document tree whose root is document that has a name attribute
    //    whose value is equal to fragment, then return the first such element in tree order.
    let is_anchor_with_fragment_as_name = |node: &NodeRef| {
        node.class_id() == NodeClassId::HTMLAnchorElement
            && attribute_in_no_namespace(as_element(main_thread, *node), ak::fly_string_raw!("name"))
                .is_some_and(|name| units_equal(name.units(), fragment.as_units()))
    };
    if !fragment.is_empty()
        && let Some(element) = core::iter::successors(document.first_child(), |node| node.next_in_subtree(document))
            .find(is_anchor_with_fragment_as_name)
    {
        return Some(element);
    }

    // 3. Return null.
    None
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#scroll-to-the-fragment-identifier
pub(crate) fn scroll_to_the_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    allow_text_directive_scroll: bool,
) {
    let indicated_part = determine_the_indicated_part(main_thread, document);
    scroll_to_the_indicated_part(main_thread, document, &indicated_part, allow_text_directive_scroll);
}

fn scroll_to_the_indicated_part(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    indicated_part: &IndicatedPart,
    allow_text_directive_scroll: bool,
) {
    // To scroll to the fragment given a Document document:

    let (target, range) = match indicated_part {
        // 1. If document's indicated part is null, then set document's target element to null.
        IndicatedPart::Null => {
            set_target_element(main_thread, document, None);
            return;
        }

        // 2. Otherwise, if document's indicated part is top of the document, then:
        IndicatedPart::TopOfTheDocument => {
            // 1. Set document's target element to null.
            set_target_element(main_thread, document, None);

            // 2. Scroll to the beginning of the document for document. [CSSOMVIEW]
            // SAFETY: The document is live.
            unsafe { web_dom_document_scroll_to_the_beginning(document) };

            // 3. Return.
            return;
        }

        // 3. Otherwise:
        //    1. Assert: document's indicated part is an element or it is a range.
        //    2. Let scrollTarget be document's indicated part.
        //    3. Let target be scrollTarget.
        IndicatedPart::Element(element) => (Some(*element), None),

        //    4. If target is a range, then:
        IndicatedPart::Range(range) => {
            // 1. If allow text directive scroll is false, return.
            if !allow_text_directive_scroll {
                return;
            }

            // INTEROP: The first common ancestor can be far larger than the matched passage. Other
            //          engines use the start container's nearest element so that :target, reveal,
            //          and focus effects stay attached to the beginning that is scrolled into view.
            //          https://github.com/WICG/scroll-to-text-fragment/issues/259
            //          The draft also does not define how to cross a shadow root when finding that
            //          element. Follow the shadow host so a range beginning in a direct Text child
            //          of a ShadowRoot still has a target.
            //          https://github.com/WICG/scroll-to-text-fragment/issues/190
            let start_container = NodeRef::from(range_boundary_points(main_thread, range.range()).0.0);
            let target = core::iter::successors(Some(start_container), |node| node.parent_or_shadow_host())
                .find(|node| node.is_element());
            (target, Some(range))
        }
    };

    //    5. Assert: target is an element.
    let Some(target) = target else {
        return;
    };

    //    6. Set document's target element to target.
    set_target_element(main_thread, document, Some(target));

    //    7. Run the ancestor details revealing algorithm on target.
    //    8. Run the ancestor hidden-until-found revealing algorithm on target.
    // INTEROP: HTML has since combined those two algorithms into the ancestor revealing
    //          algorithm. Run that current algorithm once so nested details and hidden=until-found
    //          ancestors are revealed in tree order.
    run_the_ancestor_revealing_algorithm(main_thread, target);

    // AD-HOC: Revealing ancestors changes their layout participation. Refresh layout before
    //         computing the range geometry used for scrolling.
    if range.is_some() {
        hooks::prepare_geometry_read(main_thread, document, GeometryRead::RangeClientRects);
    }

    //    9. Let blockPosition be "center" if scrollTarget is a range, "start" otherwise.
    //    10. Scroll a target into view, with target set to scrollTarget, behavior set to "auto",
    //        block set to blockPosition, and inline set to "nearest".
    if let Some(range) = range {
        scroll_range_into_view(main_thread, range.range());
    } else {
        scroll_element_fragment_into_view(main_thread, document, target);
        if !is_completely_loaded(document)
            && let Some(scroll_offset) = viewport_scroll_offset(main_thread, document)
        {
            ensure_document_fragment(main_thread, document)
                .element_scrolled_to_while_loading
                .set(Some((WeakNode::new(target), scroll_offset)));
        }
    }

    //    11. Run the focusing steps for target, with the Document's viewport as the fallback
    //        target.
    // NB: Text-fragment focus and the sequential focus navigation starting point are handled
    //     without focusing a matching link in the dedicated text-fragment focus pass.
    if range.is_none() {
        run_focusing_steps(
            main_thread,
            Some(target),
            Some(document),
            FocusTrigger::Other,
            ScrollIntoViewOnFocus::Yes,
            RequestedFocusVisibility::Unspecified,
        );
    }

    //    12. Move the sequential focus navigation starting point to target.
    document
        .document_core()
        .set_sequential_focus_navigation_starting_point(Some(target));
}

/// https://html.spec.whatwg.org/multipage/interaction.html#ancestor-revealing-algorithm
fn run_the_ancestor_revealing_algorithm(main_thread: &mut MainThread<'_>, target: NodeRef) {
    #[derive(PartialEq, Eq)]
    enum RevealType {
        UntilFound,
        Details,
    }

    let hidden_is_until_found = |main_thread: &MainThread<'_>, element: NodeRef| {
        attribute(as_element(main_thread, element), ak::fly_string_raw!("hidden"))
            .is_some_and(|hidden| hidden.units().eq_ignore_ascii_case("until-found"))
    };
    let has_open_attribute = |main_thread: &MainThread<'_>, element: NodeRef| {
        has_attribute(as_element(main_thread, element), ak::fly_string_raw!("open"))
    };

    with_rooted_nodes(main_thread, |main_thread, ancestors_to_reveal| {
        // 1. Let ancestorsToReveal be « ».
        let mut reveal_types = Vec::new();

        // 2. Let ancestor be target.
        let mut ancestor = target;

        // 3. While ancestor has a parent node within the flat tree:
        while let Some(parent) = flat_tree_parent(ancestor) {
            // 1. If ancestor has a hidden attribute in the Hidden Until Found state, then
            //    append (ancestor, "until-found") to ancestorsToReveal.
            if ancestor.is_element() && hidden_is_until_found(main_thread, ancestor) {
                ancestors_to_reveal.push(ancestor);
                reveal_types.push(RevealType::UntilFound);
            }

            // 2. If ancestor is slotted into the second slot of a details element which
            //    does not have an open attribute, then append (ancestor's parent node,
            //    "details") to ancestorsToReveal.
            if parent.class_id() == NodeClassId::HTMLDetailsElement && !has_open_attribute(main_thread, parent) {
                let first_summary = parent.children().find(|child| {
                    child
                        .read(main_thread)
                        .as_element()
                        .is_some_and(|child| is_in_namespace(child, HTML_NAMESPACE) && local_name_is(child, "summary"))
                });
                if first_summary != Some(ancestor) {
                    ancestors_to_reveal.push(parent);
                    reveal_types.push(RevealType::Details);
                }
            }

            // 3. Set ancestor to the parent node of ancestor within the flat tree.
            ancestor = parent;
        }

        // 4. For each (ancestorToReveal, revealType) of ancestorsToReveal:
        for (index, reveal_type) in reveal_types.into_iter().enumerate() {
            let ancestor_to_reveal = ancestors_to_reveal.get(index);

            // 1. If ancestorToReveal is not connected, then return.
            if !ancestor_to_reveal.is_connected() {
                return;
            }

            // 2. If revealType is "until-found":
            if reveal_type == RevealType::UntilFound {
                // 1. If ancestorToReveal's hidden attribute is not in the Hidden Until
                //    Found state, then return.
                if !hidden_is_until_found(main_thread, ancestor_to_reveal) {
                    return;
                }

                // 2. Fire an event named beforematch at ancestorToReveal with the bubbles
                //    attribute initialized to true.
                fire_an_event(main_thread, ancestor_to_reveal, BEFOREMATCH, EVENT_INIT_BUBBLES);

                // 3. If ancestorToReveal is not connected, then return.
                if !ancestor_to_reveal.is_connected() {
                    return;
                }

                // 4. If ancestorToReveal's hidden attribute is not in the Hidden Until
                //    Found state, then return.
                if !hidden_is_until_found(main_thread, ancestor_to_reveal) {
                    return;
                }

                // 5. Remove the hidden attribute from ancestorToReveal.
                let hidden = const { BorrowedString::constant("hidden") };
                crate::dom::attributes::remove_an_attribute_by_name(main_thread, ancestor_to_reveal, hidden);
            }
            // 3. Otherwise:
            else {
                // 1. Assert: revealType is "details".
                assert!(reveal_type == RevealType::Details);

                // 2. If ancestorToReveal has an open attribute, then return.
                if has_open_attribute(main_thread, ancestor_to_reveal) {
                    return;
                }

                // 3. Set ancestorToReveal's open attribute to the empty string.
                let open = const { BorrowedString::constant("open") };
                set_attribute_value(main_thread, ancestor_to_reveal, open, ak::Utf16String::default());
            }
        }
    });
}

fn is_completely_loaded(document: NodeRef) -> bool {
    document
        .document_core()
        .has_lifecycle_flag(DocumentLifecycleFlag::IsCompletelyLoaded)
}

/// Where the viewport of the navigable of `document` is scrolled to, as raw CSS pixels, if it has a navigable.
fn viewport_scroll_offset(main_thread: &mut MainThread<'_>, document: NodeRef) -> Option<(i32, i32)> {
    let facts = hooks::prepare_geometry_read(main_thread, document, GeometryRead::DocumentState);
    facts.has_navigable.then_some((facts.viewport_x, facts.viewport_y))
}

fn scroll_range_into_view(main_thread: &mut MainThread<'_>, range: &RangeCell) {
    hooks::scroll_range_into_view(
        main_thread,
        range,
        ScrollIntoViewAlignment::Center,
        ScrollIntoViewAlignment::Nearest,
        ScrollIntoViewMode::Always,
    );
}

/// Scrolls an element that a fragment indicates into view with block "start" and inline "nearest", unless its
/// scroll-snap-align says otherwise.
fn scroll_element_fragment_into_view(main_thread: &mut MainThread<'_>, document: NodeRef, element: NodeRef) {
    // https://drafts.csswg.org/css-scroll-snap-1/#scroll-snap-area
    // The UA should use the element's scroll snap area to determine which area to bring into view, even when snapping
    // is off or not applied on this element.
    // INTEROP: The spec does not say how to align that area. The element's scroll-snap-align decides it where it gives
    //          an alignment, as Gecko does.
    // NB: Layout is brought up to date first, as a container query can give the element another alignment once it
    //     knows its container's new size.
    hooks::prepare_geometry_read(main_thread, document, GeometryRead::ElementScrollIntoView);
    let (block, inline) = snap_align_positions(main_thread, element);
    scroll_element_into_view(
        main_thread,
        element,
        block.unwrap_or(ScrollIntoViewAlignment::Start),
        inline.unwrap_or(ScrollIntoViewAlignment::Nearest),
        ScrollIntoViewMode::Always,
    );
}

/// https://html.spec.whatwg.org/multipage/browsing-the-web.html#try-to-scroll-to-the-fragment
fn try_to_scroll_to_the_fragment(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    allow_text_directive_scroll: bool,
) {
    if allow_text_directive_scroll || pending_text_directive_scroll_is_allowed(document) {
        ensure_document_fragment(main_thread, document)
            .pending_text_directive_scroll_allowed
            .set(allow_text_directive_scroll);
    }

    // AD-HOC: The implementation-defined wait and queued navigation task from this algorithm are
    //         supplied by the parser-progress, DOMContentLoaded, and load-completion lifecycle callers.

    // 1. If the user agent has reason to believe the user is no longer interested in scrolling to
    //    the fragment, then:
    if !hooks::is_fully_active(main_thread, document) {
        // 1. Set pending text directives to null.
        clear_pending_text_directives(main_thread, document);

        // 2. Abort these steps.
        return;
    }

    // AD-HOC: Once a directive has matched, parser-progress retries only need to correct the
    //         range's position after layout shifts. The DOMContentLoaded and load-completion passes still
    //         repeat the search so script-driven changes to the matching text are observed.
    if let Some(range) = first_text_fragment_range(document) {
        if allow_text_directive_scroll {
            hooks::prepare_geometry_read(main_thread, document, GeometryRead::RangeClientRects);
            // SAFETY: The document keeps the range alive.
            scroll_range_into_view(main_thread, unsafe { range.as_ref() });
        }
    } else {
        scroll_to_the_fragment(main_thread, document, allow_text_directive_scroll);
    }

    // AD-HOC: Ordinary element fragments retain Ladybird's existing eager attempt and parser-end
    //         retry. The additional lifecycle retries are only needed when there is unmatched text to
    //         find.
    if !has_pending_text_directives(document) {
        return;
    }
    if has_text_fragment_ranges(document) {
        // AD-HOC: While a document is still loading, retain a successful directive so the parser's
        //         load-completion pass can correct layout shifts in the absence of CSS scroll anchoring.
        // https://drafts.csswg.org/css-scroll-anchoring/
        if is_completely_loaded(document) {
            clear_pending_text_directives(main_thread, document);

            // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
            // If a UA chooses not to scroll automatically, it must scroll a fallback element-id
            // into view, if provided, regardless of whether a text fragment was matched.
            if !allow_text_directive_scroll {
                scroll_to_the_fragment(main_thread, document, false);
            }
        }
        return;
    }

    // A same-document navigation in a completely loaded document has no further parser or load
    // lifecycle milestones at which to retry. This is therefore its final search.
    if !is_completely_loaded(document) {
        return;
    }

    clear_pending_text_directives(main_thread, document);

    // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
    // If a UA chooses not to scroll automatically, it must scroll a fallback element-id into
    // view, if provided, regardless of whether a text fragment was matched.
    scroll_to_the_fragment(main_thread, document, false);
}

// AD-HOC: Without CSS scroll anchoring, content that loads above the element a fragment scrolled to, while the document
//         loads, moves the element down and out of view. So once the load completes, scroll the element into view
//         again, unless something has scrolled the viewport since.
/// https://drafts.csswg.org/css-scroll-anchoring/
pub(super) fn scroll_to_the_element_fragment_again_if_nothing_scrolled_since(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
) {
    let Some((element, scroll_offset)) =
        document_fragment(document).and_then(|fragment| fragment.element_scrolled_to_while_loading.take())
    else {
        return;
    };
    let Some(element) = element
        .get()
        .filter(|element| document.document_core().target_element() == Some(*element))
    else {
        return;
    };
    if viewport_scroll_offset(main_thread, document) == Some(scroll_offset) {
        scroll_element_fragment_into_view(main_thread, document, element);
    }
}

pub(super) fn schedule_text_fragment_search_after_parser_progress(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // AD-HOC: Retry unmatched text directives when the parser yields after making progress, rather
    //         than polling on a timer. Coalesce parser runs until the queued task observes the resulting
    //         DOM, mirroring the lifecycle-driven approach used by other engines.
    let Some(fragment) = document_fragment(document) else {
        return;
    };
    if fragment.parser_progress_search_is_pending.get()
        || !has_pending_text_directives(document)
        || the_end::force_load_at_top(document)
    {
        return;
    }

    fragment.parser_progress_search_is_pending.set(true);
    queue_a_global_task(
        main_thread,
        document,
        TaskSource::NavigationAndTraversal,
        |main_thread, document| {
            ensure_document_fragment(main_thread, document)
                .parser_progress_search_is_pending
                .set(false);
            if !has_pending_text_directives(document) || the_end::force_load_at_top(document) {
                return;
            }

            let allow_text_directive_scroll = pending_text_directive_scroll_is_allowed(document);
            try_to_scroll_to_the_fragment(main_thread, document, allow_text_directive_scroll);
        },
    );
}

/// https://html.spec.whatwg.org/multipage/nav-history-apis.html#process-scroll-behavior
pub fn process_scroll_behavior_for_the_fragment(cx: impl OnMainThread, document: &NodeCell) {
    // 4. Otherwise:
    // 1. Let document be event's relevant global object's associated Document.
    let (mut main_thread, document) = bindings::main_thread_and_node(cx, document);
    let main_thread = &mut main_thread;

    // 2. If document's indicated part is null, then scroll to the beginning of the document given document. [CSSOMVIEW]
    let indicated_part = determine_the_indicated_part(main_thread, document);
    if matches!(indicated_part, IndicatedPart::Null) {
        // INTEROP: Other browsers also clear the document's target element here, as scrolling to the fragment
        //          does when the indicated part is null.
        set_target_element(main_thread, document, None);
        // SAFETY: The document is live.
        unsafe { web_dom_document_scroll_to_the_beginning(document) };
    }
    // 3. Otherwise, scroll to the fragment given document.
    else {
        scroll_to_the_indicated_part(main_thread, document, &indicated_part, false);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_scroll_to_the_fragment(document: EntryNode<'_>, allow_text_directive_scroll: bool) {
    let (mut main_thread, document) = document.enter();
    scroll_to_the_fragment(&mut main_thread, document, allow_text_directive_scroll);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_try_to_scroll_to_the_fragment(document: EntryNode<'_>, allow_text_directive_scroll: bool) {
    let (mut main_thread, document) = document.enter();
    try_to_scroll_to_the_fragment(&mut main_thread, document, allow_text_directive_scroll);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_has_text_fragment_ranges(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    has_text_fragment_ranges(document)
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_dismiss_text_fragment_indication(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    dismiss_text_fragment_indication(&mut main_thread, document);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_clear_pending_text_directives(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    clear_pending_text_directives(&mut main_thread, document);
}

/// Sets the pending text directives of `document` to the result of parsing `fragment_directive`, and drops the ranges
/// that the ones before indicated.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_set_pending_text_directives(document: EntryNode<'_>, fragment_directive: ak::Span<'_, u8>) {
    let (mut main_thread, document) = document.enter();
    set_text_fragment_ranges(&mut main_thread, document, &[]);
    let text_directives = parse_the_fragment_directive(fragment_directive.as_slice());
    if !text_directives.is_empty() || document_fragment(document).is_some() {
        ensure_document_fragment(&mut main_thread, document)
            .pending_text_directives
            .replace(Some(text_directives.into()));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_set_text_directive_user_activation(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    ensure_document_fragment(&mut main_thread, document)
        .text_directive_user_activation
        .set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_take_text_directive_user_activation(document: EntryNode<'_>) -> bool {
    let (_, document) = document.enter();
    take_text_directive_user_activation(document)
}

/// # Safety
///
/// `initiator_origin` must be null or an origin that is live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_check_if_a_text_directive_can_be_scrolled(
    document: EntryNode<'_>,
    initiator_origin: Option<&FfiOrigin>,
    user_involvement: Option<&UserNavigationInvolvement>,
) -> bool {
    let (mut main_thread, document) = document.enter();
    // SAFETY: Guaranteed by the caller.
    let initiator_origin = initiator_origin.map(|origin| unsafe { origin.to_origin() });
    check_if_a_text_directive_can_be_scrolled(
        &mut main_thread,
        document,
        initiator_origin.as_ref(),
        user_involvement.copied(),
    )
}
