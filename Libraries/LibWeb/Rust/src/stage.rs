/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The capabilities separating code that may call into C++ from code that computes layout or records paint, and, on the
//! main thread, code that may run script, style or layout from code that may not.
//!
//! - `&MainThread`: reads the DOM.
//! - `&mut MainThread`: also calls into C++, but only what runs no script, and updates no style and no layout.
//! - `&mut TreeChange`: also changes the links of the tree. Nothing can run script while one lives.
//! - `&mut MayRunScript`: also runs script and updates style and layout, but does not change the links of the tree.
//!
//! The last two lend the first two, and never the other way around: a [`MayRunScript`] only comes from an entry point
//! that C++ or the bindings call, and a [`TreeChange`] borrows it for as long as the tree is being changed.

use crate::dom::node_ref::NodeRef;
use crate::dom::rooted_nodes::RootedNodes;
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::layout::HostTables;
use crate::render_state::DocumentHost;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

/// Proof that a call entered Rust from the document's main thread, and the way to that document's
/// host: the host callbacks it registered, and what it keeps of its recordings.
///
/// Only FFI entry points mint one, and every wrapper around a C++ host callback requires it, so
/// code that is not handed a token cannot call into C++. The host is reached only through it.
/// An entry point that C++ calls with a node, or with another object that has an entry type, gets its token from it, see
/// [`entry_node`](crate::dom::entry_node); a module needs a marker, see [`from_ffi_entry`], only for the
/// others.
/// The raw pointer marker makes the token neither [`Send`] nor [`Sync`], so the proof
/// cannot cross onto another thread.
pub(crate) struct MainThread<'host> {
    host: Option<&'host DocumentHost>,
    not_send_or_sync: PhantomData<*const ()>,
}

/// Proof that script may run, and that style and layout may be updated, which can run script too: that no code up the
/// stack is in the middle of changing the tree. Whatever is read of the DOM before a call that takes one has to be read
/// again after it.
///
/// Only entry points make one. It is a [`MainThread`] for everything else.
pub(crate) struct MayRunScript<'host> {
    main_thread: MainThread<'host>,
}

/// Proof that the tree is being changed, by code that cannot run script, style or layout until it is whole again.
///
/// It borrows the [`MayRunScript`] of its caller, so nothing can reach that before the change ends, see
/// [`MayRunScript::change_tree`]. A step of the change that can run script is owed, see [`TreeChange::owe`].
pub(crate) struct TreeChange<'change, 'host> {
    main_thread: &'change mut MainThread<'host>,
    owed_steps: Vec<OwedStep>,
    /// The nodes that the owed steps are for, each at the index of its step.
    nodes_of_owed_steps: RootedNodes<'change>,
}

