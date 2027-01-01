/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The WindowProxy exotic object, https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;

use libgc_api::capi::GCVisitor;
use libgc_api::{ForeignCellRoot, Trace, WeakImpl};

use crate::dom::prefix::OpaqueCxx;
use crate::dom::trace::{ForeignCellMember, WrappableMember};
use crate::html::navigable::NavigableRef;

/// Laid out as C++'s GC::Member<HTML::Window>.
#[derive(Trace)]
#[repr(transparent)]
pub struct WindowProxyWindowMember(WrappableMember);

/// Laid out as C++'s GC::Member<HTML::RemoteNavigable>.
#[derive(Trace)]
#[repr(transparent)]
pub struct RemoteNavigableMember(WrappableMember);

/// Laid out as C++'s GC::Member<HTML::WindowProxy>.
#[derive(Trace)]
#[repr(transparent)]
pub struct WindowProxyMember(WrappableMember);

impl WindowProxyMember {
    pub(super) fn get(&self) -> Option<NonNull<c_void>> {
        self.0.get()
    }

    pub(super) fn set(&self, window_proxy: Option<NonNull<c_void>>) {
        set_member(&self.0, window_proxy);
    }
}

/// Laid out as C++'s GC::Member<HTML::CrossOriginPropertyDescriptorMap>.
#[derive(Trace)]
#[repr(transparent)]
pub struct CrossOriginPropertyDescriptorMapMember(WrappableMember);

struct OtherWorldWindowProxy {
    wrapper_world: WeakImpl,
    window_proxy: WeakImpl,
}

/// A map from wrapper worlds to WindowProxies, both held weakly, or null until it has one.
#[allow(clippy::box_collection, reason = "C++ lays the field out as a pointer")]
#[repr(transparent)]
pub struct OtherWorldWindowProxiesField(Cell<Option<Box<Vec<OtherWorldWindowProxy>>>>);

const _: () = assert!(size_of::<OtherWorldWindowProxiesField>() == size_of::<*const c_void>());

impl OtherWorldWindowProxiesField {
    fn with_entries<R>(&self, read: impl FnOnce(&[OtherWorldWindowProxy]) -> R) -> R {
        let entries = self.0.take();
        let result = read(entries.as_deref().map_or(&[], Vec::as_slice));
        self.0.set(entries);
        result
    }
}

#[derive(Trace)]
#[repr(C)]
pub struct WindowProxyCore {
    /// The exotic object, or null until a realm hands the WindowProxy to script.
    object: ForeignCellMember,
    /// https://html.spec.whatwg.org/multipage/window-object.html#concept-windowproxy-window
    // [[Window]], a Window of this process, or else the navigable whose active window another process hosts.
    window: WindowProxyWindowMember,
    remote_navigable: RemoteNavigableMember,
    /// For the WindowProxy of another world, that of the main world, which keeps it.
    main_world_window_proxy: WindowProxyMember,
    /// The [[CrossOriginPropertyDescriptorMap]] of the exotic object while its [[Window]] is of another process, which
    /// has no Window object here to hold it.
    remote_cross_origin_property_descriptor_map: CrossOriginPropertyDescriptorMapMember,
    /// For the WindowProxy of the main world, those of the other worlds. One may be collected and created again once
    /// script of its world holds it no longer.
    #[gc(untraced)]
    other_world_window_proxies: OtherWorldWindowProxiesField,
}

/// The start of every HTML::WindowProxy.
#[repr(C)]
pub struct WindowProxyPrefix {
    cell: OpaqueCxx<u64, 2>,
    core: WindowProxyCore,
}

impl WindowProxyCore {
    /// The core of the WindowProxy whose cell starts at `window_proxy`.
    ///
    /// # Safety
    ///
    /// `window_proxy` must be the start of a live HTML::WindowProxy, which the caller keeps alive for `'a`.
    #[inline(always)]
    pub unsafe fn of<'a>(window_proxy: NonNull<c_void>) -> &'a Self {
        // SAFETY: Guaranteed by the caller; every WindowProxy starts with a WindowProxyPrefix, which WindowProxy.cpp
        //         asserts.
        unsafe { &window_proxy.cast::<WindowProxyPrefix>().as_ref().core }
    }

    #[inline(always)]
    pub fn object(&self) -> Option<NonNull<c_void>> {
        self.object.get()
    }

    /// # Safety
    ///
    /// `object` must be a live cell.
    pub unsafe fn set_object(&self, object: NonNull<c_void>) {
        assert!(self.object().is_none(), "a WindowProxy keeps its object");
        self.object.set(object);
    }

