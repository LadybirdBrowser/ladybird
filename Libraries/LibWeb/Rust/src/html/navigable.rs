/*
 * Copyright (c) 2026-present, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Navigables, https://html.spec.whatwg.org/multipage/document-sequences.html#navigable
//!
//! C++ embeds a [`NavigableCore`] in every HTML::Navigable, and keeps the rest of the state of a navigable.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::Trace;
use libgc_api::capi::GCVisitor;

use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::trace::WrappableMember;

unsafe extern "C" {
    /// The core of `navigable`, an HTML::Navigable, which lives as long as the navigable.
    fn web_html_navigable_core(navigable: NonNull<c_void>) -> NonNull<NavigableCore>;
}

/// A field that holds a navigable or null, laid out as C++'s GC::Member<HTML::Navigable>.
#[derive(Trace)]
#[repr(transparent)]
pub struct NavigableMember(WrappableMember);

/// The state of a navigable that Rust keeps.
#[derive(Trace)]
#[repr(C)]
pub struct NavigableCore {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-parent
    parent: NavigableMember,
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#nav-container
    container: NodeMember,
    /// https://github.com/whatwg/html/issues/9690
    #[gc(untraced)]
    has_been_destroyed: Cell<bool>,
}

/// The core of `navigable`, a live HTML::Navigable.
fn core_of<'a>(navigable: NonNull<c_void>) -> &'a NavigableCore {
    // SAFETY: The navigable is live, and keeps its core.
    unsafe { web_html_navigable_core(navigable).as_ref() }
}

pub(super) fn set_container(navigable: NonNull<c_void>, container: NodeRef) {
    core_of(navigable).container.set(Some(container.pointer()));
}

/// `navigable` and its ancestors, from the innermost one out.
fn inclusive_ancestors(navigable: NonNull<c_void>) -> impl Iterator<Item = NonNull<c_void>> {
    core::iter::successors(Some(navigable), |&navigable| core_of(navigable).parent.0.get())
}

fn is_ancestor_of(navigable: NonNull<c_void>, other: NonNull<c_void>) -> bool {
    inclusive_ancestors(other).skip(1).any(|ancestor| ancestor == navigable)
}

// AD-HOC: Destroying a child navigable detaches its subtree from the traversable, although the documents in that
//         subtree keep their navigable until the destruction's unload steps complete. The spec destroys each of those
//         documents from a queued task, so the node navigable of a removed iframe's documents stays non-null — leaving
//         them reporting their child navigables long after the removal. Other engines detach the whole subtree at once.
pub fn is_in_a_destroyed_subtree(navigable: NonNull<c_void>) -> bool {
    inclusive_ancestors(navigable).any(|navigable| core_of(navigable).has_been_destroyed.get())
}

/// # Safety
///
/// `core` must be the core of a live navigable, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_navigable(core: &NavigableCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// # Safety
///
/// `navigable` and `other` must be live HTML::Navigables, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_is_ancestor_of(
    navigable: NonNull<c_void>,
    other: NonNull<c_void>,
) -> bool {
    is_ancestor_of(navigable, other)
}

/// # Safety
///
/// As for [`rust_html_navigable_is_ancestor_of`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_navigable_is_in_a_destroyed_subtree(navigable: NonNull<c_void>) -> bool {
    is_in_a_destroyed_subtree(navigable)
}