/// A step that can run script, for a node.
pub(crate) type OwedStep = fn(&mut MayRunScript<'_>, NodeRef);

impl TreeChange<'_, '_> {
    /// Has `step` run for `node` as soon as the change has ended and the tree is whole again. The steps run in the order
    /// that they are owed in. One before `step` can run script, so `step` has to look at how the tree is by then. A step
    /// that is the same as the last one owed is not owed again.
    pub(crate) fn owe(&mut self, step: OwedStep, node: NodeRef) {
        if self
            .owed_steps
            .last()
            .is_some_and(|&last| core::ptr::fn_addr_eq(last, step))
            && self.nodes_of_owed_steps.last() == node
        {
            return;
        }
        self.owed_steps.push(step);
        self.nodes_of_owed_steps.push(node);
    }

    /// Whether the change owes a step, so that script can run once it has ended.
    #[inline(always)]
    pub(crate) fn owes_steps(&self) -> bool {
        !self.owed_steps.is_empty()
    }
}

/// Notes whether the tree is being changed, for a debug build to check that no entry point makes a [`MayRunScript`]
/// meanwhile. One does where a call into C++ that is said not to run script can run it after all, which types can't see.
#[cfg(debug_assertions)]
mod running_change {
    use std::cell::Cell;

    thread_local! {
        static TREE_IS_CHANGING: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn begin() {
        assert!(!TREE_IS_CHANGING.replace(true), "the tree is being changed already");
    }

    pub(super) fn end() {
        TREE_IS_CHANGING.set(false);
    }

    #[track_caller]
    pub(super) fn assert_none() {
        assert!(
            !TREE_IS_CHANGING.get(),
            "a call that may run script came while the tree is being changed"
        );
    }
}

#[cfg(not(debug_assertions))]
mod running_change {
    #[inline(always)]
    pub(super) fn begin() {}

    #[inline(always)]
    pub(super) fn end() {}

    #[inline(always)]
    pub(super) fn assert_none() {}
}

impl<'host> MayRunScript<'host> {
    /// See [`MainThread::for_test`].
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            main_thread: MainThread::for_test(),
        }
    }

    /// Runs `change`, which changes the links of the tree, and then the steps that it owes. Nothing in `change` can run
    /// script, style or layout.
    #[inline(always)]
    pub(crate) fn change_tree<R>(&mut self, change: impl FnOnce(&mut TreeChange<'_, 'host>) -> R) -> R {
        // SAFETY: The main thread is the one that holds this token.
        unsafe {
            with_rooted_node_list(|nodes| {
                let mut tree = TreeChange {
                    main_thread: &mut self.main_thread,
                    owed_steps: Vec::new(),
                    nodes_of_owed_steps: nodes.reborrow(),
                };
                running_change::begin();
                let result = change(&mut tree);
                running_change::end();
                let owed_steps = tree.owed_steps;
                if !owed_steps.is_empty() {
                    self.run_owed_steps(owed_steps, nodes);
                }
                result
            })
        }
    }

    #[cold]
    fn run_owed_steps(&mut self, steps: Vec<OwedStep>, nodes: &RootedNodes<'_>) {
        for (index, step) in steps.into_iter().enumerate() {
            step(self, nodes.get(index));
        }
    }

    /// This token, for a value that holds one. It stays borrowed for as long.
    #[inline(always)]
    pub(crate) fn reborrow(&mut self) -> MayRunScript<'_> {
        MayRunScript {
            main_thread: MainThread {
                host: self.main_thread.host,
                not_send_or_sync: PhantomData,
            },
        }
    }

    /// See [`MainThread::with_host`].
    #[inline(always)]
    pub(crate) fn with_host<'a>(&'a mut self, host: &'a DocumentHost) -> MayRunScript<'a> {
        MayRunScript {
            main_thread: self.main_thread.with_host(host),
        }
    }
}

impl<'host> Deref for MayRunScript<'host> {
    type Target = MainThread<'host>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        &self.main_thread
    }
}

impl DerefMut for MayRunScript<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.main_thread
    }
}

impl<'host> Deref for TreeChange<'_, 'host> {
    type Target = MainThread<'host>;

    #[inline(always)]
    fn deref(&self) -> &Self::Target {
        self.main_thread
    }
}

impl DerefMut for TreeChange<'_, '_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.main_thread
    }
}

/// Any of the tokens that lend a [`MainThread`], and that one itself, for functions that hand their token on to a closure:
/// the closure gets the token that the caller has, and so may do what the caller may.
pub(crate) trait MainThreadToken<'host> {
    fn main_thread(&mut self) -> &mut MainThread<'host>;
}

impl<'host> MainThreadToken<'host> for MainThread<'host> {
    #[inline(always)]
    fn main_thread(&mut self) -> &mut MainThread<'host> {
        self
    }
}

impl<'host> MainThreadToken<'host> for MayRunScript<'host> {
    #[inline(always)]
    fn main_thread(&mut self) -> &mut MainThread<'host> {
        self
    }
}

impl<'host> MainThreadToken<'host> for TreeChange<'_, 'host> {
    #[inline(always)]
    fn main_thread(&mut self) -> &mut MainThread<'host> {
        self
    }
}

/// A function of C++ or of the bindings that can run script, or update style or layout. Only code that may do so can
/// get at the function.
#[repr(transparent)]
#[derive(Clone, Copy)]
pub struct ScriptHook<F>(F);

impl<F: Copy> ScriptHook<F> {
    pub const fn new(function: F) -> Self {
        Self(function)
    }

    #[inline(always)]
    pub(crate) fn get(self, _: &mut MayRunScript<'_>) -> F {
        self.0
    }
}

