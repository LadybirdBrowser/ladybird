/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::abstract_element::{AbstractElement, NO_PSEUDO_ELEMENT};
use super::cssom_view::host_of;
use super::entry_node::EntryNode;
use super::node_ref::NodeRef;
use super::pseudo_element::{ensure_synthetic_pseudo_element, referenced_element};
use crate::css::custom_properties::CustomPropertyStore;
use crate::css::selector::PseudoElementType;
use crate::css::style::bridge::style_engine_record_custom_property_environment;
use crate::css::style::custom_property_environments::{environment_identity, retained_store};
use crate::css::style::engine_calls::{
    held_environment, set_element_custom_property_data, set_pseudo_element_custom_property_data,
};
use crate::css::style::style_computer::{
    engine_custom_property_declarations_over, engine_custom_property_environment, environment_engine_hands_down,
    inheritable_custom_property_environment, is_engine_custom_property_environment, note_custom_property_environments,
    optional_identity,
};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use std::ffi::c_void;
use std::sync::Arc;

const COMPUTED_PSEUDO_ELEMENTS: [u8; 9] = [
    PseudoElementType::Before as u8,
    PseudoElementType::After as u8,
    PseudoElementType::FirstLetter as u8,
    PseudoElementType::Selection as u8,
    PseudoElementType::SearchText as u8,
    PseudoElementType::SearchTextCurrent as u8,
    PseudoElementType::SpellingError as u8,
    PseudoElementType::Backdrop as u8,
    PseudoElementType::Marker as u8,
];

impl AbstractElement {
    // NB: C++ passes the pseudo-element in 32 bits. rustc takes the upper bits of a narrower parameter to be zero, which
    //     GCC does not hold to.
    fn from_host(element: NodeRef, pseudo_element: u32) -> Self {
        let pseudo_element = u8::try_from(pseudo_element).expect("a pseudo-element fits in a byte");
        Self {
            element,
            pseudo_element: (pseudo_element != NO_PSEUDO_ELEMENT).then_some(pseudo_element),
        }
    }

    /// The custom properties of an element-reference pseudo-element are held by the element it stands for.
    pub(super) fn custom_property_data_holder(self) -> Option<Self> {
        match self.pseudo_element {
            Some(pseudo_element) if !self.is_synthetic_pseudo_element() => Some(Self {
                element: referenced_element(self.element, pseudo_element)?,
                pseudo_element: None,
            }),
            _ => Some(self),
        }
    }

    pub(crate) fn installed_custom_property_environment(self, main_thread: &MainThread<'_>) -> u64 {
        self.installed_style(main_thread)
            .map_or(0, |record| style_engine_record_custom_property_environment(record))
    }

    pub(crate) fn custom_property_data_is_animation_overlay(self, main_thread: &MainThread<'_>) -> bool {
        let Some(holder) = self.custom_property_data_holder() else {
            return false;
        };
        let (Some(style_node), Some(host)) = (holder.element.style_node_id(), host_of(main_thread, holder.element))
        else {
            return false;
        };
        held_environment(host, style_node, holder.pseudo_element).is_animation_overlay()
    }

