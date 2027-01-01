/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The currently focused area of a top-level traversable, and the focused navigable of a page, which shows where that
//! area is when other processes host documents on the way to it.

use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::html::focus::focused_area;
use crate::html::navigable::{
    LocalNavigableRef, NavigableRef, RawLocalNavigableRef, RawNavigableRef, RawNullableNavigableRef,
};
use crate::html::navigable_container::{content_navigable, node_navigable};

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    fn web_html_document_page_has_system_focus(document: RawNodeRef) -> bool;
    fn web_html_navigable_page_has_system_focus(navigable: RawNavigableRef) -> bool;
    /// The navigable that keyboard input goes to in the tab of `navigable`, which is the top-level traversable until
    /// focus moves into another, or null before the page has one.
    fn web_html_focused_navigable_of_page(navigable: RawNavigableRef) -> RawNullableNavigableRef;
    fn web_html_set_focused_navigable_of_page(navigable: RawNavigableRef);
}

/// Whether the page of `node` has system focus.
pub(super) fn page_has_system_focus(node: NodeRef) -> bool {
    // SAFETY: The document is live.
    unsafe { web_html_document_page_has_system_focus(node.document()) }
}

/// Makes the navigable of `focused_area` the focused navigable of its page: the content navigable of a navigable
/// container another process hosts, and the node navigable otherwise.
pub(super) fn focus_navigable_of(focused_area: NodeRef) {
    let remote_navigable = Some(focused_area)
        .filter(|area| area.class_id().is_a(NodeClassId::NavigableContainer))
        .and_then(content_navigable)
        .filter(|navigable| navigable.as_local().is_none());
    if let Some(navigable) = remote_navigable.or_else(|| node_navigable(focused_area).map(|navigable| *navigable)) {
        // SAFETY: The navigable is live.
        unsafe { web_html_set_focused_navigable_of_page(navigable) };
    }
}

impl NavigableRef {
    fn page_has_system_focus(self) -> bool {
        // SAFETY: The navigable is live.
        unsafe { web_html_navigable_page_has_system_focus(self) }
    }

    fn focused_navigable_of_page(self) -> Option<NavigableRef> {
        // SAFETY: The navigable is live.
        unsafe { web_html_focused_navigable_of_page(self) }.into()
    }

    /// https://html.spec.whatwg.org/multipage/interaction.html#currently-focused-area-of-a-top-level-traversable
    // NB: This also runs on a navigable this page hosts below a top-level traversable another process hosts, for the
    //     part of the walk from its document down.
    pub(super) fn currently_focused_area(self) -> Option<NodeRef> {
        // 1. If traversable does not have system focus, then return null.
        if !self.page_has_system_focus() {
            return None;
        }
        match self.as_local() {
            Some(navigable) => navigable.focused_area_regardless_of_system_focus(),
            // NB: The active document is in the process hosting this navigable. The tab's focused navigable shows where
            //     the walk goes below it.
            None => self.focused_area_shown_by_focused_navigable_regardless_of_system_focus(),
        }
    }

    /// The currently focused area, or without system focus, the area the tab's focused navigable shows: where focus
    /// would be with system focus. Starting at the focused navigable means a focused area another process took focus
    /// from doesn't count as focused.
    pub(super) fn currently_or_otherwise_focused_area(self) -> Option<NodeRef> {
        if self.page_has_system_focus() {
            self.currently_focused_area()
        } else {
            self.focused_area_shown_by_focused_navigable_regardless_of_system_focus()
        }
    }

    /// The currently focused area of the walk from this navigable down, as far as this page holds it. Other processes
    /// can host the documents on the way to the tab's focused navigable. The walk then resumes at the nearest navigable
    /// above the focused navigable that this page hosts, or ends at the nearest container this page holds.
    pub(super) fn currently_focused_area_shown_by_focused_navigable(self) -> Option<NodeRef> {
        self.page_has_system_focus()
            .then(|| self.focused_area_shown_by_focused_navigable_regardless_of_system_focus())
            .flatten()
    }

    fn focused_area_shown_by_focused_navigable_regardless_of_system_focus(self) -> Option<NodeRef> {
        let focused_navigable = self.focused_navigable_of_page()?;
        if focused_navigable != self && !self.is_ancestor_of(focused_navigable) {
            return None;
        }

        for navigable in focused_navigable.inclusive_ancestors() {
            if let Some(local_navigable) = navigable.as_local() {
                return local_navigable.focused_area_regardless_of_system_focus();
            }
            if navigable == self {
                return None;
            }
            if let Some(container) = navigable.container() {
                return Some(container);
            }
        }
        None
    }
}

impl LocalNavigableRef {
    /// Whether the typed keys go to this navigable.
    pub(super) fn is_focused_navigable_of_page_with_system_focus(self) -> bool {
        self.focused_navigable_of_page() == Some(*self) && self.page_has_system_focus()
    }

    /// The rest of the currently focused area's steps, which don't depend on system focus.
    fn focused_area_regardless_of_system_focus(self) -> Option<NodeRef> {
        // NB: Below a top-level traversable, focus is here only while this is the tab's focused navigable.
        if !self.is_top_level_traversable() && self.focused_navigable_of_page() != Some(*self) {
            return None;
        }

        // 2. Let candidate be traversable's active document.
        let mut candidate = self.active_document()?;

        // 3. While candidate's focused area is a navigable container with a non-null content navigable:
        //    set candidate to the active document of that navigable container's content navigable.
        while let Some(container) =
            focused_area(candidate).filter(|area| area.class_id().is_a(NodeClassId::NavigableContainer))
            && let Some(content_navigable) = content_navigable(container)
        {
            // NB: The active document of a navigable another process hosts is there. The walk goes on from it as the
            //     tab's focused navigable shows, and the container is as far as focus is seen here otherwise.
            let Some(local_content_navigable) = content_navigable.as_local() else {
                return content_navigable
                    .focused_area_shown_by_focused_navigable_regardless_of_system_focus()
                    .or(Some(container));
            };
            let Some(document) = local_content_navigable.active_document() else {
                break;
            };
            candidate = document;
        }

        // 4. If candidate's focused area is non-null, set candidate to candidate's focused area.
        // 5. Return candidate.
        Some(focused_area(candidate).unwrap_or(candidate))
    }

    /// Whether `document` is the active document of the focused navigable of its page.
    pub(super) fn is_focused_navigable_with_active_document(self, document: NodeRef) -> bool {
        self.focused_navigable_of_page() == Some(*self) && self.active_document() == Some(document)
    }

    pub(super) fn has_system_focus(self) -> bool {
        // The top-level traversable retains the page's system focus while the focus chain descends into a child
        // navigable.
        self.page_has_system_focus()
            && (self.is_top_level_traversable() || self.focused_navigable_of_page() == Some(*self))
    }
}

/// Whether `navigable` has system focus.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_local_navigable_has_system_focus(navigable: RawLocalNavigableRef) -> bool {
    navigable.has_system_focus()
}