/// Declares functions of C++ that can run script, or update style or layout, each as a function here that takes the
/// [`MayRunScript`] of its caller first. The declaration of the C++ function is in that function, so nothing can call it
/// without the token.
macro_rules! script_calls {
    ($(
        $(#[$attribute:meta])*
        $visibility:vis fn $name:ident($($parameter:ident: $type:ty),* $(,)?) $(-> $result:ty)?;
    )*) => {
        $(
            $(#[$attribute])*
            ///
            /// # Safety
            ///
            /// The arguments must be what the C++ function expects.
            #[inline(always)]
            #[allow(clippy::too_many_arguments, reason = "the token joins the arguments of the C++ function")]
            $visibility unsafe fn $name(
                _: &mut $crate::stage::MayRunScript<'_>,
                $($parameter: $type),*
            ) $(-> $result)? {
                unsafe extern "C" {
                    fn $name($($parameter: $type),*) $(-> $result)?;
                }
                // SAFETY: Guaranteed by the caller.
                unsafe { $name($($parameter),*) }
            }
        )*
    };
}

pub(crate) use script_calls;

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

/// As [`from_ffi_entry`], for an entry point that may run script.
///
/// # Safety
///
/// As for [`from_ffi_entry`], and C++ must be able to run script where it calls the entry point.
pub(crate) unsafe fn script_from_ffi_entry<'host>(
    entry: &impl FfiEntry,
    host: &'host DocumentHost,
) -> MayRunScript<'host> {
    running_change::assert_none();
    MayRunScript {
        // SAFETY: Guaranteed by the caller.
        main_thread: unsafe { from_ffi_entry(entry, host) },
    }
}

/// As [`from_hostless_ffi_entry`], for an entry point that may run script.
///
/// # Safety
///
/// As for [`script_from_ffi_entry`].
pub(crate) unsafe fn script_from_hostless_ffi_entry(entry: &impl FfiEntry) -> MayRunScript<'static> {
    running_change::assert_none();
    MayRunScript {
        // SAFETY: Guaranteed by the caller.
        main_thread: unsafe { from_hostless_ffi_entry(entry) },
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

impl MayRunScript<'static> {
    /// The token of a call that the bindings make with `on_main_thread`, which reaches no document host.
    #[inline(always)]
    pub(crate) fn of(on_main_thread: impl OnMainThread) -> Self {
        running_change::assert_none();
        Self {
            main_thread: MainThread::of(on_main_thread),
        }
    }
}

impl<'host> MayRunScript<'host> {
    /// The token of a call that the bindings make with `on_main_thread` for the document of `host`.
    #[inline(always)]
    pub(crate) fn of_host(on_main_thread: impl OnMainThread, host: &'host DocumentHost) -> Self {
        running_change::assert_none();
        Self {
            main_thread: MainThread::of_host(on_main_thread, host),
        }
    }
}

impl<'host> MainThread<'host> {
    /// The main thread token of a call made with `_on_main_thread` for the document of `host`.
    #[inline(always)]
    pub(crate) fn of_host(_on_main_thread: impl OnMainThread, host: &'host DocumentHost) -> Self {
        Self {
            host: Some(host),
            not_send_or_sync: PhantomData,
        }
    }

    /// This token, for a call into the render state of `host`. It stays borrowed for as long.
    #[inline(always)]
    pub(crate) fn with_host<'a>(&'a mut self, host: &'a DocumentHost) -> MainThread<'a> {
        MainThread {
            host: Some(host),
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
        #[allow(dead_code, reason = "every entry point of the module may run script")]
        unsafe fn main_thread(host: &$crate::render_state::DocumentHost) -> $crate::stage::MainThread<'_> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::from_ffi_entry(&MainThreadFfiEntry { _private: () }, host) }
        }

        /// As main_thread(), for an entry point that may run script. Only an entry point itself may call it.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::script_from_ffi_entry`].
        #[allow(dead_code, reason = "not every module's entry points run script")]
        unsafe fn may_run_script(host: &$crate::render_state::DocumentHost) -> $crate::stage::MayRunScript<'_> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::script_from_ffi_entry(&MainThreadFfiEntry { _private: () }, host) }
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
        #[allow(dead_code, reason = "every entry point of the module may run script")]
        unsafe fn main_thread() -> $crate::stage::MainThread<'static> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::from_hostless_ffi_entry(&MainThreadFfiEntry { _private: () }) }
        }

