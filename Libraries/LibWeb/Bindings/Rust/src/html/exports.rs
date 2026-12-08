/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The C ABI through which LibWeb's C++ creates and reads the ImageData, ImageBitmap and MessagePort objects that it
//! handles, which Libraries/LibWeb/HTML/ImageData.cpp, Libraries/LibWeb/HTML/ImageBitmap.cpp and
//! Libraries/LibWeb/HTML/MessagePort.cpp declare. A cell is the cell of an object of the interface that the name of
//! the function says. Libraries/LibWeb/HTML/BroadcastChannel.cpp hands the BroadcastChannel objects the messages that
//! other processes post, and Libraries/LibWeb/HTML/Window.cpp runs the window post message steps.
//! Libraries/LibWeb/HTML/TextTrackCue.cpp reads and updates the TextTrackCue objects that its text tracks hold.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libgfx_rust::image_frame::ImageFrameHandle;
use libjs_rust::api::{PrimitiveString, RawDescriptor, Value, Vm};
use liburl_rust::FfiOrigin;

use super::broadcast_channel::{BROADCAST_CHANNEL_MESSAGE_CLASS, BroadcastChannel, BroadcastChannelMessage};
use super::event_source::EventSource;
use super::image_bitmap::ImageBitmap;
use super::image_bitmap_rendering_context::ImageBitmapRenderingContext;
use super::image_data::ImageData;
use super::message_event::{MessageEvent, MessageEventInit, MessageEventSource};
use super::message_port::MessagePort;
use super::storage::{Storage, StorageType};
use super::storage_event::{StorageEvent, StorageEventInit};
use super::window::{PostedMessage, queue_posted_message};
use crate::bindings::CallContext;
use crate::bindings::conversions::UsvString;
use crate::bindings::cpp_cell::{CppCell, LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::event_target::CppEventTarget;
use crate::bindings::interface::{InterfaceCell, allocate, cell_from_abi, cell_into_abi, wrap};
use crate::bindings::lent_string::LentUtf16FlyString;
use crate::bindings::pending_exception::completed_normally;
use crate::bindings::structured_data::{TransferDataReader, TransferDataWriter, Transferable};
use crate::canvas_2d::canvas::Canvas;
use crate::dom::event::EventInit;
use crate::fetch::infrastructure::http::response_view::CppResponseView;
use crate::html::port_channel::give_up_on_parked_end;
use crate::html::structured_serialize::cpp::SerializedTransferRecord;
use crate::html::structured_serialize::message_record::MessageRecord;
use crate::html::structured_serialize::transfer_data_holder::{TransferDataHolder, TransferPayload};
use crate::html::structured_serialize::transfer_record::TransferRecord;
use crate::storage_api::storage_area_mirror::StorageEndpointType;
use crate::storage_api::storage_bottle::{obtain_a_local_storage_bottle_map, obtain_a_session_storage_bottle_map};
use crate::storage_api::storage_key::StorageKey;

#[unsafe(no_mangle)]
pub extern "C" fn web_image_data_width(image_data: &InterfaceCell) -> u32 {
    image_data.object::<ImageData>().size().0
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_data_height(image_data: &InterfaceCell) -> u32 {
    image_data.object::<ImageData>().size().1
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_data_is_detached(image_data: &InterfaceCell) -> bool {
    image_data.object::<ImageData>().is_detached()
}

/// The colorSpace of the ImageData, as the underlying value of a Web::Bindings::PredefinedColorSpace.
#[unsafe(no_mangle)]
pub extern "C" fn web_image_data_color_space(image_data: &InterfaceCell) -> u8 {
    image_data.object::<ImageData>().predefined_color_space() as u8
}

/// The first byte of the pixels of the ImageData, or null if its buffer is detached or its data has no room for them.
/// The pixels are valid until script runs.
#[unsafe(no_mangle)]
pub extern "C" fn web_image_data_pixels(image_data: &InterfaceCell) -> *mut u8 {
    let image_data = image_data.object::<ImageData>();
    image_data.pixels().map_or(core::ptr::null_mut(), NonNull::as_ptr)
}

/// `frame` is a Gfx::DecodedImageFrame that the caller lends for the call, which the ImageBitmap keeps a copy of as its
/// bitmap data, or null for none.
///
/// # Safety
///
/// `frame` must be a live frame or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_image_bitmap_create(frame: *const c_void) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes a live frame.
    let frame = (!frame.is_null()).then(|| unsafe { ImageFrameHandle::retain(frame) });
    cell_into_abi(ImageBitmap::create(vm, frame))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_width(image_bitmap: &InterfaceCell) -> u32 {
    image_bitmap.object::<ImageBitmap>().width_of_bitmap()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_height(image_bitmap: &InterfaceCell) -> u32 {
    image_bitmap.object::<ImageBitmap>().height_of_bitmap()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_is_detached(image_bitmap: &InterfaceCell) -> bool {
    image_bitmap.object::<ImageBitmap>().is_detached()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_close(image_bitmap: &InterfaceCell) {
    image_bitmap.object::<ImageBitmap>().close_bitmap();
}

/// https://html.spec.whatwg.org/multipage/canvas.html#concept-canvas-origin-clean
#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_origin_clean(image_bitmap: &InterfaceCell) -> bool {
    image_bitmap.object::<ImageBitmap>().origin_clean()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_set_origin_clean(image_bitmap: &InterfaceCell, origin_clean: bool) {
    image_bitmap.object::<ImageBitmap>().set_origin_clean(origin_clean);
}

/// The Gfx::DecodedImageFrame of the bitmap data of the ImageBitmap, or null if it has none. The frame is valid until
/// the bitmap data is unset, by close() or a transfer.
#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_frame(image_bitmap: &InterfaceCell) -> *const c_void {
    image_bitmap.object::<ImageBitmap>().raw_frame()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_create(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) -> *mut c_void {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    cell_into_abi(MessagePort::create(vm, realm))
}

/// Entangles the two ports, https://html.spec.whatwg.org/multipage/web-messaging.html#entangle
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_entangle(port: &InterfaceCell, remote_port: &InterfaceCell) {
    let vm = port.vm();
    let (port, remote_port) = (port.object::<MessagePort>(), remote_port.object::<MessagePort>());
    MessagePort::entangle(vm, port, remote_port);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_entangled_port(port: &InterfaceCell) -> *mut c_void {
    let port = port.object::<MessagePort>();
    port.entangled_port().map_or(core::ptr::null_mut(), cell_into_abi)
}

/// Sets the port's message event target, https://html.spec.whatwg.org/multipage/web-messaging.html#message-event-target
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_set_message_event_target(
    port: &InterfaceCell,
    event_target: &LentCppCell<cpp_class::EventTarget>,
) {
    let (port, event_target) = (port.object::<MessagePort>(), CppEventTarget::from_lent(event_target));
    port.set_message_event_target(event_target);
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_enable(port: &InterfaceCell) {
    let vm = port.vm();
    let port = port.object::<MessagePort>();
    MessagePort::enable(port, vm);
}

/// The close() method steps of the port, https://html.spec.whatwg.org/multipage/web-messaging.html#dom-messageport-close
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_pending_outgoing_message_count(port: &InterfaceCell) -> usize {
    port.object::<MessagePort>().pending_outgoing_message_count()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_fail_next_transfer_for_testing(port: &InterfaceCell) {
    port.object::<MessagePort>().fail_next_transfer_for_testing();
}

/// The transfer steps of the MessagePort of a new channel to a worker, which C++ runs outside
/// StructuredSerializeWithTransfer, into a data holder that holds no type, whose carrier it hands over. The data holder
/// goes through the browser process, and the token in `out_parked_end_token` is for settling what became of it.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_transfer_steps(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    port: &InterfaceCell,
    may_leave_process: bool,
    out_data_holder: &mut *mut c_void,
    out_parked_end_token: &mut u64,
) -> bool {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let port = port.object::<MessagePort>();
    let mut cx = CallContext::new(vm, realm);
    let data_holder = TransferDataHolder::new();
    let result = MessagePort::transfer_steps(&port, &mut cx, &mut TransferDataWriter::new(&data_holder, realm, None));
    if result.is_ok() {
        let mut payload = data_holder.finish();
        *out_parked_end_token = payload.park_channel_end(may_leave_process);
        *out_data_holder = payload.into_cpp();
    }
    completed_normally(&cx, result)
}

/// Tells that nobody in this process is going to claim the channel end of the token, unless somebody did.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_give_up_on_parked_end(token: u64) {
    give_up_on_parked_end(token);
}

/// How the port reaches the port it is entangled with, as an ASCII string that lives forever, for tests.
///
/// # Safety
///
/// `port` must be a live cell of a MessagePort, and `out_kind` must be valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_message_port_entanglement_kind(
    port: &InterfaceCell,
    out_kind: *mut ak::Span<'static, u8>,
) {
    let kind = port.object::<MessagePort>().entanglement_kind();
    // SAFETY: The caller passes a pointer that is valid for a write.
    unsafe { out_kind.write(ak::Span::new(kind.as_bytes())) };
}

/// Whether the transport of the port closed, for tests.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_transport_is_closed_for_testing(port: &InterfaceCell) -> bool {
    port.object::<MessagePort>().transport_is_closed_for_testing()
}

/// The transfer-receiving steps of a MessagePort that C++ runs outside StructuredDeserializeWithTransfer, which wrap the
/// new MessagePort in the realm of the settings object and return it. The steps cannot throw for a MessagePort.
///
/// # Safety
///
/// `data_holder` must be an HTML::TransferDataEncoder that C++ hands over.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_message_port_transfer_receiving_steps(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    data_holder: *mut c_void,
) -> *mut c_void {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    // SAFETY: The caller hands over the data holder.
    let mut payload = unsafe { TransferPayload::from_cpp(data_holder) };
    let mut cx = CallContext::new(vm, realm);
    let mut data_holder = TransferDataReader::new(&mut payload, realm);
    let Ok(port) = MessagePort::transfer_receiving_steps(&mut cx, &mut data_holder) else {
        panic!("the transfer-receiving steps of a MessagePort do not throw");
    };
    wrap(&cx, port);
    cell_into_abi(port)
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_message_port_disentangle_ports_of_environment(
    settings_object: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings_object.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings_object).realm();
    MessagePort::disentangle_ports_of_realm(vm, realm);
}

unsafe extern "C" {
    /// Creates the VM of the calling thread, which has none, whose heap becomes the default heap of the thread, and
    /// hands out a reference to it. Defined in LibJS/Runtime/VM.cpp.
    fn js_embedder_create_vm();

    /// Gives up the reference to the VM of the calling thread that js_embedder_create_vm() handed out.
    fn js_embedder_release_vm();
}

/// Creates the VM of a new agent on the calling thread, which has none. Its heap becomes the default heap of the
/// thread, from which the C++ cells of the agent are allocated. The agent keeps its VM until
/// web_rust_release_agent_vm().
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_create_agent_vm() {
    // SAFETY: The caller's thread has no VM.
    unsafe { js_embedder_create_vm() };
}

/// Gives up the VM of the agent of the calling thread, once the agent is gone, which destroys the VM and its heap
/// unless something else still keeps it.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_release_agent_vm() {
    // SAFETY: The caller's thread has the VM of an agent from web_rust_create_agent_vm().
    unsafe { js_embedder_release_vm() };
}

/// The size of the stack that the thread of an agent should have at least, which its JavaScript engine needs.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_agent_thread_stack_size() -> usize {
    libjs_rust::api::MINIMUM_THREAD_STACK_SIZE
}

/// Turns logging every exception where it is thrown on or off for every agent of the process, with debug output.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_set_log_all_javascript_exceptions(enabled: bool) {
    fn write_exception_log_line(line: &[u8]) {
        ak::dbgln!("{}", String::from_utf8_lossy(line));
    }
    libjs_rust::api::set_log_all_exceptions(enabled, Some(write_exception_log_line));
}

/// Releases what the thread's agent keeps outside its heap, for an agent that goes away.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_shut_down_agent() {
    let vm = Vm::of_this_thread();
    MessagePort::shut_down_ports_of_agent(vm);
    crate::html::broadcast_channel::forget_broadcast_channels_of_agent();
    crate::html::event_source::forget_event_sources_of_agent();
    crate::web_gl::context_loss::forget_contexts_of_agent();
    crate::web_sockets::web_socket::forget_web_sockets_of_agent();
    crate::service_worker::shut_down_service_workers_of_agent();
    crate::web_assembly::Agent::shut_down();
    crate::indexed_db::internal::storage::shut_down_storage();
    crate::permissions_api::permission_store::forget_statuses_of_this_agent();
    crate::web_locks::agent::shut_down();
}

