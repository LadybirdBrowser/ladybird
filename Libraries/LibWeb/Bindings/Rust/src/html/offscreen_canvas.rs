/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What StructuredSerializeWithTransfer asks of OffscreenCanvas, which LibWeb implements in C++, in
//! Libraries/LibWeb/HTML/OffscreenCanvas.cpp.

use core::ffi::c_void;

use libjs_rust::api::{Gc, Object, Value, wrappable_of};
use libweb_rust::dom::bindings::HookException;

use crate::bindings::conversions::implements_cpp_interface;
use crate::bindings::cpp_cell::vm_of_cell;
use crate::bindings::dom_node::{hook_exception_in_realm, wrapped_cpp_object};
use crate::bindings::environment_settings_object::settings_object_of_realm;
use crate::bindings::structured_data::{TransferDataReader, TransferDataWriter};
use crate::bindings::{CallContext, WebIdlResult};

unsafe extern "C" {
    fn web_offscreen_canvas_interface_name() -> u16;
    fn web_offscreen_canvas_is_detached(object: *mut c_void) -> bool;
    fn web_offscreen_canvas_transfer_steps(
        exception: *mut HookException,
        object: *mut c_void,
        fields: &mut TransferredFields,
    ) -> bool;
    fn web_offscreen_canvas_create_from_transfer(settings: *mut c_void, fields: &TransferredFields) -> *mut c_void;
}

/// What the transfer steps of Libraries/LibWeb/HTML/OffscreenCanvas.cpp set the fields of the data holder to.
#[repr(C)]
#[derive(Default)]
struct TransferredFields {
    width: u64,
    height: u64,
    has_placeholder_canvas: bool,
    placeholder_canvas_id: u64,
    placeholder_secret: u64,
}

/// Web::Bindings::InterfaceName of OffscreenCanvas.
pub(crate) fn interface_name() -> u16 {
    // SAFETY: The call has no arguments.
    unsafe { web_offscreen_canvas_interface_name() }
}

pub(crate) fn is_offscreen_canvas(object: Gc<Object>) -> bool {
    implements_cpp_interface(object, interface_name())
}

/// The OffscreenCanvas of the wrapper, which the wrapper keeps alive.
fn offscreen_canvas_of(object: Gc<Object>) -> *mut c_void {
    wrappable_of(&object)
        .expect("a wrapper of an OffscreenCanvas wraps one")
        .as_ptr()
}

/// The [[Detached]] internal slot of the OffscreenCanvas, which is its detached context mode.
pub(crate) fn is_detached(object: Gc<Object>) -> bool {
    // SAFETY: The object is a live OffscreenCanvas.
    unsafe { web_offscreen_canvas_is_detached(offscreen_canvas_of(object)) }
}

/// https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface:transfer-steps
pub(crate) fn transfer_steps(object: Gc<Object>, data_holder: &mut TransferDataWriter) -> WebIdlResult<()> {
    let mut fields = TransferredFields::default();
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the object is live, and the call writes to the fields.
    if !unsafe { web_offscreen_canvas_transfer_steps(&raw mut exception, offscreen_canvas_of(object), &mut fields) } {
        return Err(hook_exception_in_realm(data_holder.realm(), &mut exception));
    }

    // 6. Set dataHolder.[[Width]] to width and dataHolder.[[Height]] to height.
    data_holder.write(&fields.width);
    data_holder.write(&fields.height);

    // FIXME: 7. Set dataHolder.[[Language]] to language and dataHolder.[[Direction]] to direction.

    // 8. Set dataHolder.[[PlaceholderCanvas]] to be a weak reference to value's placeholder canvas element, if value
    //    has one, or null if it does not.
    data_holder.write_bool(fields.has_placeholder_canvas);
    if fields.has_placeholder_canvas {
        data_holder.write(&fields.placeholder_canvas_id);
        data_holder.write(&fields.placeholder_secret);
    }
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/canvas.html#the-offscreencanvas-interface:transfer-receiving-steps
pub(crate) fn create_from_transfer(data_holder: &mut TransferDataReader) -> WebIdlResult<Value> {
    let mut fields = TransferredFields {
        width: data_holder.read()?,
        height: data_holder.read()?,
        has_placeholder_canvas: data_holder.read_bool()?,
        ..TransferredFields::default()
    };
    if fields.has_placeholder_canvas {
        fields.placeholder_canvas_id = data_holder.read()?;
        fields.placeholder_secret = data_holder.read()?;
    }
    let realm = data_holder.realm();
    // SAFETY: The realm is a live cell.
    let cx = CallContext::new(unsafe { vm_of_cell(realm.as_ptr().cast()) }, realm);
    // NB: The new OffscreenCanvas belongs to the global object of the realm, which every wrapper world shares, so the
    //     settings object of the realm, that of its principal realm, names that global object too.
    let settings = settings_object_of_realm(cx.vm(), realm);
    // SAFETY: The settings object is live, and the call borrows the fields.
    let offscreen_canvas = unsafe { web_offscreen_canvas_create_from_transfer(settings.as_ptr(), &fields) };
    // SAFETY: LibWeb returns a live OffscreenCanvas.
    let wrapper = unsafe { wrapped_cpp_object(&cx, offscreen_canvas) }.expect("LibWeb creates an OffscreenCanvas");
    Ok(Value::from_object(wrapper.wrapper()))
}
