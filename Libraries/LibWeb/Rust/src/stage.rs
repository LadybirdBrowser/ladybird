/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The capability separating code that may call into C++ from code that computes layout or
//! records paint.

use crate::layout::HostTables;
use crate::render_state::DocumentHost;
use std::marker::PhantomData;

/// Proof that a call entered Rust from the document's main thread, and the way to that document's
/// host: the host callbacks it registered, and what it keeps of its recordings.
///
/// Only FFI entry points mint one, and every wrapper around a C++ host callback requires it, so
/// code that is not handed a token cannot call into C++. The host is reached only through it.
/// An entry point that C++ calls with a node gets its token from the node, see
/// [`EntryNode`](crate::dom::entry_node::EntryNode); a module needs a marker, see [`from_ffi_entry`], only for the
/// others.
/// The raw pointer marker makes the token neither [`Send`] nor [`Sync`], so the proof
/// cannot cross onto another thread.
pub(crate) struct MainThread<'host> {
    host: Option<&'host DocumentHost>,
    not_send_or_sync: PhantomData<*const ()>,
}

mod private {
    pub trait FfiEntry {}
}

/// A marker that only a designated FFI entry module can construct. See [`from_ffi_entry`].
pub(crate) trait FfiEntry: private::FfiEntry {}

impl<'host> MainThread<'host> {
    /// Mint a token for a unit test, which runs on the thread that owns its arena. An arena a
    /// test makes has no host.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            host: None,
            not_send_or_sync: PhantomData,
        }
    }

    /// Mint a token for a unit test whose arena answers to `host`.
    #[cfg(test)]
    pub(crate) fn for_test_with_host(host: &'host DocumentHost) -> Self {
        Self {
            host: Some(host),
            not_send_or_sync: PhantomData,
        }
    }

    /// The host of the document the entry was called for, or none for an entry that reaches no host, or in a unit test.
    pub(crate) fn host(&self) -> Option<&'host DocumentHost> {
        self.host
    }

    /// The host tables of the document the entry was called for, or none where there is no host.
    pub(crate) fn host_tables(&self) -> Option<&'host HostTables> {
        self.host.map(DocumentHost::host_tables)
    }
}

/// Mint a main thread token for an FFI entry point called with the document host `host`.
///
/// The marker's type can only be constructed by the module that owns it, and this module lists
/// those types below, so code elsewhere cannot mint a token with a marker of its own. A module
/// whose layout or paint code runs without a token keeps its marker in a private
/// `main_thread_entries` child that holds only the entries minting with it, so that code can
/// neither mint a token nor call an entry that does.
///
/// # Safety
///
/// The caller must be an FFI entry point whose C++ contract requires the document thread.
pub(crate) unsafe fn from_ffi_entry<'host>(_: &impl FfiEntry, host: &'host DocumentHost) -> MainThread<'host> {
    MainThread {
        host: Some(host),
        not_send_or_sync: PhantomData,
    }
}

/// Mint a main thread token for an FFI entry point that reaches no document host, such as one of the DOM's, which reads
/// the nodes C++ hands it in place.
///
/// # Safety
///
/// As for [`from_ffi_entry`].
pub(crate) unsafe fn from_hostless_ffi_entry(_: &impl FfiEntry) -> MainThread<'static> {
    MainThread {
        host: None,
        not_send_or_sync: PhantomData,
    }
}

/// A type whose values exist only on the main thread of the agent whose DOM they reach, such as a reference to the
/// context of a call of the WebIDL bindings, which borrows the agent's VM. Holding one proves the call runs on that
/// thread, so the entry points for the bindings take one in place of minting a main thread token on the caller's word.
///
/// # Safety
///
/// A value of the type must never exist on any other thread.
pub unsafe trait OnMainThread: Copy {}

impl MainThread<'static> {
    /// The main thread token of a call made with `_on_main_thread`, which reaches no document host.
    #[inline(always)]
    pub(crate) fn of(_on_main_thread: impl OnMainThread) -> Self {
        Self {
            host: None,
            not_send_or_sync: PhantomData,
        }
    }
}