/// Steps 6 to 9 of BroadcastChannel's postMessage(), for a message that another process posted, whose channel name
/// C++ hands over.
///
/// # Safety
///
/// the origins and the bytes lent, `channel_name` an owned AK::Utf16String, and
/// `shared_store_lifeline` a descriptor that is open for the call, or NO_DESCRIPTOR.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_broadcast_channel_deliver_message_locally(
    storage_key_origin: *const FfiOrigin,
    channel_name: Utf16String,
    source_origin: *const FfiOrigin,
    serialized_message: ak::Span<'_, u8>,
    shared_store_lifeline: RawDescriptor,
) {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller lends the origins.
    let (storage_key, source_origin) = unsafe {
        (
            StorageKey {
                origin: (*storage_key_origin).to_origin(),
            },
            (*source_origin).to_origin(),
        )
    };
    let message = BROADCAST_CHANNEL_MESSAGE_CLASS.allocate(vm, |defer_gc| BroadcastChannelMessage {
        storage_key,
        channel_name,
        source_origin,
        // SAFETY: The caller keeps the descriptor open for the call.
        serialized: unsafe {
            MessageRecord::received(defer_gc, serialized_message.as_slice(), &[], &[], shared_store_lifeline)
        },
    });
    BroadcastChannel::deliver_message_locally(vm, message, None);
}

