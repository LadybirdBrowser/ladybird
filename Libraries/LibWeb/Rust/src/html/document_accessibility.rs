/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document remembers for the accessible names and descriptions of its elements. The document's core allocates a
//! DocumentAccessibility once something asks for one, which most documents never see.

use core::cell::Cell;
use core::cell::RefCell;
use core::ffi::c_void;
use std::collections::HashMap;
use std::collections::HashSet;

use ak::Utf16FlyString;
use libwebcommon_rust::infra::strings::split_on_ascii_whitespace;

use crate::dom::element::as_element;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_directory::node_from_unique_id;
use crate::dom::node_directory::unique_id;
use crate::dom::node_directory::unique_id_if_named;
use crate::dom::node_ref::NodeRef;
use crate::dom::tree_version::dom_tree_version;
use crate::html::attr_associated::ReflectedElementsAttribute;
use crate::html::attr_associated::ReflectedTarget;
use crate::html::attr_associated::with_explicitly_set_attr_elements;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The elements that the aria-labelledby and aria-describedby attributes of one tree refer to, as of a version of the
/// tree.
struct ElementsReferencedFromAria {
    dom_tree_version: u64,
    ids: HashSet<Utf16FlyString>,
    /// The unique ids of the elements set through ariaLabelledByElements and ariaDescribedByElements.
    explicitly_set_elements: HashSet<i64>,
}

#[derive(Default)]
struct DocumentAccessibility {
    /// By the unique id of the root of the tree.
    elements_referenced_from_aria: RefCell<HashMap<i64, ElementsReferencedFromAria>>,
}

/// The field of a document's core that owns its DocumentAccessibility, allocated the first time it is needed.
#[repr(transparent)]
pub struct DocumentAccessibilityField(Cell<*mut c_void>);

impl DocumentAccessibilityField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    fn get(&self) -> Option<&DocumentAccessibility> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.0.get().cast::<DocumentAccessibility>().as_ref() }
    }

    fn ensure(&self) -> &DocumentAccessibility {
        if self.0.get().is_null() {
            self.0
                .set(Box::into_raw(Box::<DocumentAccessibility>::default()).cast());
        }
        self.get().expect("the state was allocated")
    }

    /// Frees the state, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the state after this.
    pub(crate) unsafe fn release(&self) {
        let state = self.0.replace(core::ptr::null_mut());
        if !state.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(state.cast::<DocumentAccessibility>()) });
        }
    }
}

fn elements_referenced_from_aria(main_thread: &mut MainThread<'_>, root: NodeRef) -> ElementsReferencedFromAria {
    let document = root.document();
    let mut entry = ElementsReferencedFromAria {
        dom_tree_version: dom_tree_version(root),
        ids: HashSet::new(),
        explicitly_set_elements: HashSet::new(),
    };
    let mut next = Some(root);
    while let Some(node) = next {
        next = node.next_in_subtree(root);
        if !node.is_element() {
            continue;
        }
        for reference in [
            ReflectedElementsAttribute::AriaLabelledBy,
            ReflectedElementsAttribute::AriaDescribedBy,
        ] {
            let ids = attribute(as_element(main_thread, node), reference.local_name().raw_identity());
            if let Some(ids) = ids {
                for id in split_on_ascii_whitespace(ids.units()) {
                    let referenced = get_an_element_by_id(document, id);
                    if let Some(id) = referenced.and_then(|element| as_element(main_thread, element).id()) {
                        entry.ids.insert(id.to_fly_string());
                    }
                }
            }
            // NB: Elements set through ariaLabelledByElements and ariaDescribedByElements are referenced too.
            with_explicitly_set_attr_elements(node, ReflectedTarget::Element, reference, |elements| {
                for element in elements {
                    entry.explicitly_set_elements.insert(unique_id(main_thread, element));
                }
            });
        }
    }
    entry
}

/// Whether an aria-labelledby or aria-describedby in the tree of `element` refers to it.
pub(crate) fn is_referenced_from_aria(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    let document = element.document();
    let root = element.root();
    let root_id = unique_id(main_thread, root);
    let entries = &document
        .document_core()
        .accessibility()
        .ensure()
        .elements_referenced_from_aria;
    // OPTIMIZATION: A document finds the elements that the attributes of a tree refer to once per change to the tree.
    let is_current = entries
        .borrow()
        .get(&root_id)
        .is_some_and(|entry| entry.dom_tree_version == dom_tree_version(root));
    if !is_current {
        let entry = elements_referenced_from_aria(main_thread, root);
        let mut entries = entries.borrow_mut();
        // NB: The entries of trees that are gone go when the map would grow, so that finding them stays amortized.
        if entries.len() == entries.capacity() {
            entries.retain(|&id, _| node_from_unique_id(main_thread, id).is_some());
        }
        entries.insert(root_id, entry);
    }
    let entries = entries.borrow();
    let entry = &entries[&root_id];
    unique_id_if_named(main_thread, element).is_some_and(|id| entry.explicitly_set_elements.contains(&id))
        || as_element(main_thread, element)
            .id()
            .is_some_and(|id| entry.ids.contains(&id.to_fly_string()))
}

/// Whether `element` has explicitly set attr-elements for aria-labelledby or aria-describedby, for the C++ that keeps
/// accessible names.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_accessibility_has_explicitly_set_relations(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (_, element) = unsafe { main_thread_and_node(element) };
    [
        ReflectedElementsAttribute::AriaLabelledBy,
        ReflectedElementsAttribute::AriaDescribedBy,
    ]
    .into_iter()
    .any(|reference| with_explicitly_set_attr_elements(element, ReflectedTarget::Element, reference, |_| ()).is_some())
}