/// Defines `MainThreadFfiEntry`, the marker of a module whose FFI entry points mint main thread tokens, which only that
/// module can make, and `main_thread()`, which mints the token with it. The module's marker is listed below.
/// With `without_host`, `main_thread()` takes no host and mints a token without one.
macro_rules! main_thread_ffi_entries {
    () => {
        /// Mints the main thread token for this module's FFI entry points; only this module can make one.
        pub(crate) struct MainThreadFfiEntry {
            _private: (),
        }

        /// The main thread token for one of this module's FFI entry points, called with the document host `host`.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::from_ffi_entry`].
        unsafe fn main_thread(host: &$crate::render_state::DocumentHost) -> $crate::stage::MainThread<'_> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::from_ffi_entry(&MainThreadFfiEntry { _private: () }, host) }
        }
    };
    (without_host) => {
        /// Mints the main thread token for this module's FFI entry points; only this module can make one.
        pub(crate) struct MainThreadFfiEntry {
            _private: (),
        }

        /// The main thread token for one of this module's FFI entry points, which reach no document host.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::from_ffi_entry`].
        unsafe fn main_thread() -> $crate::stage::MainThread<'static> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::from_hostless_ffi_entry(&MainThreadFfiEntry { _private: () }) }
        }

        /// The main thread token for one of this module's FFI entry points, and the node of `cell` as it holds it.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::from_ffi_entry`], and the node must be live.
        #[allow(dead_code, reason = "not every module's entry points take a node")]
        #[inline(always)]
        unsafe fn main_thread_and_node(
            cell: &$crate::dom::node::NodeCell,
        ) -> ($crate::stage::MainThread<'static>, $crate::dom::node_ref::NodeRef) {
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { main_thread() };
            // SAFETY: The node is live.
            let node = unsafe { $crate::dom::node_ref::NodeRef::from_cell(cell, &main_thread) };
            (main_thread, node)
        }
    };
}

pub(crate) use main_thread_ffi_entries;

macro_rules! ffi_entry {
    ($entry:path) => {
        impl private::FfiEntry for $entry {}
        impl FfiEntry for $entry {}
    };
}