/// A new Storage object of the type, 0 for "local" and 1 for "session", for the Window whose relevant settings object
/// this is, whose map is a new storage proxy map over the bottle for that settings object: steps 2 to 4 of the
/// localStorage and sessionStorage getters. Null when obtaining the bottle map fails.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_create_storage(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    storage_type: u8,
) -> *mut c_void {
    let vm = settings.vm();
    let storage_type = StorageType::from_abi(storage_type);
    let environment = CppEnvironmentSettingsObject::from_lent(settings);
    let realm = environment.realm();
    let map = match storage_type {
        StorageType::Local => obtain_a_local_storage_bottle_map(&environment, StorageEndpointType::LocalStorage),
        StorageType::Session => obtain_a_session_storage_bottle_map(&environment, StorageEndpointType::SessionStorage),
    };
    map.map_or(core::ptr::null_mut(), |map| {
        cell_into_abi(Storage::create(vm, realm, storage_type, map))
    })
}

/// Loads the map of the Storage object now rather than on first access, so changes other processes make start
/// arriving.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_storage_connect(storage: &InterfaceCell) {
    storage.implementation::<Storage>().map().connect();
}

/// Calls `on_item` with each key of the map of the Storage object and its value, raw AK::Utf16Strings that Rust lends
/// for the call.
///
/// # Safety
///
/// `storage` must be the live cell of a Storage object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_storage_for_each_item(
    storage: &InterfaceCell,
    ctx: *mut c_void,
    on_item: unsafe extern "C" fn(*mut c_void, usize, usize),
) {
    let map = storage.implementation::<Storage>().map();
    for key in map.keys() {
        if let Some(value) = map.get(&key) {
            // SAFETY: The strings outlive the call.
            unsafe { on_item(ctx, key.raw_identity(), value.raw_identity()) };
        }
    }
}

