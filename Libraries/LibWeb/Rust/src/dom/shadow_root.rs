/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Attaching a shadow root, and the link between a shadow host and its shadow root.
//! https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
//!
//! A shadow root's delegates focus, available to element internals, declarative, clonable and serializable live in the
//! SHADOW_ROOT_* flags of its ShadowRootCore, and its mode in the NODE_IS_CLOSED_SHADOW_ROOT flag of its node core. Its
//! custom element registry, and what attaching it means for the style engine and layout, stay with C++, which runs the
//! last steps of attaching it.

use crate::dom::entry_node::EntryNode;
use ak::Utf16StringUnits;

use super::attributes::HTML_NAMESPACE;
use super::document_shadow_roots;
use super::document_shadow_roots::ShadowRootList;
use super::hooks;
use super::links::change_associated_animation_count;
use super::node_objects;
use super::node_ref::NodeRef;
use super::node_ref::NullableNodeRef;
use super::node_ref::RawNullableNodeRef;
use super::prefix::CUSTOM_ELEMENT_STATE_CUSTOM;
use super::prefix::CUSTOM_ELEMENT_STATE_PRECUSTOMIZED;
use super::prefix::ElementPrefix;
use super::qualified_name::is_valid_element_local_name;
use super::remove::remove_all_children;
use super::slots::SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
use super::slots::SHADOW_ROOT_CLONABLE;
use super::slots::SHADOW_ROOT_DECLARATIVE;
use super::slots::SHADOW_ROOT_DELEGATES_FOCUS;
use super::slots::SHADOW_ROOT_HAS_SLOTS_NEEDING_ASSIGNMENT;
use super::slots::SHADOW_ROOT_SERIALIZABLE;
use super::slots::ShadowRootCore;
use super::strings::FlyStringField;
use super::strings::units_contain_ascii;
use super::strings::units_contain_ascii_uppercase;
use super::strings::units_equal_ascii;
use crate::css::style::scope_sheets;
use crate::css::style::style_nodes;
use crate::css::style::tree::TreeScopeID;
use crate::html::custom_element_registry::CustomElementDefinition;
use crate::html::custom_element_registry::is_value;
use crate::html::custom_element_registry::look_up_a_custom_element_definition;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::stage::MainThread;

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

/// The arguments of attaching a shadow root but the element and the custom element registry, which C++ sets.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct AttachShadowRootOptions {
    /// Whether the mode is "closed".
    pub closed: bool,
    pub clonable: bool,
    pub serializable: bool,
    pub delegates_focus: bool,
    /// The slot assignment, as SLOT_ASSIGNMENT_*.
    pub slot_assignment: u8,
}

/// How the steps of attaching a shadow root that Rust runs end.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachShadowRootResult {
    /// A new shadow root was made, which C++ gives its registry and sets as the element's shadow root.
    Created,
    /// The element's declarative shadow root was reused, which ends the algorithm.
    Reused,
    /// A "NotSupportedError" DOMException: the element's namespace is not the HTML namespace.
    NotHtmlNamespace,
    /// A "NotSupportedError" DOMException: the element's local name is not a valid shadow host name.
    InvalidShadowHostName,
    /// A "NotSupportedError" DOMException: the element's custom element definition disables shadow.
    ShadowDisabled,
    /// A "NotSupportedError" DOMException: the element is a shadow host whose shadow root is not a declarative one of
    /// the mode.
    AlreadyShadowHost,
}

/// The prefix of the element `element`.
#[inline(always)]
fn element_prefix(element: &NodeRef) -> &ElementPrefix {
    element.element_prefix().expect("only an element has an element prefix")
}

/// The core of the shadow root `shadow_root`.
#[inline(always)]
pub(super) fn core_of(shadow_root: &NodeRef) -> &ShadowRootCore {
    shadow_root
        .shadow_root_core()
        .expect("a shadow root has a shadow root core")
}