    pub(crate) fn set_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        data: Option<Arc<CustomPropertyStore>>,
    ) {
        // The element's animations keep sampling their values over whatever its style resolves to.
        if self.custom_property_data_is_animation_overlay(main_thread) {
            let current = self
                .custom_property_data(main_thread)
                .expect("an animation overlay has custom properties");
            if data.as_ref().is_some_and(|data| Arc::ptr_eq(data, &current)) {
                self.install_custom_property_data(main_thread, read, data, true);
                return;
            }
            if current.chain_parent().map(Arc::as_ptr) == data.as_ref().map(Arc::as_ptr) {
                return;
            }
            let overlay = current.laid_over(data);
            self.install_custom_property_data(main_thread, read, Some(overlay), true);
            return;
        }
        self.install_custom_property_data(main_thread, read, data, false);
    }

    /// An element and its synthetic pseudo-elements hold the custom-property environment of their records. The style
    /// engine keeps the ones lying over that; the element keeps no copy of its own. This is the only place they move.
    fn install_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        data: Option<Arc<CustomPropertyStore>>,
        is_animation_overlay: bool,
    ) {
        assert!(data.is_some() || !is_animation_overlay);

        // FIXME: In the case that an originating element doesn't support a given element-reference pseudo-element
        //        we will end up here, we can't create an element-reference pseudo-element on demand to store the
        //        custom property data so we just ignore it.
        //
        //        The issue with this is it means the relevant custom properties aren't included in
        //        getComputedStyle, which would be fixed if we stored CustomPropertyData on the computed style
        //        instead of on the Element/PseudoElement directly. Chrome displays this same (presumably broken)
        //        behavior whereas Firefox includes the properties in getComputedStyle.
        let Some(holder) = self.custom_property_data_holder() else {
            return;
        };
        let Some(style_node) = holder.element.style_node_id() else {
            assert!(data.is_none());
            return;
        };
        // NB: What the record holds already lies over nothing.
        let environment = holder.installed_custom_property_environment(main_thread);
        let data = data.filter(|data| is_animation_overlay || environment_identity(data) != environment);

        let document = holder.element.document();
        let host: &DocumentHost = document
            .document_core()
            .style_engine_host()
            .expect("a document with style nodes has a style engine");
        let Some(pseudo_element) = holder.pseudo_element else {
            if let Some(data) = &data {
                note_custom_property_environments(document, host, read, data, is_animation_overlay);
            }
            set_element_custom_property_data(host, style_node, data, is_animation_overlay);
            return;
        };
        if let Some(data) = &data {
            ensure_synthetic_pseudo_element(main_thread, holder.element, pseudo_element);
            // An animation overlay names the environment it lies over, which the engine resolves the pseudo-element's
            // own custom properties over as the animated values replace theirs.
            if is_animation_overlay {
                note_custom_property_environments(document, host, read, data, true);
            }
        }
        set_pseudo_element_custom_property_data(host, style_node, pseudo_element, data, is_animation_overlay);
    }

    fn inherited_custom_property_environment(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
    ) -> Option<Arc<CustomPropertyStore>> {
        let parent = self.element_to_inherit_style_from(main_thread)?;
        let parent_data = parent.custom_property_data(main_thread)?;
        inheritable_custom_property_environment(self.element.document(), host, read, &parent_data)
    }

    /// The custom-property environment of the style record that the element holds: what the element inherits, or its own
    /// custom declarations over that.
    fn style_custom_property_environment(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
        identity: u64,
    ) -> Option<Arc<CustomPropertyStore>> {
        let inherited = self.inherited_custom_property_environment(main_thread, host, read);
        if identity == optional_identity(inherited.as_ref()) {
            return inherited;
        }
        if let Some(data) = engine_custom_property_environment(host, read, identity, inherited.as_ref()) {
            return Some(data);
        }
        // NB: Where the animations of the element's parent sample custom properties, the parent holds their composition
        //     over the environment the style engine resolved the element's over. The element inherits the composition,
        //     and its own declarations stand over it, as when the animations move the parent's environment.
        // NB: An environment names the environment it was resolved over last, which a descendant holding the store can
        //     have moved. So this also comes to the root, whose declarations stand over nothing.
        if let Some(parent) = self.element_to_inherit_style_from(main_thread) {
            let parent_identity = parent.installed_custom_property_environment(main_thread);
            if identity == environment_engine_hands_down(host, read, parent_identity) {
                return inherited;
            }
        }
        let declarations = engine_custom_property_declarations_over(host, read, identity, inherited);
        assert!(declarations.is_some());
        declarations
    }

    /// The custom-property environment `identity` of the style record that the pseudo-element holds: its element's
    /// inheritable environment, or the one its own custom declarations resolved to over that.
    fn engine_pseudo_element_custom_property_data(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
        identity: u64,
    ) -> Option<Arc<CustomPropertyStore>> {
        let inherited = self.inherited_custom_property_environment(main_thread, host, read);
        if identity == optional_identity(inherited.as_ref())
            || !is_engine_custom_property_environment(host, read, identity)
        {
            return inherited;
        }
        // NB: Where the engine resolved the environment over another one than the pseudo-element inherits now, as a
        //     store shared with an element under another parent names the one it was resolved over last, its
        //     declarations stand over what the pseudo-element inherits, as for an element.
        engine_custom_property_environment(host, read, identity, inherited.as_ref())
            .or_else(|| engine_custom_property_declarations_over(host, read, identity, inherited))
    }

    pub(crate) fn install_engine_pseudo_element_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        environment: u64,
    ) {
        let document = self.element.document();
        let host = document
            .document_core()
            .style_engine_host()
            .expect("a document with style records has a style engine");
        let data = self.engine_pseudo_element_custom_property_data(main_thread, host, read, environment);
        self.set_custom_property_data(main_thread, read, data);
    }
}