/// The Event of a new StorageEvent whose type is the empty string and whose attributes are their defaults, for
/// createEvent().
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_create_storage_event(time_stamp: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let event_init = StorageEventInit {
        parent: EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        },
        key: None,
        old_value: None,
        new_value: None,
        url: UsvString::from_utf8(""),
        storage_area: None,
    };
    StorageEvent::create(vm, time_stamp, &Utf16String::from_utf8(""), event_init)
        .event()
        .as_ptr()
}

/// The Event of a new trusted MessageEvent whose time stamp is the given one, for C++ to fire. Its origin is the
/// origin if there is one, and the empty string otherwise.
///
/// # Safety
///
/// Each port must be live, and so must the source if it is not null. The type, the port array and the origin are lent
/// for the call, and the data string is given up.
#[allow(clippy::too_many_arguments, reason = "C++ passes each member of the dictionary")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_html_create_message_event(
    time_stamp: f64,
    r#type: LentUtf16FlyString<'_>,
    data: usize,
    ports: *const *mut c_void,
    count: usize,
    source: Option<&InterfaceCell>,
    origin: *const FfiOrigin,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let mut event_init = MessageEventInit::new(vm);
    // SAFETY: C++ gives up the string.
    let data = unsafe { Utf16String::from_raw_owned(data) };
    event_init.data = Value::from_string(PrimitiveString::create(vm, data));
    // SAFETY: The caller lends the ports for the call.
    for &port in unsafe { ak::slice_from_raw_parts(ports, count) } {
        // SAFETY: Each port is a live MessagePort.
        event_init.ports.push(unsafe { cell_from_abi::<MessagePort>(port) });
    }
    if let Some(source) = source {
        event_init.source = Some(MessageEventSource::MessagePort(source.object::<MessagePort>()));
    }
    // SAFETY: An origin that is not null is lent for the call.
    let origin = (!origin.is_null()).then(|| unsafe { (*origin).to_origin() });
    let r#type: Utf16String = r#type.to_utf16_fly_string().into();
    let event = MessageEvent::create_at(vm, time_stamp, &r#type, event_init, origin);
    event.event().as_ptr()
}

