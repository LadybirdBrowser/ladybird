#!/usr/bin/env python3
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Bind the Hub's Rust IPC endpoints to the C++ types used by LibWebView."""

import io
import sys

from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
from Meta.Generators import generate_ipc_definitions as ipc

# The Hub routes messages by their leading identifiers. Once a C++ value is encountered, let the C++ IPC
# decoder read the remaining fields together. This keeps handles and their payload in the same decoder.
SCALARS = ipc.INTEGER_TYPES | {"bool", "float", "double"}


def split_fields(parameters):
    for index, parameter in enumerate(parameters):
        if parameter.type not in SCALARS:
            return parameters[:index], parameters[index:]
    return parameters, []


def write_native_arguments(rust, cpp, message, fields):
    name = ipc.pascal_case(message.name)
    cpp.write(f"struct {name} {{\n")
    cpp.write("    AK_ALLOC_WITH_KMALLOC;\n\n")
    for field in fields:
        cpp.write(f"    {field.type} {field.name};\n")
    cpp.write(f"    static ErrorOr<{name}> decode(IPC::Decoder& decoder)\n    {{\n")
    cpp.write(f"        return {name} {{\n")
    for field in fields:
        cpp.write(f"            .{field.name} = TRY((decoder.decode<{field.type}>())),\n")
    cpp.write("        };\n    }\n")
    cpp.write("    ErrorOr<void> encode(IPC::Encoder& encoder) const\n    {\n")
    for field in fields:
        cpp.write(f"        TRY(encoder.encode({field.name}));\n")
    cpp.write("        return {};\n    }\n};\n")
    cpp.write(f"DEFINE_ARGUMENTS({name}, hub_decode_{message.name})\n\n")
    rust.write(f"native_arguments!(Arguments_{name}, hub_decode_{message.name});\n")


def bind_outgoing(parameters):
    # Fields built by C++ arrive encoded. Keep plain messages fully typed for Rust senders.
    for index, parameter in enumerate(parameters):
        inner = parameter.type.removeprefix("Optional<").removesuffix(">")
        if inner not in ipc.RUST_BUILTIN_TYPES and parameter.type not in {
            "Vector<HTTP::Header>",
            "WebView::CaptureDevice",
            "WebView::IsPrivate",
            "Web::HTML::ActivateTab",
            "Gfx::IntSize",
        }:
            if parameter.type.startswith("Optional<") and index == len(parameters) - 1:
                return parameters[:index] + [ipc.Parameter(type="Optional<Native::Fields>", name=parameter.name)]
            return parameters[:index] + [ipc.Parameter(type="Native::Fields", name="fields")]
    return parameters


# Rust decodes these requests in full. They do not need a generated adapter.
RUST_ONLY = {
    "capture_authorization_changed",
    "ui_did_start",
    "pip_did_close",
    "pip_did_resize",
    "view_set_page_host",
    "page_host_show_view",
    "finish_prepared_close",
    "active_view_changed",
    "view_set_wants_frame_notifications",
    "view_needs_beforeunload_check",
    "view_keep_state_for_discarding",
    "view_history_step_at_delta",
    "view_prepare_for_close_without_prompting",
    "view_prepare_for_immediate_close",
    "extension_keep_session_values",
}

# Direct bindings have the same arguments as the corresponding LibWebView method. The Rust handler
# selects the view and decides whether to accept the operation and when to publish the resulting state.
APPLICATION_METHODS = {
    "set_preferred_contrast",
    "set_preferred_motion",
    "set_user_agent_string",
    "set_navigator_compatibility_mode",
    "set_scripting_enabled",
    "set_blocks_pop_ups",
    "set_shows_line_box_borders",
    "set_shows_caret_hit_test_debug_overlay",
    "set_shows_compositor_layers",
    "crash_compositor_process",
    "reset_private_browsing_session",
    "set_extension_pinned",
    "extension_sidebar_opened",
    "destroy_view",
}