        /// As main_thread(), for an entry point that may run script. Only an entry point itself may call it.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::script_from_hostless_ffi_entry`].
        #[allow(dead_code, reason = "not every module's entry points run script")]
        unsafe fn may_run_script() -> $crate::stage::MayRunScript<'static> {
            // SAFETY: Guaranteed by the caller.
            unsafe { $crate::stage::script_from_hostless_ffi_entry(&MainThreadFfiEntry { _private: () }) }
        }

        /// The main thread token for one of this module's FFI entry points, and the node of `cell` as it holds it.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::from_ffi_entry`].
        #[allow(dead_code, reason = "not every module's entry points take a node")]
        #[inline(always)]
        unsafe fn main_thread_and_node(
            cell: &$crate::dom::node::NodeCell,
        ) -> ($crate::stage::MainThread<'static>, $crate::dom::node_ref::NodeRef) {
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { main_thread() };
            let node = $crate::dom::node_ref::NodeRef::from_cell(cell, &main_thread);
            (main_thread, node)
        }

        /// As main_thread_and_node(), for an entry point that may run script. Only an entry point itself may call it.
        ///
        /// # Safety
        ///
        /// As for [`crate::stage::script_from_hostless_ffi_entry`].
        #[allow(
            dead_code,
            reason = "not every module's entry points take a node and run script"
        )]
        #[inline(always)]
        unsafe fn may_run_script_and_node(
            cell: &$crate::dom::node::NodeCell,
        ) -> (
            $crate::stage::MayRunScript<'static>,
            $crate::dom::node_ref::NodeRef,
        ) {
            // SAFETY: Guaranteed by the caller.
            let main_thread = unsafe { may_run_script() };
            let node = $crate::dom::node_ref::NodeRef::from_cell(cell, &main_thread);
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
ffi_entry!(crate::animations::effect_target::MainThreadFfiEntry);
ffi_entry!(crate::animations::host_effects::MainThreadFfiEntry);
ffi_entry!(crate::animations::named_timelines::MainThreadFfiEntry);
ffi_entry!(crate::animations::timeline_host::MainThreadFfiEntry);
ffi_entry!(crate::animations::timeline_source::MainThreadFfiEntry);
ffi_entry!(crate::animations::style_observation::MainThreadFfiEntry);
ffi_entry!(crate::svg::view_box::MainThreadFfiEntry);
ffi_entry!(crate::layout::generated_image::MainThreadFfiEntry);
ffi_entry!(crate::layout::style_images::MainThreadFfiEntry);
ffi_entry!(crate::dom::weak_node::MainThreadFfiEntry);
ffi_entry!(crate::html::event_loop::task::MainThreadFfiEntry);
ffi_entry!(crate::painting::ffi::MainThreadFfiEntry);
ffi_entry!(crate::render_state::OwedWorkPayment);
ffi_entry!(crate::css::element_states::MainThreadFfiEntry);
ffi_entry!(crate::css::state_invalidation::MainThreadFfiEntry);
ffi_entry!(crate::css::style::arrival_walk::MainThreadFfiEntry);
ffi_entry!(crate::css::style::sheet_input::MainThreadFfiEntry);
ffi_entry!(crate::dom::dispatch::MainThreadFfiEntry);
ffi_entry!(crate::dom::traversal::MainThreadFfiEntry);
ffi_entry!(crate::dom::tree_version::MainThreadFfiEntry);
ffi_entry!(crate::dom::collection::MainThreadFfiEntry);
ffi_entry!(crate::dom::attributes::MainThreadFfiEntry);
ffi_entry!(crate::selection::core::MainThreadFfiEntry);
ffi_entry!(crate::dom::node_directory::MainThreadFfiEntry);
ffi_entry!(crate::dom::devtools_changes::MainThreadFfiEntry);
ffi_entry!(crate::dom::xpath::MainThreadFfiEntry);
ffi_entry!(crate::dom::element_tree_positions::MainThreadFfiEntry);
ffi_entry!(crate::mathml::MainThreadFfiEntry);
ffi_entry!(crate::html::custom_element_reactions::MainThreadFfiEntry);
ffi_entry!(crate::html::custom_element_registry::MainThreadFfiEntry);
ffi_entry!(crate::html::event_loop::documents::MainThreadFfiEntry);
ffi_entry!(crate::html::focus::MainThreadFfiEntry);
ffi_entry!(crate::html::image_provider::MainThreadFfiEntry);
ffi_entry!(crate::html::the_end::MainThreadFfiEntry);
ffi_entry!(crate::html::key_input::MainThreadFfiEntry);
ffi_entry!(crate::html::media::MainThreadFfiEntry);
ffi_entry!(crate::html::parser::MainThreadFfiEntry);
ffi_entry!(crate::html::navigable::MainThreadFfiEntry);
ffi_entry!(crate::html::select_rendering::MainThreadFfiEntry);
ffi_entry!(crate::html::unloading_check::MainThreadFfiEntry);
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