/// The Event of a new MessageEvent whose time stamp is the given one and whose type is the empty string, for
/// createEvent().
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_html_create_message_event_for_create_event(time_stamp: f64) -> *mut c_void {
    let vm = Vm::of_this_thread();
    MessageEvent::create_for_create_event(vm, time_stamp).event().as_ptr()
}

/// # Safety
///
/// The VM, the Window and the source, if any, must be live, and the record and the origins are lent for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_window_queue_posted_message(
    target_window: &LentCppCell<cpp_class::Window>,
    record: *mut c_void,
    target_origin: *const FfiOrigin,
    origin: *const FfiOrigin,
    source: *mut c_void,
) {
    let vm = target_window.vm();
    // SAFETY: The caller lends the Window, the source, the record and the origins.
    unsafe {
        let posted_message = PostedMessage {
            target_window: CppCell::from_lent(target_window),
            serialize_with_transfer_result: TransferRecord::from_cpp(vm, SerializedTransferRecord::from_raw(record)),
            target_origin: target_origin.as_ref().map(|origin| origin.to_origin()),
            origin: (*origin).to_origin(),
            source: NonNull::new(source).map(|source| CppCell::from_raw(source.as_ptr())),
        };
        queue_posted_message(vm, posted_message);
    }
}

/// Creates the ImageBitmapRenderingContext of the HTMLCanvasElement whose cell is `canvas` and whose
/// Web::HTML::CanvasHost is `canvas_host`, and returns its cell.
///
/// # Safety
///
/// `canvas` must be the live cell of the canvas, and `canvas_host` the same object as a Web::HTML::CanvasHost.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_image_bitmap_rendering_context_create(
    canvas: *mut c_void,
    canvas_host: *mut c_void,
    alpha: bool,
) -> *mut c_void {
    let vm = Vm::of_this_thread();
    let canvas = Canvas {
        cell: NonNull::new(canvas).expect("C++ passes the canvas"),
        host: NonNull::new(canvas_host).expect("C++ passes the canvas"),
        is_offscreen: false,
    };
    cell_into_abi(allocate(vm, |defer_gc| {
        ImageBitmapRenderingContext::new(defer_gc, canvas, alpha)
    }))
}

/// The Gfx::DecodedImageFrame of the output bitmap of the context, which stays valid until the output bitmap changes,
/// or null for none.
#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_rendering_context_frame(context: &InterfaceCell) -> *const c_void {
    context.object::<ImageBitmapRenderingContext>().raw_frame()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_rendering_context_is_blank(context: &InterfaceCell) -> bool {
    context.object::<ImageBitmapRenderingContext>().is_blank()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_rendering_context_origin_clean(context: &InterfaceCell) -> bool {
    context.object::<ImageBitmapRenderingContext>().origin_clean()
}

#[unsafe(no_mangle)]
pub extern "C" fn web_image_bitmap_rendering_context_alpha(context: &InterfaceCell) -> bool {
    context.object::<ImageBitmapRenderingContext>().alpha()
}

/// https://html.spec.whatwg.org/multipage/server-sent-events.html#dom-eventsource
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_event_source_process_response(
    event_source: &InterfaceCell,
    response: &LentCppCell<cpp_class::ResponseView>,
) {
    let vm = event_source.vm();
    let (event_source, response) = (
        event_source.object::<EventSource>(),
        CppResponseView::from_lent(response),
    );
    EventSource::process_response(event_source, vm, response);
}

/// https://html.spec.whatwg.org/multipage/server-sent-events.html#dom-eventsource
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_event_source_process_response_end_of_body(
    event_source: &InterfaceCell,
    response: &LentCppCell<cpp_class::ResponseView>,
) {
    let vm = event_source.vm();
    let (event_source, response) = (
        event_source.object::<EventSource>(),
        CppResponseView::from_lent(response),
    );
    EventSource::process_event_source_end_of_body(event_source, vm, response);
}

/// https://html.spec.whatwg.org/multipage/server-sent-events.html#dom-eventsource
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_event_source_process_body_chunk(event_source: &InterfaceCell, bytes: ak::Span<'_, u8>) {
    let vm = event_source.vm();
    let event_source = event_source.object::<EventSource>();
    EventSource::process_body_chunk(event_source, vm, bytes.as_slice());
}

/// https://html.spec.whatwg.org/multipage/server-sent-events.html#concept-eventsource-forcibly-close
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_event_source_forcibly_close_all(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    EventSource::forcibly_close_all(vm, realm);
}
