/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Attaching a shadow root, and the link between a shadow host and its shadow root.
//! https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
//!
//! A shadow root's delegates focus, available to element internals, declarative, clonable and serializable live in the
//! SHADOW_ROOT_* flags of its ShadowRootCore, and its mode in the NODE_IS_CLOSED_SHADOW_ROOT flag of its node core.

use ak::Utf16StringUnits;

use super::attributes::HTML_NAMESPACE;
use super::bindings::may_run_script_and_node;
use super::devtools_changes;
use super::document_shadow_roots;
use super::document_shadow_roots::ShadowRootList;
use super::element_steps::run_removing_steps;
use super::hooks::IsSubtreeRoot;
use super::layout_invalidation::LayoutTreeUpdateReason;
use super::layout_invalidation::set_needs_layout_tree_update;
use super::links::change_associated_animation_count;
use super::node::NodeCell;
use super::node_objects;
use super::node_ref::NodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_PRECUSTOMIZED;
use super::prefix::ElementPrefix;
use super::qualified_name::is_valid_element_local_name;
use super::range::selection_leaves_dropped_shadow_tree;
use super::remove::detach_remaining_layout_nodes;
use super::remove::remove_all_children;
use super::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DECLARATIVE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT;
use super::slots::SHADOW_ROOT_IS_USER_AGENT_INTERNAL;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::slots::SLOT_ASSIGNMENT_MANUAL;
use super::slots::ShadowRootCore;
use super::slots::note_assigned_slot_changed;
use super::strings::FlyStringField;
use super::strings::units_contain_ascii;
use super::strings::units_contain_ascii_uppercase;
use super::strings::units_equal_ascii;
use super::tree::for_each_shadow_including_descendant;
use crate::css::state_invalidation::republish_focus_within;
use crate::css::state_invalidation::subtree_holds_focus_within_source;
use crate::css::style::arrival_walk::record_shadow_root_connected;
use crate::css::style::departure_walk::record_shadow_tree_disconnecting;
use crate::css::style::scope_sheets;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::style_nodes;
use crate::css::style::tree::TreeScopeID;
use crate::html::custom_element_registry::CustomElementDefinition;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_element_registry::is_a_global_custom_element_registry;
use crate::html::custom_element_registry::is_value;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::focus::focused_area;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::OnMainThread;
use crate::stage::TreeChange;

pub(crate) fn is_valid_custom_element_name(name: &FlyStringField) -> bool {
    is_valid_custom_element_name_units(name.units())
}

/// https://html.spec.whatwg.org/multipage/custom-elements.html#valid-custom-element-name
pub fn is_valid_custom_element_name_units(name: Utf16StringUnits<'_>) -> bool {
    // OPTIMIZATION: A valid custom element name must contain a hyphen. Check this first so ordinary built-in element
    //               names do not need the more expensive element local name validation below.
    if !units_contain_ascii(name, b'-') {
        return false;
    }

    // A string name is a valid custom element name if all of the following are true:
    // - name is a valid element local name;
    if !is_valid_element_local_name(name) {
        return false;
    }

    // - name's 0th code point is an ASCII lower alpha;
    let first = match name {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.first().copied().map(u16::from),
        Utf16StringUnits::Utf16(units) => units.first().copied(),
    };
    if !first.is_some_and(|unit| (u16::from(b'a')..=u16::from(b'z')).contains(&unit)) {
        return false;
    }

    // - name does not contain any ASCII upper alphas;
    // - name contains a U+002D (-); and
    if units_contain_ascii_uppercase(name) {
        return false;
    }

    // - name is not one of the following:
    //   - "annotation-xml"
    //   - "color-profile"
    //   - "font-face"
    //   - "font-face-src"
    //   - "font-face-uri"
    //   - "font-face-format"
    //   - "font-face-name"
    //   - "missing-glyph"
    ![
        "annotation-xml",
        "color-profile",
        "font-face",
        "font-face-src",
        "font-face-uri",
        "font-face-format",
        "font-face-name",
        "missing-glyph",
    ]
    .iter()
    .any(|reserved| units_equal_ascii(name, reserved))
}

