/*
 * Copyright (c) 2024-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::cssom_view::host_of;
use super::element::as_element;
use super::node_ref::NodeRef;
use super::pseudo_element::installed_style_record;
use crate::css::custom_properties::CustomPropertyStore;
use crate::css::style::custom_property_environments::retained_store;
use crate::css::style::engine_calls::held_environment;
use crate::css::style::pipeline::Record;
use crate::layout::node_data::GENERATED_FOR_LAST_SYNTHETIC;
use crate::stage::MainThread;
use std::sync::Arc;

/// The pseudo-element that names none, for the host.
pub(crate) const NO_PSEUDO_ELEMENT: u8 = u8::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct AbstractElement {
    pub(crate) element: NodeRef,
    pub(crate) pseudo_element: Option<u8>,
}

impl AbstractElement {
    pub(crate) fn pseudo_element_for_host(self) -> u8 {
        self.pseudo_element.unwrap_or(NO_PSEUDO_ELEMENT)
    }

    /// Whether the pseudo-element is one no element of a shadow tree stands for.
    pub(crate) fn is_synthetic_pseudo_element(self) -> bool {
        self.pseudo_element
            .is_some_and(|pseudo_element| pseudo_element < GENERATED_FOR_LAST_SYNTHETIC)
    }

    pub(crate) fn element_to_inherit_style_from(self, main_thread: &MainThread<'_>) -> Option<Self> {
        if self.pseudo_element.is_some() {
            return Some(Self {
                pseudo_element: None,
                ..self
            });
        }
        let element = as_element(main_thread, self.element).element_to_inherit_style_from()?;
        Some(Self {
            element: element.node().into(),
            pseudo_element: None,
        })
    }

    pub(crate) fn installed_style<'a>(self, main_thread: &'a MainThread<'_>) -> Option<&'a Record> {
        match self.pseudo_element {
            None => as_element(main_thread, self.element).installed_style(),
            // SAFETY: The element is live, and holds the record while nothing installs another, which takes the main
            //         thread mutably.
            Some(pseudo_element) => unsafe { installed_style_record(self.element, pseudo_element) },
        }
    }

    pub(crate) fn custom_property_data(self, main_thread: &MainThread<'_>) -> Option<Arc<CustomPropertyStore>> {
        let holder = self.custom_property_data_holder()?;
        let style_node = holder.element.style_node_id()?;
        let host = host_of(main_thread, holder.element)?;
        let mut store = held_environment(host, style_node, holder.pseudo_element).data();
        if store.is_null() {
            // NB: The identity of an environment is the address of its store, which the record holds a reference to.
            let environment = holder.installed_custom_property_environment(main_thread);
            store = std::ptr::with_exposed_provenance(usize::try_from(environment).expect("an address fits in usize"));
        }
        // SAFETY: The engine, or the record, holds a reference to the store, which lives in an Arc.
        unsafe { retained_store(store) }
    }
}