DOWNLOAD_METHODS = {
    "cancel_download",
    "pause_download",
    "resume_download",
    "retry_download",
    "remove_inactive_download",
    "prune_inactive_downloads",
    "pause_active_downloads",
    "cancel_unresumable_downloads",
}

EXTENSION_PLACES_METHODS = {
    "bookmark_changed",
    "history_page_visited",
    "history_title_changed",
    "history_pages_removed",
    "closed_sessions_changed",
    "extension_release_session_values",
}

CUSTOM_VIEW_CALLS = {
    "enqueue_key_event",
    "enqueue_mouse_event",
    "enqueue_drag_event",
    "enqueue_pinch_event",
    "save_screenshot",
    "request_selected_text",
    "request_page_dumps",
    "add_page_to_snapshot_list",
    "request_close_preflight",
    "take_frame_snapshot",
    "load",
    "check_single_word_search",
    "load_held_navigation",
    "decline_discard",
    "translate_to",
    "show_original",
    "download_translation_languages",
    "prefer_higher_quality_translation",
    "click_extension_menu_item",
    "hide_extension_menu",
    "extension_omnibox_query",
    "delete_extension_suggestion",
    "extension_omnibox_entered",
    "dump_gc_graph",
    "paste",
}


def write_call(rust, cpp, operations, header, message):
    name = ipc.pascal_case(message.name)
    response = message.response_name()
    result = "void"
    values = "{}"
    address = "std::ptr::from_mut(response).cast()"
    if message.outputs:
        result = message.outputs[0].type
        values = ", ".join(f"move(static_cast<Arguments::{response}*>(value)->{p.name})" for p in message.outputs)
        if len(message.outputs) > 1:
            result = f"Messages::HubClient::{response}"
            values = f"{result}({values})"
        write_native_arguments(rust, cpp, ipc.Message(name=message.name + "_response"), message.outputs)
        message.outputs = [ipc.Parameter(type=f"Arguments::{response}", name="arguments")]
        address = "response.arguments.as_ptr()"

    params = ["Service const& service"]
    params.extend(f"{ipc.make_argument_type(p.type_for_encoding)} {p.name}" for p in message.inputs)
    callback = f"IPC::ReplyCallback<{result}>"
    params.append(f"{callback} on_reply")
    signature = f"void async_{message.name}({', '.join(params)})"
    header.write(signature + ";\n")
    arguments = ", ".join(p.name for p in message.inputs)
    view = message.name.startswith("view_")
    function = f"hub_call_{message.name}"
    view_param = "u64, " if view else ""
    view_arg = "view_id, " if view else ""
    operations.write(f"""
extern "C" u64 {function}(Service const*, {view_param}ReadonlyBytes, ReadonlySpan<IPC::RawAttachment>, Callback, void (*)(void*, void*, bool));
{signature}
{{
    auto buffer = MUST(Messages::HubClient::{name}::static_encode({arguments}));
    if (!ConnectionFromUI::can_send(buffer)) {{
        Core::deferred_invoke([on_reply = move(on_reply)] {{ on_reply.deliver(IPC::ReplyError::Abandoned); }});
        return;
    }}
    auto attachments = IPC::release_raw_attachments(buffer.take_attachments());
    auto terms = on_reply.terms();
    auto call_id = {function}(&service, {view_arg}buffer.data().span(), attachments, take(move(on_reply)), [](void* object, void* value, bool abandoned) {{
        auto& callback = *static_cast<{callback}*>(object);
        if (value)
            callback.deliver({values});
        else
            callback.deliver(abandoned ? IPC::ReplyError::Abandoned : IPC::ReplyError::PeerDisconnected);
    }});
    ConnectionFromUI::did_send_request(service, call_id, terms);
}}
""")
    view_param = "view_id: u64, " if view else ""
    view_arg = "Some(view_id)" if view else "None"
    push_state = view and message.name not in {
        "view_request_pin",
        "view_request_passkey_choice",
        "view_request_display_capture_choice",
        "view_request_file_picker",
    }
    rust.write(f"""
#[unsafe(no_mangle)]
unsafe extern "C" fn {function}(
    service: &crate::connection::Service, {view_param}bytes: Span<'_, u8>, attachments: Span<'_, RawAttachment>,
    callback: crate::connection::Callback, deliver: unsafe extern "C" fn(*mut c_void, *mut c_void, bool),
) -> u64 {{
    abort_on_panic(|| {{
        // SAFETY: The matching C++ sender transfers each attachment and borrows the decoded response during delivery.
        let attachments = unsafe {{ RawAttachment::take_all(attachments.as_slice()) }};
        service.call_encoded::<hub_client::messages::{name}>(
            bytes.as_slice(), attachments, {view_arg}, {str(push_state).lower()}, callback, move |object, response| {{
                let mut response = response;
                let value = response.as_mut().map_or(std::ptr::null_mut(), |response| {address});
                unsafe {{ deliver(object, value, matches!(response, Err(libipc_rust::CallError::Abandoned))) }};
            }}
        )
    }})
}}
""")