/// https://dom.spec.whatwg.org/#valid-shadow-host-name
fn is_valid_shadow_host_name(name: &FlyStringField) -> bool {
    // A valid shadow host name is:
    // - a valid custom element name
    // - "article", "aside", "blockquote", "body", "div", "footer", "h1", "h2", "h3", "h4", "h5", "h6", "header",
    //   "main", "nav", "p", "section", or "span"
    is_valid_custom_element_name(name)
        || [
            "article",
            "aside",
            "blockquote",
            "body",
            "div",
            "footer",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "header",
            "main",
            "nav",
            "p",
            "section",
            "span",
        ]
        .iter()
        .any(|valid| units_equal_ascii(name.units(), valid))
}

/// The arguments of attaching a shadow root but the element.
#[derive(Clone, Copy)]
pub(crate) struct AttachShadowRootOptions {
    pub(crate) closed: bool,
    pub(crate) delegates_focus: bool,
    pub(crate) serializable: bool,
    /// One of SLOT_ASSIGNMENT_*.
    pub(crate) slot_assignment: u8,
    pub(crate) clonable: bool,
    pub(crate) registry: Option<CustomElementRegistry>,
}

/// Which "NotSupportedError" DOMException attaching a shadow root threw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachShadowRootError {
    NotHtmlNamespace,
    InvalidShadowHostName,
    ShadowDisabled,
    AlreadyShadowHost,
    UnsuitableCustomElementRegistry,
}

impl AttachShadowRootError {
    pub fn message(self) -> &'static str {
        match self {
            Self::NotHtmlNamespace => "Element's namespace is not the HTML namespace",
            Self::InvalidShadowHostName => "Element's local name is not a valid shadow host name",
            Self::ShadowDisabled => "Cannot attach a shadow root to a custom element that has disabled shadow roots",
            Self::AlreadyShadowHost => "Element already is a shadow host",
            Self::UnsuitableCustomElementRegistry => {
                "'customElementRegistry' in ShadowRootInit must either be scoped or the document's custom element registry."
            }
        }
    }
}

#[inline(always)]
fn element_prefix(element: &NodeRef) -> &ElementPrefix {
    element.element_prefix().expect("only an element has an element prefix")
}

#[inline(always)]
pub(crate) fn core_of(shadow_root: &NodeRef) -> &ShadowRootCore {
    shadow_root
        .shadow_root_core()
        .expect("a shadow root has a shadow root core")
}