    /// The Window of this process that the WindowProxy has, which a remote_navigable() takes precedence over.
    #[inline(always)]
    pub fn window(&self) -> Option<NonNull<c_void>> {
        self.window.0.get()
    }

    #[inline(always)]
    pub fn remote_navigable(&self) -> Option<NavigableRef> {
        // SAFETY: The field keeps its navigable alive, as the WindowProxy is.
        self.remote_navigable
            .0
            .get()
            .map(|navigable| unsafe { NavigableRef::from_cell(navigable) })
    }

    /// Sets the [[Window]], and forgets what the core holds for the previous one.
    ///
    /// # Safety
    ///
    /// `window` must be absent or the start of a live HTML::Window, and `remote_navigable` absent or a live
    /// HTML::RemoteNavigable.
    pub unsafe fn set_window(&self, window: Option<NonNull<c_void>>, remote_navigable: Option<NonNull<c_void>>) {
        set_member(&self.window.0, window);
        set_member(&self.remote_navigable.0, remote_navigable);
        self.remote_cross_origin_property_descriptor_map.0.clear();
    }

    pub fn main_world_window_proxy(&self) -> Option<NonNull<c_void>> {
        self.main_world_window_proxy.0.get()
    }

    /// # Safety
    ///
    /// `window_proxy` must be a live HTML::WindowProxy of the main world.
    pub unsafe fn set_main_world_window_proxy(&self, window_proxy: NonNull<c_void>) {
        self.main_world_window_proxy.0.set(window_proxy);
    }

    pub fn remote_cross_origin_property_descriptor_map(&self) -> Option<NonNull<c_void>> {
        self.remote_cross_origin_property_descriptor_map.0.get()
    }

    /// # Safety
    ///
    /// `map` must be a live HTML::CrossOriginPropertyDescriptorMap.
    pub unsafe fn set_remote_cross_origin_property_descriptor_map(&self, map: NonNull<c_void>) {
        self.remote_cross_origin_property_descriptor_map.0.set(map);
    }

    /// The WindowProxy of the wrapper world, which is not the main one, if it is alive.
    pub fn other_world_window_proxy(&self, wrapper_world: NonNull<c_void>) -> Option<NonNull<c_void>> {
        self.other_world_window_proxies.with_entries(|entries| {
            entries
                .iter()
                .filter(|entry| entry.wrapper_world.cell() == Some(wrapper_world))
                .find_map(|entry| entry.window_proxy.cell())
        })
    }

    /// Adds the WindowProxy of the wrapper world, which has no live one here.
    ///
    /// # Safety
    ///
    /// `wrapper_world` must be the live cell of a wrapper world, `window_proxy` a live HTML::WindowProxy, and the
    /// call made on the main thread.
    pub unsafe fn add_other_world_window_proxy(&self, wrapper_world: NonNull<c_void>, window_proxy: NonNull<c_void>) {
        let field = &self.other_world_window_proxies.0;
        let mut entries = field.take().unwrap_or_default();
        entries.retain(|entry| entry.wrapper_world.cell().is_some() && entry.window_proxy.cell().is_some());
        // SAFETY: Guaranteed by the caller.
        entries.push(unsafe {
            OtherWorldWindowProxy {
                wrapper_world: WeakImpl::for_cell(wrapper_world),
                window_proxy: WeakImpl::for_cell(window_proxy),
            }
        });
        field.set(Some(entries));
    }

    /// The live WindowProxies of the wrapper worlds other than the main one.
    ///
    /// # Safety
    ///
    /// The call must be made on the main thread.
    pub unsafe fn other_world_window_proxies(&self) -> Vec<ForeignCellRoot> {
        self.other_world_window_proxies.with_entries(|entries| {
            entries
                .iter()
                .filter_map(|entry| entry.window_proxy.cell())
                // SAFETY: The WindowProxy is live, and the rest is guaranteed by the caller.
                .map(|window_proxy| unsafe { ForeignCellRoot::new(window_proxy) })
                .collect()
        })
    }
}

fn set_member(member: &WrappableMember, cell: Option<NonNull<c_void>>) {
    match cell {
        Some(cell) => member.set(cell),
        None => member.clear(),
    }
}

/// # Safety
///
/// `core` must be the core of a live WindowProxy, and `visitor` a visitor LibGC passed its visit_edges().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_trace_window_proxy(core: &WindowProxyCore, visitor: *mut GCVisitor) {
    // SAFETY: Guaranteed by the caller.
    core.trace(&mut unsafe { libgc_api::Visitor::from_raw(visitor) });
}

/// Drops what the core of a WindowProxy that is being finalized owns.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_destroy_window_proxy_core(core: &WindowProxyCore) {
    core.other_world_window_proxies.0.take();
}