/// The environment the record was published with: what the element inherits, or what the engine resolved its own custom
/// declarations to over that, and those of the pseudo-elements over the element's.
fn install_custom_property_environments_of_records(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    held_style_before: bool,
) {
    let abstract_element = AbstractElement {
        element,
        pseudo_element: None,
    };
    let is_animation_overlay = abstract_element.custom_property_data_is_animation_overlay(main_thread);
    let current_identity = abstract_element.custom_property_data(main_thread).map_or(0, |current| {
        if is_animation_overlay {
            current.chain_parent().map_or(0, environment_identity)
        } else {
            environment_identity(&current)
        }
    });
    let environment = abstract_element.installed_custom_property_environment(main_thread);
    if !held_style_before || current_identity != environment {
        let document = element.document();
        let host = document
            .document_core()
            .style_engine_host()
            .expect("a document with style records has a style engine");
        let data = abstract_element.style_custom_property_environment(main_thread, host, read, environment);
        abstract_element.set_custom_property_data(main_thread, read, data);
    }
    for pseudo_element in COMPUTED_PSEUDO_ELEMENTS {
        let abstract_element = AbstractElement {
            element,
            pseudo_element: Some(pseudo_element),
        };
        if abstract_element.installed_style(main_thread).is_some() {
            let environment = abstract_element.installed_custom_property_environment(main_thread);
            abstract_element.install_engine_pseudo_element_custom_property_data(main_thread, read, environment);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_install_custom_property_environments_of_records(
    element: EntryNode<'_>,
    read: &BegunRead,
    held_style_before: bool,
) {
    let (mut main_thread, element) = element.enter();
    install_custom_property_environments_of_records(&mut main_thread, read, element, held_style_before);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_install_engine_pseudo_element_custom_property_data(
    element: EntryNode<'_>,
    pseudo_element: u32,
    read: &BegunRead,
    environment: u64,
) {
    let (mut main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element).install_engine_pseudo_element_custom_property_data(
        &mut main_thread,
        read,
        environment,
    );
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_clear_pseudo_element_custom_property_data(
    element: EntryNode<'_>,
    pseudo_element: u32,
    read: &BegunRead,
) {
    let (mut main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element).set_custom_property_data(&mut main_thread, read, None);
}

/// The caller takes over a reference to the store.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_custom_property_data(element: EntryNode<'_>, pseudo_element: u32) -> *const c_void {
    let (main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element)
        .custom_property_data(&main_thread)
        .map_or(std::ptr::null(), |data| Arc::into_raw(data).cast())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_custom_property_data_is_animation_overlay(
    element: EntryNode<'_>,
    pseudo_element: u32,
) -> bool {
    let (main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element).custom_property_data_is_animation_overlay(&main_thread)
}

/// # Safety
///
/// `data` must be null or a live custom-property store.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_dom_element_replace_custom_property_data(
    element: EntryNode<'_>,
    pseudo_element: u32,
    read: &BegunRead,
    data: *const c_void,
    is_animation_overlay: bool,
) {
    let (mut main_thread, element) = element.enter();
    // SAFETY: Guaranteed by the caller.
    let data = unsafe { retained_store(data) };
    AbstractElement::from_host(element, pseudo_element).install_custom_property_data(
        &mut main_thread,
        read,
        data,
        is_animation_overlay,
    );
}