ffi_entry!(crate::layout::ArenaMainThreadFfiEntry);
ffi_entry!(crate::svg::geometry::MainThreadFfiEntry);
ffi_entry!(crate::svg::animation::MainThreadFfiEntry);
ffi_entry!(crate::dom::box_description::MainThreadFfiEntry);
ffi_entry!(crate::animations::compositor_update::MainThreadFfiEntry);
ffi_entry!(crate::animations::named_timelines::MainThreadFfiEntry);
ffi_entry!(crate::animations::timeline_source::MainThreadFfiEntry);
ffi_entry!(crate::svg::view_box::MainThreadFfiEntry);
ffi_entry!(crate::layout::UpdateMainThreadFfiEntry);
ffi_entry!(crate::layout::generated_image::MainThreadFfiEntry);
ffi_entry!(crate::layout::style_images::MainThreadFfiEntry);
ffi_entry!(crate::painting::ffi::MainThreadFfiEntry);
ffi_entry!(crate::painting::display_list::dump::MainThreadFfiEntry);
ffi_entry!(crate::painting::layout_tree_dump::MainThreadFfiEntry);
ffi_entry!(crate::painting::stacking_context::dump::MainThreadFfiEntry);
ffi_entry!(crate::render_state::OwedWorkPayment);
ffi_entry!(crate::css::element_states::MainThreadFfiEntry);
ffi_entry!(crate::css::state_invalidation::MainThreadFfiEntry);
ffi_entry!(crate::css::style::arrival_walk::MainThreadFfiEntry);
ffi_entry!(crate::css::style::style_nodes::MainThreadFfiEntry);
ffi_entry!(crate::css::style::sheet_input::MainThreadFfiEntry);
ffi_entry!(crate::css::style::reaction_application::MainThreadFfiEntry);
ffi_entry!(crate::dom::dispatch::MainThreadFfiEntry);
ffi_entry!(crate::dom::event_handlers::MainThreadFfiEntry);
ffi_entry!(crate::dom::event_listeners::MainThreadFfiEntry);
ffi_entry!(crate::dom::pre_insert::MainThreadFfiEntry);
ffi_entry!(crate::dom::insert::MainThreadFfiEntry);
ffi_entry!(crate::dom::remove::MainThreadFfiEntry);
ffi_entry!(crate::dom::replace::MainThreadFfiEntry);
ffi_entry!(crate::dom::move_node::MainThreadFfiEntry);
ffi_entry!(crate::dom::range::MainThreadFfiEntry);
ffi_entry!(crate::dom::traversal::MainThreadFfiEntry);
ffi_entry!(crate::dom::tree_version::MainThreadFfiEntry);
ffi_entry!(crate::dom::collection::MainThreadFfiEntry);
ffi_entry!(crate::dom::attributes::MainThreadFfiEntry);
ffi_entry!(crate::selection::core::MainThreadFfiEntry);
ffi_entry!(crate::dom::queries::MainThreadFfiEntry);
ffi_entry!(crate::dom::node_directory::MainThreadFfiEntry);
ffi_entry!(crate::dom::fullscreen::MainThreadFfiEntry);
ffi_entry!(crate::dom::xpath::MainThreadFfiEntry);
ffi_entry!(crate::dom::element_tree_positions::MainThreadFfiEntry);
ffi_entry!(crate::mathml::MainThreadFfiEntry);
ffi_entry!(crate::html::custom_element_reactions::MainThreadFfiEntry);
ffi_entry!(crate::html::custom_element_registry::MainThreadFfiEntry);
ffi_entry!(crate::html::focus::MainThreadFfiEntry);
ffi_entry!(crate::html::image_provider::MainThreadFfiEntry);
ffi_entry!(crate::editing::clipboard::MainThreadFfiEntry);
ffi_entry!(crate::html::the_end::MainThreadFfiEntry);
ffi_entry!(crate::html::key_input::MainThreadFfiEntry);
ffi_entry!(crate::html::text_directive::MainThreadFfiEntry);
ffi_entry!(crate::html::link::MainThreadFfiEntry);
ffi_entry!(crate::html::media::MainThreadFfiEntry);
ffi_entry!(crate::html::parser::MainThreadFfiEntry);
#[cfg(not(test))]
#[cfg(not(test))]
ffi_entry!(crate::incremental_document_parser::MainThreadFfiEntry);
ffi_entry!(crate::html::xml_parser::MainThreadFfiEntry);
ffi_entry!(crate::html::form::MainThreadFfiEntry);
ffi_entry!(crate::html::navigable::MainThreadFfiEntry);
ffi_entry!(crate::html::image::MainThreadFfiEntry);
ffi_entry!(crate::html::select_rendering::MainThreadFfiEntry);
ffi_entry!(crate::dom::element_steps::MainThreadFfiEntry);
ffi_entry!(crate::dom::qualified_name::MainThreadFfiEntry);
ffi_entry!(crate::dom::element_core::MainThreadFfiEntry);
ffi_entry!(crate::dom::attr::MainThreadFfiEntry);
ffi_entry!(crate::dom::node_objects::MainThreadFfiEntry);
ffi_entry!(crate::dom::element_objects::MainThreadFfiEntry);

#[cfg(test)]
mod tests {
    use super::*;

    trait AmbiguousIfSend<A> {
        fn marker() {}
    }

    impl<T: ?Sized> AmbiguousIfSend<()> for T {}
    impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}

    // Fails to compile, as the call is ambiguous, if the token ever becomes Send.
    #[test]
    fn main_thread_capability_is_not_send() {
        <MainThread as AmbiguousIfSend<_>>::marker();
    }
}