/// https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
///
/// Can run script, as removing the children of a declarative shadow root does.
pub(crate) fn attach_a_shadow_root(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    options: &AttachShadowRootOptions,
) -> Result<(), AttachShadowRootError> {
    let name = element
        .element_core()
        .expect("only an element can be a shadow host")
        .qualified_name()
        .parts();

    // 1. If element’s namespace is not the HTML namespace, then throw a "NotSupportedError" DOMException.
    if !name
        .namespace()
        .is_some_and(|namespace| units_equal_ascii(namespace.units(), HTML_NAMESPACE))
    {
        return Err(AttachShadowRootError::NotHtmlNamespace);
    }

    // 2. If element’s local name is not a valid shadow host name, then throw a "NotSupportedError" DOMException.
    if !is_valid_shadow_host_name(name.local_name()) {
        return Err(AttachShadowRootError::InvalidShadowHostName);
    }

    // 3. If element’s local name is a valid custom element name, or element’s is value is non-null:
    // OPTIMIZATION: The is value is kept in the element's rare data, so an element without rare data has no is value.
    let may_have_is_value = element_prefix(&element).has_rare_data();
    let is = may_have_is_value.then(|| is_value(element)).flatten();
    if is.is_some() || is_valid_custom_element_name(name.local_name()) {
        // 1. Let definition be the result of looking up a custom element definition given element’s custom element
        //    registry, its namespace, its local name, and its is value.
        let definition =
            look_up_a_custom_element_definition(look_up_a_custom_element_registry(element), name, is.as_ref());

        // 2. If definition is non-null and definition’s disable shadow is true, then throw a "NotSupportedError"
        //    DOMException.
        if definition.is_some_and(CustomElementDefinition::disable_shadow) {
            return Err(AttachShadowRootError::ShadowDisabled);
        }
    }

    // 4. If element is a shadow host:
    if let Some(current_shadow_root) = element.shadow_root() {
        // 1. Let currentShadowRoot be element’s shadow root.
        // 2. If any of the following are true:
        //    - currentShadowRoot’s declarative is false; or
        //    - currentShadowRoot’s mode is not mode,
        //    then throw a "NotSupportedError" DOMException.
        if core_of(&current_shadow_root).flags() & SHADOW_ROOT_DECLARATIVE == 0
            || current_shadow_root.is_closed_shadow_root() != options.closed
        {
            return Err(AttachShadowRootError::AlreadyShadowHost);
        }

        // 3. Remove all of currentShadowRoot’s children, in tree order.
        remove_all_children(main_thread, current_shadow_root, false);

        // 4. Set currentShadowRoot’s declarative to false.
        core_of(&current_shadow_root).remove_flags(SHADOW_ROOT_DECLARATIVE);

        // 5. Return.
        return Ok(());
    }

    // 5. Let shadow be the result of creating a node that implements ShadowRoot, given element’s node document.
    // 6. Set shadow’s host to element.
    // 7. Set shadow’s mode to mode.
    let shadow = node_objects::create_shadow_root(main_thread, element.document(), element, options.closed);

    // 8. Set shadow’s delegates focus to delegatesFocus.
    let mut flags = 0;
    if options.delegates_focus {
        flags |= SHADOW_ROOT_DELEGATES_FOCUS;
    }

    // 9. If element’s custom element state is "precustomized" or "custom", then set shadow’s available to element
    //    internals to true.
    if matches!(
        element_prefix(&element).core.custom_element_state(),
        CUSTOM_ELEMENT_STATE_PRECUSTOMIZED | CUSTOM_ELEMENT_STATE_CUSTOM
    ) {
        flags |= SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
    }

    // 10. Set shadow’s declarative to false.
    // NB: A new shadow root's declarative is false.

    // 11. Set shadow’s serializable to serializable.
    if options.serializable {
        flags |= SHADOW_ROOT_SERIALIZABLE;
    }

    // 12. Set shadow’s slot assignment to slotAssignment.
    core_of(&shadow).set_slot_assignment(options.slot_assignment);

    // 13. Set shadow’s clonable to clonable.
    if options.clonable {
        flags |= SHADOW_ROOT_CLONABLE;
    }
    core_of(&shadow).add_flags(flags);

    // 14. Set shadow’s custom element registry to registry.
    core_of(&shadow).custom_element_registry().set(options.registry);

    // NB: A shadow root with no slots yet takes the host's children out of the flat tree, and with them any chain of a
    //     state that propagates along it.
    let propagating_state_source = focused_area(element.document())
        .filter(|source| *source != element && subtree_holds_focus_within_source(element, *source));

    // 15. Set element’s shadow root to shadow.
    set_shadow_root(main_thread, element, Some(shadow));
    devtools_changes::note_children_changed(main_thread, element);

    // NB: This takes the children out of the flat tree until a slot takes them.
    for child in element.children().filter(|child| child.is_element()) {
        note_assigned_slot_changed(child);
    }
    if let Some(source) = propagating_state_source {
        republish_focus_within(source);
        republish_focus_within(element);
    }
    Ok(())
}

/// https://dom.spec.whatwg.org/#dictdef-shadowrootinit
pub struct ShadowRootInit {
    pub closed: bool,
    pub delegates_focus: bool,
    /// One of SLOT_ASSIGNMENT_*.
    pub slot_assignment: u8,
    pub clonable: bool,
    pub serializable: bool,
    pub custom_element_registry: Option<Option<CustomElementRegistry>>,
}

/// https://dom.spec.whatwg.org/#dom-element-attachshadow
///
/// Can run script, see [`attach_a_shadow_root`].
pub fn attach_shadow(
    cx: impl OnMainThread,
    this: &NodeCell,
    init: &ShadowRootInit,
) -> Result<NodeRef, AttachShadowRootError> {
    let (mut main_thread, this) = may_run_script_and_node(cx, this);

    // 1. Let registry be this’s node document’s custom element registry.
    // 2. If init["customElementRegistry"] exists, then set registry to it.
    let registry = init
        .custom_element_registry
        .unwrap_or_else(|| CustomElementRegistry::of_document(this.document()));

    // 3. If registry is non-null, registry’s is scoped is false, and registry is not this’s node document’s custom
    //    element registry, then throw a "NotSupportedError" DOMException.
    if is_a_global_custom_element_registry(registry) && registry != CustomElementRegistry::of_document(this.document())
    {
        return Err(AttachShadowRootError::UnsuitableCustomElementRegistry);
    }

    // 4. Run attach a shadow root with this, init["mode"], init["delegatesFocus"], init["serializable"],
    //    init["slotAssignment"], init["clonable"], and registry.
    attach_a_shadow_root(
        &mut main_thread,
        this,
        &AttachShadowRootOptions {
            closed: init.closed,
            delegates_focus: init.delegates_focus,
            serializable: init.serializable,
            slot_assignment: init.slot_assignment,
            clonable: init.clonable,
            registry,
        },
    )?;

    // 5. Return this’s shadow root.
    Ok(this.shadow_root().expect("a shadow root was attached"))
}