def write_operation(rust, cpp, message, prefix, fields):
    name = ipc.pascal_case(message.name)
    view = message.name.startswith("view_")
    function = f"hub_{message.name}"
    cpp_parameters = []
    rust_parameters = []
    arguments = []
    receiver = "mut self" if fields else "self"
    if view or message.name in {
        "extension_command_activated",
        "extension_action_clicked",
        "extension_button_menu_items",
        "open_extension_options_page",
    }:
        assert prefix[0].name in {"view_id", "owner_view_id"}
        prefix = prefix[1:]
        cpp_parameters.append("View* view")
        rust_parameters.append("view: *mut crate::view::CppView")
        if message.is_synchronous or message.name == "view_load_held_navigation":
            receiver += ", view: Option<crate::view::View>"
            arguments.append("view.as_ref().map_or(std::ptr::null_mut(), crate::view::View::as_ptr)")
        else:
            receiver += ", view: crate::view::View"
            arguments.append("view.as_ptr()")
    elif message.name in {"geolocation_position", "geolocation_error"}:
        assert prefix[0].name == "id"
        prefix = prefix[1:]
        receiver += ", client: &crate::geolocation::Client"
        cpp_parameters.append("GeolocationProviderInUI::Callbacks* callbacks")
        rust_parameters.append("callbacks: *mut c_void")
        arguments.append("client.callbacks.as_ptr()")
    for field in prefix:
        cpp_parameters.append(f"{field.type} {field.name}")
        rust_parameters.append(f"{field.name}: {ipc.rust_type(field.type)}")
        arguments.append(f"self.{field.name}")
    if fields:
        cpp_parameters.append(f"Arguments::{name}& arguments")
        rust_parameters.append("arguments: *mut c_void")
        arguments.append("self.arguments.as_ptr()")

    cpp_result = "void"
    rust_result = ""
    result = ""
    if message.name in {"fetch_search_suggestions", "post_report"}:
        receiver += ", options: crate::requests::RequestOptions"
        cpp_parameters.append("RequestOptions options")
        rust_parameters.append("options: crate::requests::RequestOptions")
        arguments.append("options")
        cpp_result = "Requests::Request*"
        rust_result = result = " -> *mut crate::requests::CppRequest"
    elif message.is_asynchronous_request():
        receiver += f", reply: libipc_rust::Reply<hub_server::messages::{name}Response>"
        cpp_parameters.append("PendingReply* reply")
        rust_parameters.append("reply: *mut c_void")
        arguments.append(
            f"PendingReply::new(move |fields| reply.send(hub_server::messages::{name}Response {{ fields }})).cast()"
        )
        message.outputs = [ipc.Parameter(type="Native::Fields", name="fields")]
    if message.is_synchronous:
        result = f" -> hub_server::messages::{name}Response"
        if len(message.outputs) == 1 and message.outputs[0].type == "bool":
            cpp_result = "bool"
            rust_result = " -> bool"
        else:
            cpp_parameters.append("void* reply")
            rust_parameters.append("reply: *mut c_void")
            arguments.append("reply")
            message.outputs = [ipc.Parameter(type="Native::Fields", name="fields")]

    signature = f'extern "C" {cpp_result} {function}({", ".join(cpp_parameters)})'
    cpp.write(signature + ";\n")
    method = message.name.removeprefix("view_")
    target = None
    if view and not message.is_synchronous and method not in CUSTOM_VIEW_CALLS:
        target = f"view->{method}"
    elif message.name in APPLICATION_METHODS:
        target = f"Application::the().{method}"
    elif message.name in DOWNLOAD_METHODS:
        target = f"Application::the().file_downloader().{method}"
    elif message.name in EXTENSION_PLACES_METHODS:
        target = f"WebView::ExtensionPlaces::{method.removeprefix('extension_')}"
    if target:
        assert not message.is_synchronous
        values = [field.name for field in prefix] + [f"move(arguments.{field.name})" for field in fields]
        cpp.write(f"{signature}\n{{\n    {target}({', '.join(values)});\n}}\n\n")

    rust.write(f"impl hub_server::messages::{name} {{\n    pub(crate) fn apply({receiver}){result} {{\n")
    rust.write(f'        unsafe extern "C" {{ fn {function}({", ".join(rust_parameters)}){rust_result}; }}\n')
    rust.write("        // SAFETY: The matching C++ adapter borrows the decoded arguments for this call.\n")
    call = f"unsafe {{ {function}({', '.join(arguments)}) }}"
    if message.is_synchronous:
        if cpp_result == "void":
            call = f"Native_Fields::from_cpp(|reply| {call})"
        call = f"hub_server::messages::{name}Response {{ {message.outputs[0].name}: {call} }}"
    rust.write(f"        {call}\n    }}\n}}\n")


