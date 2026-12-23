/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The label element, https://html.spec.whatwg.org/multipage/forms.html#the-label-element

use core::ptr::NonNull;

use crate::dom::collection::COLLECTION_OF_NODES;
use crate::dom::collection::CollectionCell;
use crate::dom::collection::CollectionFilter;
use crate::dom::collection::CollectionNames;
use crate::dom::collection::CollectionRecipe;
use crate::dom::collection::cached_collection_made_by;
use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::element_kind_facts::HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_LABELABLE;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::entry_node::EntryNode;
use crate::dom::event::EventRef;
use crate::dom::hooks;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::html::focus::run_focusing_steps_for;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::has_attribute;
use crate::stage::MainThread;

/// The bit of the class state of a label element that is set while its activation behavior clicks its labeled control.
const LABEL_CLICK_IN_PROGRESS: u8 = 1 << 0;

/// Whether `element` is labelable.
/// https://html.spec.whatwg.org/multipage/forms.html#category-label
pub(crate) fn is_labelable(element: NodeRef) -> bool {
    let categories = ladybird_html_element_categories[element.class_id().index()];
    if categories & HTML_ELEMENT_IS_LABELABLE != 0 {
        return true;
    }
    if categories & HTML_ELEMENT_CATEGORIES_DEPEND_ON_INPUT_TYPE != 0 {
        // NB: An input element is labelable unless its type attribute is in the Hidden state.
        return element
            .element_core()
            .is_some_and(|core| core.class_state() != INPUT_TYPE_STATE_HIDDEN);
    }
    is_form_associated_custom_element(element)
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-lfe-labels
pub(crate) fn labels(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    make: impl FnOnce(CollectionRecipe) -> NonNull<CollectionCell>,
) -> Option<NonNull<CollectionCell>> {
    // Labelable elements and all input elements have a live NodeList object associated with them that represents the
    // list of label elements, in tree order, whose labeled control is the element in question. The labels IDL attribute
    // of labelable elements that are not form-associated custom elements, and the labels IDL attribute of input
    // elements, on getting, must return that NodeList object, and that same value must always be returned, unless this
    // element is an input element whose type attribute is in the Hidden state, in which case it must instead return
    // null.
    if !is_labelable(element) {
        return None;
    }
    let filter = CollectionFilter::LabelsOfElement;
    let recipe = CollectionRecipe {
        scope: filter.scope_of_cached_collection(),
        filter,
        flags: COLLECTION_OF_NODES,
        names: CollectionNames::default(),
    };
    Some(cached_collection_made_by(main_thread, element, filter, |_| {
        make(recipe)
    }))
}

/// https://html.spec.whatwg.org/multipage/forms.html#labeled-control
pub(crate) fn control(main_thread: &MainThread<'_>, label: NodeRef) -> Option<NodeRef> {
    let element = label.read(main_thread).as_element()?;

    // The for attribute may be specified to indicate a form control with which the caption is to be associated. If the
    // attribute is specified, the attribute's value must be the ID of a labelable element in the same tree as the
    // label element. If the attribute is specified and there is an element in the tree whose ID is equal to the value
    // of the for attribute, and the first such element in tree order is a labelable element, then that element is the
    // label element's labeled control.
    if let Some(for_attribute) = attribute(element, ak::fly_string_raw!("for")) {
        // NB: A label is an element, so its root is a parent node.
        return get_an_element_by_id(label.root(), for_attribute.units()).filter(|element| is_labelable(*element));
    }

    // If the for attribute is not specified, but the label element has a labelable element descendant, then the first
    // such descendant in tree order is the label element's labeled control.
    let mut current = label.next_in_subtree(label);
    while let Some(node) = current {
        if node.is_element() && is_labelable(node) {
            return Some(node);
        }
        current = node.next_in_subtree(label);
    }
    None
}

/// https://html.spec.whatwg.org/multipage/forms.html#dom-label-form
pub(crate) fn form(main_thread: &MainThread<'_>, label: NodeRef) -> Option<NodeRef> {
    // 1. If the label element has no labeled control, then return null.
    let labeled_control = control(main_thread, label)?;

    // 2. If the label element's labeled control is not a form-associated element, then return null.
    // 3. Return the label element's labeled control's form owner (which can still be null).
    // NB: Only a form-associated element has a form owner.
    form_owner(labeled_control)
}

/// Whether `element`, an element between the target of a click and a label element that contains it, is interactive
/// content, whose descendants' clicks the label's activation behavior ignores.
fn is_interactive_element(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    let has = |name: usize| {
        element
            .read(main_thread)
            .as_element()
            .is_some_and(|element| has_attribute(element, name))
    };
    match element.class_id() {
        NodeClassId::HTMLButtonElement
        | NodeClassId::HTMLDetailsElement
        | NodeClassId::HTMLEmbedElement
        | NodeClassId::HTMLIFrameElement
        | NodeClassId::HTMLLabelElement
        | NodeClassId::HTMLSelectElement
        | NodeClassId::HTMLTextAreaElement => true,
        NodeClassId::HTMLAnchorElement => has(ak::fly_string_raw!("href")),
        NodeClassId::HTMLAudioElement | NodeClassId::HTMLVideoElement => has(ak::fly_string_raw!("controls")),
        NodeClassId::HTMLImageElement => has(ak::fly_string_raw!("usemap")) || has(ak::fly_string_raw!("controls")),
        NodeClassId::HTMLInputElement => element
            .element_core()
            .is_some_and(|core| core.class_state() != INPUT_TYPE_STATE_HIDDEN),
        _ => false,
    }
}

/// Whether `click_target`, the target of a click whose activation target is `label`, a label element, is an
/// interactive content descendant of `label`, or a descendant of one, which the dispatch asks before listeners run.
pub(crate) fn is_interactive_descendant_event_target(
    main_thread: &MainThread<'_>,
    label: NodeRef,
    click_target: Option<NodeRef>,
) -> bool {
    let mut interactive = false;
    let mut current = click_target;
    while let Some(node) = current {
        if node == label {
            return interactive;
        }
        interactive = interactive || is_interactive_element(main_thread, node);
        current = node.parent();
    }
    false
}

/// The activation behavior of label elements, with whether the target of the click was an interactive content
/// descendant of the label, as it was before listeners ran.
/// https://html.spec.whatwg.org/multipage/forms.html#the-label-element:activation-behaviour
pub(crate) fn activation_behavior(
    main_thread: &mut MainThread<'_>,
    label: NodeRef,
    event: EventRef,
    is_interactive_descendant: bool,
) {
    // The label element's exact default presentation and behavior, in particular what its activation behavior might
    // be, if anything, should match the platform's label behavior. The activation behavior of a label element for
    // events targeted at interactive content descendants of a label element, and any descendants of those interactive
    // content descendants, must be to do nothing.
    if is_interactive_descendant {
        return;
    }

    // AD-HOC: Click and focus the control, matching typical platform behavior.
    //         This matches the behavior of html_element::click(), but the original event properties are preserved.
    let core = label.element_core().expect("a label element is an element");
    if core.class_state() & LABEL_CLICK_IN_PROGRESS != 0 {
        return;
    }

    let Some(control) = control(main_thread, label) else {
        return;
    };

    // NB: C++ ignores a click that ends a drag selection, which it checks as it clicks the control. That check and
    //     this one read state that neither changes.
    if is_disabled_form_control(main_thread, control) {
        return;
    }

    core.set_class_state(core.class_state() | LABEL_CLICK_IN_PROGRESS);
    let clicked = hooks::click_labeled_control(main_thread, label, event, control);
    let core = label.element_core().expect("a label element is an element");
    core.set_class_state(core.class_state() & !LABEL_CLICK_IN_PROGRESS);
    if !clicked {
        return;
    }

    run_focusing_steps_for(main_thread, control);
}

/// The labeled control of `label`, a label element, for C++.
/// https://html.spec.whatwg.org/multipage/forms.html#labeled-control
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_label_control(label: EntryNode<'_>) -> *const NodeCell {
    let (main_thread, label) = label.enter();
    control(&main_thread, label).map_or(core::ptr::null(), |control| core::ptr::from_ref(control.cell()))
}