/// Whether `host` has no shadow root yet, and takes one now. A style update that was put off can make the shadow root of
/// `host` itself, so it runs before the question rather than as the shadow root is made.
pub(crate) fn needs_user_agent_shadow_root(main_thread: &mut MayRunScript<'_>, host: NodeRef) -> bool {
    if host.shadow_root().is_some() {
        return false;
    }
    flush_deferred_style_change_event(main_thread, host.document());
    host.shadow_root().is_none()
}

/// Makes a closed shadow root, which is user agent internal, the shadow root of `host`, an element without one, with
/// manual slot assignment where `manual_slot_assignment` says so, and returns it.
pub(crate) fn create_user_agent_shadow_root(
    main_thread: &mut MayRunScript<'_>,
    host: NodeRef,
    manual_slot_assignment: bool,
) -> NodeRef {
    let shadow_root = node_objects::create_shadow_root(main_thread, host.document(), host, true);
    core_of(&shadow_root).add_flags(SHADOW_ROOT_IS_USER_AGENT_INTERNAL);
    if manual_slot_assignment {
        core_of(&shadow_root).set_slot_assignment(SLOT_ASSIGNMENT_MANUAL);
    }
    set_shadow_root(main_thread, host, Some(shadow_root));
    shadow_root
}

/// Makes the shadow root of `host`, an element that is being created, as [`create_user_agent_shadow_root`] does.
pub(crate) fn create_user_agent_shadow_root_of_new_element(main_thread: &mut MainThread<'_>, host: NodeRef) {
    assert!(
        !host.is_connected() && host.parent().is_none(),
        "no tree holds a new element"
    );
    let shadow_root = create_detached_user_agent_shadow_root(main_thread, host);
    host.element_core()
        .expect("only an element has a shadow root")
        .set_shadow_root_of_new_element(shadow_root.pointer());
    shadow_root
        .document_fragment_core()
        .expect("a shadow root is a DocumentFragment")
        .set_host(Some(host.pointer()));
}

/// Makes a closed shadow root without children, which is user agent internal, whose host is `host`, but which is not the
/// shadow root of `host`, and returns it.
pub(super) fn create_detached_user_agent_shadow_root(main_thread: &mut MainThread<'_>, host: NodeRef) -> NodeRef {
    let shadow_root = node_objects::create_shadow_root(main_thread, host.document(), host, true);
    core_of(&shadow_root).add_flags(SHADOW_ROOT_IS_USER_AGENT_INTERNAL);
    shadow_root
}

/// Removes the shadow root of `host`, an element, if it has one, which is internal to the user agent.
pub(crate) fn remove_shadow_root(main_thread: &mut MayRunScript<'_>, host: NodeRef) {
    if let Some(shadow_root) = host.shadow_root() {
        selection_leaves_dropped_shadow_tree(main_thread, shadow_root);
    }
    set_shadow_root(main_thread, host, None);
}

pub(super) fn register(document: NodeRef, shadow_root: NodeRef) {
    document_shadow_roots::append(document, ShadowRootList::All, shadow_root);
    // OPTIMIZATION: A new root has no sheet and no rule its scope published, so it changes nothing the walks over the
    //               scopes after a style sheet set change collect. Its first sheet changes the set when it arrives.
    // NB: A new root settles and publishes its counter style registry in the next style update.
    scope_sheets::note_counter_style_scope_to_settle(document, shadow_root);
}

fn unregister(document: NodeRef, shadow_root: NodeRef) {
    document_shadow_roots::remove(document, ShadowRootList::All, shadow_root);
    document_shadow_roots::remove(document, ShadowRootList::NeedingSlotAssignment, shadow_root);
    document_shadow_roots::remove(document, ShadowRootList::WithCounterStylesToSettle, shadow_root);
    document.document_core().note_style_sheet_set_change();
    scope_sheets::shadow_root_left_document(document, shadow_root);
}