def generate(directory, output):
    with (output / "endpoints.rs").open("w") as rust, (output / "HubArguments.h").open("w") as cpp:
        cpp.write("namespace Arguments {\n")
        operations = io.StringIO()
        calls = io.StringIO()
        calls.write("""#pragma once
#include <Hub/HubClientEndpoint.h>
#include <Hub/HubRustFFI.h>
#include <LibIPC/ReplyCallback.h>

namespace Hub::FFI {

template<typename T>
Callback take(T callback)
{
    return {
        .object = new T(move(callback)),
        .destroy = [](void* object) { delete static_cast<T*>(object); },
    };
}

""")
        for name in ("HubServer", "HubClient"):
            document = ipc.parse((directory / f"{name}.ipc").read_text())
            for declaration in document.declarations:
                if declaration.name == "Hub::RequestResponse":
                    ipc.write_rust_struct(rust, declaration, declaration.rust_name())
            for endpoint in document.endpoints:
                for message in endpoint.messages:
                    if name == "HubServer" and message.name not in RUST_ONLY:
                        prefix, fields = split_fields(message.inputs)
                        if fields:
                            write_native_arguments(rust, cpp, message, fields)
                            arguments = ipc.Parameter(
                                type=f"Arguments::{ipc.pascal_case(message.name)}", name="arguments"
                            )
                            message.inputs = prefix + [arguments]
                        write_operation(rust, operations, message, prefix, fields)
                    elif name == "HubClient":
                        if message.is_asynchronous_request():
                            write_call(rust, cpp, operations, calls, message)
                        message.inputs = bind_outgoing(message.inputs)
                ipc.write_rust_endpoint(rust, endpoint)
        cpp.write("}\n\n" + operations.getvalue())
        (output / "HubCalls.h").write_text(calls.getvalue() + "}\n")


if __name__ == "__main__":
    generate(Path(__file__).resolve().parent.parent, Path(sys.argv[1]))