/// Steps 1 to 11 of attaching a shadow root with `element`, `options` and a registry, which C++ runs the rest of.
/// https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
///
/// Can run script, as removing the children of a declarative shadow root does.
fn attach_a_shadow_root(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    options: &AttachShadowRootOptions,
) -> Result<Option<NodeRef>, AttachShadowRootResult> {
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
        return Err(AttachShadowRootResult::NotHtmlNamespace);
    }

    // 2. If element’s local name is not a valid shadow host name, then throw a "NotSupportedError" DOMException.
    if !is_valid_shadow_host_name(name.local_name()) {
        return Err(AttachShadowRootResult::InvalidShadowHostName);
    }

    // 3. If element’s local name is a valid custom element name, or element’s is value is not null:
    // OPTIMIZATION: The is value is kept in the element's rare data, so an element without rare data has no is value.
    // SAFETY: The element is live, and C++ does not change it during the call.
    let may_have_is_value = unsafe { element_prefix(&element).has_rare_data() };
    let is = may_have_is_value.then(|| is_value(element)).flatten();
    if is.is_some() || is_valid_custom_element_name(name.local_name()) {
        // 1. Let definition be the result of looking up a custom element definition given element’s custom element
        //    registry, its namespace, its local name, and its is value.
        let definition =
            look_up_a_custom_element_definition(look_up_a_custom_element_registry(element), name, is.as_ref());

        // 2. If definition is non-null and definition’s disable shadow is true, then throw a "NotSupportedError"
        //    DOMException.
        if definition.is_some_and(CustomElementDefinition::disable_shadow) {
            return Err(AttachShadowRootResult::ShadowDisabled);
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
            return Err(AttachShadowRootResult::AlreadyShadowHost);
        }

        // 3. Otherwise:
        //    1. Remove all of currentShadowRoot’s children, in tree order.
        remove_all_children(main_thread, current_shadow_root, false);

        //    2. Set currentShadowRoot’s declarative to false.
        core_of(&current_shadow_root).remove_flags(SHADOW_ROOT_DECLARATIVE);

        //    3. Return.
        return Ok(None);
    }

    // 5. Let shadow be a new shadow root whose node document is element’s node document, host is this, and mode is
    //    mode.
    let shadow = node_objects::create_shadow_root(main_thread, element.document(), element, options.closed);
    hooks::construct_shadow_root(main_thread, shadow);

    // 6. Set shadow’s delegates focus to delegatesFocus.
    let mut flags = 0;
    if options.delegates_focus {
        flags |= SHADOW_ROOT_DELEGATES_FOCUS;
    }

    // 7. If element’s custom element state is "precustomized" or "custom", then set shadow’s available to element
    //    internals to true.
    if matches!(
        element_prefix(&element).custom_element_state.get(),
        CUSTOM_ELEMENT_STATE_PRECUSTOMIZED | CUSTOM_ELEMENT_STATE_CUSTOM
    ) {
        flags |= SHADOW_ROOT_AVAILABLE_TO_ELEMENT_INTERNALS;
    }

    // 8. Set shadow’s slot assignment to slotAssignment.
    core_of(&shadow).set_slot_assignment(options.slot_assignment);

    // 9. Set shadow’s declarative to false.
    // NB: A new shadow root's declarative is false.

    // 10. Set shadow’s clonable to clonable.
    if options.clonable {
        flags |= SHADOW_ROOT_CLONABLE;
    }

    // 11. Set shadow’s serializable to serializable.
    if options.serializable {
        flags |= SHADOW_ROOT_SERIALIZABLE;
    }
    core_of(&shadow).add_flags(flags);

    Ok(Some(shadow))
}

/// Runs steps 1 to 11 of attaching a shadow root with `element` and `options`, for DOM::Element, setting `shadow` to
/// the new shadow root where it makes one.
/// https://dom.spec.whatwg.org/#concept-attach-a-shadow-root
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_attach_a_shadow_root(
    element: EntryNode<'_>,
    options: &AttachShadowRootOptions,
    shadow: &mut NullableNodeRef,
) -> AttachShadowRootResult {
    let (mut main_thread, element) = element.enter();
    match attach_a_shadow_root(&mut main_thread, element, options) {
        Ok(Some(new_shadow)) => {
            *shadow = NullableNodeRef::from(Some(new_shadow));
            AttachShadowRootResult::Created
        }
        Ok(None) => AttachShadowRootResult::Reused,
        Err(result) => result,
    }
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

/// Has the document of `shadow_root` forget it, for DOM::ShadowRoot::finalize().
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_shadow_root_finalize(shadow_root: EntryNode<'_>) {
    let (_, shadow_root) = shadow_root.enter();
    unregister(shadow_root.document(), shadow_root);
}

/// Sets the shadow root of `element` to `shadow_root`, or to null: unlinks the old shadow root from `element`, which
/// leaves it disconnected, and links the new one, which has no children, as connected as `element` is. The counts of
/// associated animations follow.
fn set_shadow_root(element: NodeRef, shadow_root: Option<NodeRef>) {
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
    core.set_shadow_root(shadow_root.map(NodeRef::pointer));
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

/// Sets the shadow root of `element` to `shadow_root`, or to null, see [`set_shadow_root`], for DOM::Element, which
/// does what that means for the style engine and layout.
///
/// # Safety
///
/// The nodes must be live, `element` an element, `shadow_root` null or a shadow root with no children and no host but
/// `element`, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_set_shadow_root(element: EntryNode<'_>, shadow_root: RawNullableNodeRef) {
    let (_, element) = element.enter();
    set_shadow_root(element, shadow_root.into());
}