pub(super) fn did_change_document(shadow_root: NodeRef, old_document: NodeRef) {
    let document = shadow_root.document();
    unregister(old_document, shadow_root);
    register(document, shadow_root);
    // NB: Unlike a new root, this one may bring sheets along.
    document.document_core().note_style_sheet_set_change();
    if core_of(&shadow_root).flags() & SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT != 0 {
        document_shadow_roots::append(document, ShadowRootList::NeedingSlotAssignment, shadow_root);
    }

    // Identities belong to one document's engine, so the root and its scope have to be minted again in the new one. Its
    // sheets are re-adopted through the CSSOM, which is what attaches them to the new identities. Attaching a sheet
    // names even a disconnected root, so the old document's node table may still hold it.
    if let Some(style_node) = shadow_root.style_node_id() {
        style_nodes::unregister(old_document, style_node);
        shadow_root.set_style_node_id(None);
    }
    shadow_root
        .document_fragment_core()
        .expect("a shadow root is a DocumentFragment")
        .set_style_engine_tree_scope(TreeScopeID::DOCUMENT);
}

pub(super) fn finalize(shadow_root: NodeRef) {
    unregister(shadow_root.document(), shadow_root);
}

/// Unlinks the old shadow root of `element` from it, which leaves it disconnected, and links `shadow_root`, which has
/// no children, as connected as `element` is. The counts of associated animations follow.
fn link_shadow_root(tree: &mut TreeChange<'_, '_>, element: NodeRef, shadow_root: Option<NodeRef>) {
    let core = element.element_core().expect("only an element has a shadow root");
    if let Some(old_shadow_root) = element.shadow_root() {
        let count = old_shadow_root.associated_animation_count_in_subtree().get();
        if count != 0 {
            change_associated_animation_count(element, -(count as i32));
        }
        old_shadow_root
            .document_fragment_core()
            .expect("a shadow root is a DocumentFragment")
            .set_host(None);
        old_shadow_root.core().set_is_connected(false);
    }
    core.set_shadow_root(tree, shadow_root.map(NodeRef::pointer));
    if let Some(shadow_root) = shadow_root {
        // NB: Children shouldn't be set on shadow roots until the shadow root is attached to a host so that they
        //     correctly inherit connectedness.
        assert!(shadow_root.first_child().is_none());
        shadow_root
            .document_fragment_core()
            .expect("a shadow root is a DocumentFragment")
            .set_host(Some(element.pointer()));
        shadow_root.core().set_is_connected(element.core().is_connected());
        let count = shadow_root.associated_animation_count_in_subtree().get();
        if count != 0 {
            change_associated_animation_count(element, count as i32);
        }
    }
}

/// Sets the shadow root of `element` to `shadow_root`, a shadow root with no children, or to null.
fn set_shadow_root(main_thread: &mut MayRunScript<'_>, element: NodeRef, shadow_root: Option<NodeRef>) {
    flush_deferred_style_change_event(main_thread, element.document());
    // NB: The style update can have changed the shadow root of an element that shows its state in one.
    let old_shadow_root = element.shadow_root();
    if old_shadow_root == shadow_root {
        return;
    }
    main_thread.change_tree(|tree| {
        let old_connected_shadow_root = old_shadow_root.filter(|_| element.is_connected());
        if let Some(old_shadow_root) = old_connected_shadow_root {
            detach_remaining_layout_nodes(tree, old_shadow_root);
            record_shadow_tree_disconnecting(tree, old_shadow_root);
        }

        link_shadow_root(tree, element, shadow_root);

        // NB: We don't need to run the removed steps if the children have already been disconnected (or were never
        //     connected in the first place)
        if let Some(old_shadow_root) = old_connected_shadow_root {
            for_each_shadow_including_descendant(old_shadow_root, &mut |descendant| {
                run_removing_steps(tree, descendant, IsSubtreeRoot::No, old_shadow_root, old_shadow_root);
            });
        }
    });
    // A root attached to a connected host takes its StyleNodeID now rather than when a child first needs it, so that a
    // root that stays empty is named too.
    if let Some(shadow_root) = shadow_root {
        record_shadow_root_connected(shadow_root);
    }
    set_needs_layout_tree_update(main_thread, element, LayoutTreeUpdateReason::StyleChange);
}
