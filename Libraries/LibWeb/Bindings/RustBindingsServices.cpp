/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/MimeData.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibJS/Runtime/Promise.h>
#include <LibJS/Runtime/Realm.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/DOMException.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/FileSystem/Locks.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/CrossOrigin/AbstractOperations.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactions.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/ExceptionReporter.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/NavigationTiming/PerformanceNavigationTiming.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOrUtils.h>
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

// What the Rust bindings of the interfaces implemented in Rust ask of LibWeb's C++ bindings, declared on the Rust
// side in Libraries/LibWeb/Bindings/Rust/src/bindings/services.rs.

// The wrapper of an object of an interface implemented in Rust that the C++ bindings name, in the wrapper world of
// the realm, which the Rust bindings generated for those interfaces define.
extern "C" JSObject* web_rust_bindings_wrap(JSVM*, void* realm, u16 interface_name, void* cell);

namespace Web::Bindings {

GC::Ref<JS::HostObject> wrap_rust_interface_object(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, InterfaceName interface_name, RustInterfaceCell& cell)
{
    // NB: The Rust bindings find the wrapper world of an object through the realm that asks for its wrapper.
    VERIFY(&wrapper_world == &host_defined_wrapper_world(preferred_realm));
    auto* wrapper = web_rust_bindings_wrap(JS::HostABI::vm_to_abi(preferred_realm.vm()), &preferred_realm, to_underlying(interface_name), &cell);
    return as<JS::HostObject>(*JS::HostABI::object_from_abi(wrapper));
}

constexpr JSHostClass web_bindings_rust_interface_wrapper_host_class = JS::make_host_class(JS_HOST_CLASS_OBJECT, "RustInterface"sv,
    nullptr, nullptr, nullptr, JS_HOST_CLASS_IS_PLATFORM_OBJECT);

bool rust_interface_object_implements_interface(JS::Object const& object, StringView interface_name)
{
    auto const* wrapper = as_if<JS::HostObject>(object);
    if (!wrapper || !JS::host_data_of(object))
        return false;
    // NB: The host class of an interface's wrappers is named after it, and chains through the parent interfaces'
    //     classes up to the class of every Rust interface, or else to that of a C++ interface it inherits from.
    for (auto const* host_class = &wrapper->host_class(); host_class && host_class != &web_bindings_rust_interface_wrapper_host_class; host_class = host_class->parent) {
        if (StringView { host_class->name, host_class->name_length } == interface_name)
            return true;
    }
    return false;
}

JSCompletion completion_to_abi(JS::Realm& realm, WebIDL::ExceptionOr<JS::Value> result)
{
    if (result.is_exception())
        return JS::HostABI::completion_to_abi(JS::ThrowCompletionOr<JS::Value> { WebIDL::exception_to_throw_completion(realm.vm(), realm, result.exception()) });
    return JS::HostABI::completion_to_abi(JS::ThrowCompletionOr<JS::Value> { result.release_value() });
}

extern "C" {

void* web_bindings_wrapper_world(void* realm, bool* is_main_world);
JSObject* web_bindings_rust_wrapper_for(void* realm, void* cell);
void web_bindings_set_rust_wrapper(void* realm, void* cell, JSObject* wrapper);
void web_bindings_queue_a_microtask(void* realm, JSObject* function);
void web_bindings_deferred_invoke(void* cell, void (*steps)(JSVM*, void*));
void web_bindings_run_in_parallel(void* realm, void* cell, void (*steps)(JSVM*, void*));
void web_bindings_queue_a_task(u8 task_source, void* cell, void (*steps)(JSVM*, void*));
u64 web_bindings_queue_a_global_task(JSObject* global_object, u8 task_source, void* cell, void (*steps)(JSVM*, void*));
void web_bindings_remove_tasks(void* realm, ReadonlySpan<u64> task_ids);
u64 web_bindings_currently_running_task(void* realm);
void web_bindings_spin_until_promise_is_settled(JSObject* promise);
void* web_bindings_create_callback_function(JSObject* callable, bool returns_promise);
JSCompletion web_bindings_invoke_callback_function(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments);
void web_bindings_invoke_callback_function_and_report(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments);
JS::Realm* web_bindings_callback_context_realm(void* callback);
JSObject* web_bindings_callback_function_callback(void* callback);
JSCompletion web_bindings_call_user_object_operation(void* callback, u8 const* operation_name, size_t operation_name_length, ReadonlySpan<JSValue> arguments);
JS::Realm* web_bindings_callback_associated_realm(void* callback);
void* web_bindings_invoke_promise_callback_function(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments);
HTML::CustomElementReactionsStack* web_bindings_push_element_queue();
void web_bindings_pop_element_queue_and_invoke_reactions(HTML::CustomElementReactionsStack*);
bool web_bindings_realm_is_window(void* realm);
u8 web_navigator_compatibility_mode();
bool web_bindings_realm_is_secure_context(void* realm);
bool web_bindings_realm_exposes_experimental_member(void* realm, ReadonlyBytes name);
void web_bindings_report_an_exception(void* realm, JSValue exception);
void web_bindings_report_an_exception_to_global_object(void* realm, JSValue exception);
HTML::Window* web_bindings_window_from_global_object(JSObject* global_object);
void web_bindings_for_each_active_window(void* ctx, void (*on_window)(void*, HTML::Window*));
DOM::Document* web_bindings_window_associated_document(HTML::Window*);
JS::Realm* web_bindings_window_realm(HTML::Window*);
u64 web_bindings_window_page_id(HTML::Window*);
bool web_bindings_window_pdf_viewer_supported(HTML::Window*);
bool web_bindings_window_has_sticky_activation(HTML::Window*);
bool web_bindings_window_has_transient_activation(HTML::Window*);
void web_bindings_window_consume_user_activation(HTML::Window*);
void web_bindings_window_give_transient_activation(HTML::Window*);
bool web_bindings_is_dedicated_worker_global_scope(JSObject* global_object);
void web_bindings_guess_mime_type_based_on_filename(u8 const* name, size_t name_length, void* ctx, void (*on_mime_type)(void*, u8 const*, size_t));

// What the bucket file system of an environment answered, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/file_system/entry.rs.
struct FfiFileSystemResponse {
    u8 error;
    bool has_child;
    u8 child_kind;
    Core::Handle::NativeType fd;
    Core::Handle::NativeType lock_fd;
    u64 handle;
    u64 capacity;
};
// What the bucket file system of an environment is asked, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/file_system/entry.rs. The strings are UTF-8.
struct FfiFileSystemRequest {
    u8 operation;
    u8 kind;
    u8 lock_mode;
    bool flag;
    bool has_after;
    u8 const* const* path_items;
    size_t const* path_item_lengths;
    size_t path_size;
    u8 const* const* destination_path_items;
    size_t const* destination_path_item_lengths;
    size_t destination_path_size;
    u8 const* name;
    size_t name_length;
    u8 const* after;
    size_t after_length;
    u64 handle;
    u64 capacity;
};
void web_bindings_file_system_request(HTML::EnvironmentSettingsObject*, FfiFileSystemRequest const*, FfiFileSystemResponse*, void* ctx, void (*on_child_name)(void*, u8 const*, size_t));
bool web_bindings_is_service_worker_global_scope(JSObject* global_object);
DOM::EventTarget* web_bindings_window_as_event_target(HTML::Window*);
HTML::LocalNavigable* web_bindings_document_navigable(DOM::Document*);
bool web_bindings_document_is_fully_active(DOM::Document*);
bool web_bindings_document_is_allowed_to_use_feature(DOM::Document*, u8 feature);
u8 web_bindings_document_visibility_state(DOM::Document*);
void web_bindings_document_origin(DOM::Document*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
bool web_bindings_document_has_focus(DOM::Document*);
bool web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(DOM::Document*);
DOM::DocumentObserver* web_bindings_document_observe_visibility_state(DOM::Document*, GC::Cell*, void (*steps)(JSVM*, GC::Cell*, bool visible));
bool web_bindings_document_has_been_destroyed(DOM::Document*);
URL::FFI::RustUrl web_bindings_document_url(DOM::Document*);
void web_bindings_document_load_timing_info(DOM::Document const*, DOM::DocumentLoadTimingInfo*);
void web_bindings_document_previous_document_unload_timing(DOM::Document const*, DOM::DocumentUnloadTimingInfo*);
NavigationTiming::PerformanceNavigationTiming* web_bindings_document_navigation_timing_entry(DOM::Document const*);
void web_bindings_document_set_navigation_timing_entry(DOM::Document*, NavigationTiming::PerformanceNavigationTiming*);
bool web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(FlatPtr host_suffix_string, URL::FFI::FfiUrlHost const* original_host);
HTML::WorkerGlobalScope* web_bindings_worker_global_scope_from_global_object(JSObject* global_object);
HTML::EnvironmentSettingsObject* web_bindings_relevant_settings_object(JSObject* global_object);
HTML::EnvironmentSettingsObject* web_bindings_principal_realm_settings_object(void* realm);
JSObject* web_bindings_environment_settings_object_global_object(HTML::EnvironmentSettingsObject*);
JS::Realm* web_bindings_environment_settings_object_realm(HTML::EnvironmentSettingsObject*);
double web_bindings_environment_settings_object_time_origin(HTML::EnvironmentSettingsObject*);
bool web_bindings_environment_settings_object_is_secure_context(HTML::EnvironmentSettingsObject*);
void web_bindings_environment_settings_object_id(HTML::EnvironmentSettingsObject*, void* ctx, void (*on_id)(void*, ReadonlyBytes));
bool web_bindings_worker_global_scope_is_closing(HTML::WorkerGlobalScope*);
URL::FFI::RustUrl web_bindings_worker_global_scope_url(HTML::WorkerGlobalScope*);
void web_bindings_set_has_pending_activity(void* realm, DOM::EventTarget*, bool has_pending_activity);
void web_bindings_environment_settings_object_origin(HTML::EnvironmentSettingsObject*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_bindings_environment_settings_object_creation_url(HTML::EnvironmentSettingsObject*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
bool web_bindings_environment_settings_object_top_level_origin(HTML::EnvironmentSettingsObject*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_bindings_environment_settings_object_api_base_url(HTML::EnvironmentSettingsObject*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
double web_bindings_environment_settings_object_current_wall_time(HTML::EnvironmentSettingsObject*);
void web_bindings_environment_settings_object_parse_url(HTML::EnvironmentSettingsObject*, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_environment_settings_object_encoding_parse_url(HTML::EnvironmentSettingsObject*, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_with_temporary_execution_context(void* realm, bool callbacks_enabled, void* context, void (*steps)(void*));
bool web_bindings_object_implements_interface(JSObject* object, u16 interface_name);
GC::Cell* web_bindings_cell_of_wrapper(JSObject* wrapper);
bool web_bindings_object_is_window_proxy(JSObject* object);
JSObject* web_bindings_window_proxy_object_in_realm(JSObject* object, void* realm);
JSObject* web_bindings_create_dom_exception(void* realm, ReadonlyBytes name, FlatPtr message);
void* web_bindings_wrap_wrappable(void* realm, void* cell);
JSObject* web_bindings_wrap_constructed_object(void* realm, void* cell, JSObject* prototype, u16 interface_name);
JSObject* web_bindings_ensure_web_prototype(void* realm, u16 interface_name);
bool web_bindings_a_require_trusted_types_for_directive_was_made();
void* web_bindings_element_attribute_map(void* element);
void* web_bindings_relevant_global_object_of_node_document(void* node);
size_t web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(void* node, size_t url);
JSCompletion web_bindings_perform_a_security_check(void* realm, JSValue platform_object, ReadonlyBytes identifier, u8 type);
JSCompletion web_bindings_throw_hook_exception(void* realm, DOM::RustFFI::HookException* exception);
bool web_bindings_extract_an_origin(JSObject* object, void* ctx, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));

void* web_css_realm_document(void* realm);

void* web_bindings_wrapper_world(void* realm, bool* is_main_world)
{
    auto& wrapper_world = host_defined_wrapper_world(*static_cast<JS::Realm*>(realm));
    *is_main_world = wrapper_world.is_main_world();
    return &wrapper_world;
}

JSObject* web_bindings_rust_wrapper_for(void* realm, void* cell)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto wrapper = host_defined_wrapper_world(js_realm).rust_wrapper_for(*static_cast<RustInterfaceCell*>(cell), js_realm);
    return JS::HostABI::object_to_abi(wrapper.ptr());
}

void web_bindings_set_rust_wrapper(void* realm, void* cell, JSObject* wrapper)
{
    auto& host_object = as<JS::HostObject>(*JS::HostABI::object_from_abi(wrapper));
    host_defined_wrapper_world(*static_cast<JS::Realm*>(realm)).set_rust_wrapper(*static_cast<RustInterfaceCell*>(cell), host_object);
}

void* web_bindings_wrap_wrappable(void* realm, void* cell)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto& wrappable = *static_cast<GCAllocatedWrappable*>(static_cast<GC::Cell*>(cell));
    auto wrapper = wrap(host_defined_wrapper_world(js_realm), js_realm, GC::Ref<Wrappable> { wrappable });
    return JS::HostABI::object_to_abi(wrapper.ptr());
}

JSObject* web_bindings_wrap_constructed_object(void* realm, void* cell, JSObject* prototype, u16 interface_name)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto& wrappable = *static_cast<GCAllocatedWrappable*>(static_cast<GC::Cell*>(cell));
    auto wrapper = wrap(host_defined_wrapper_world(js_realm), js_realm, GC::Ref<Wrappable> { wrappable });
    auto& prototype_object = *JS::HostABI::object_from_abi(prototype);

    // 9. Set instance.[[Prototype]] to prototype.
    MUST(wrapper->internal_set_prototype_of(&prototype_object));

    // NB: A wrapper whose prototype is not the interface prototype object of its realm carries identity that must stay
    //     stable for the lifetime of the object, as set_prototype_from_new_target() keeps it.
    auto* interface_prototype = JS::HostABI::object_from_abi(web_bindings_ensure_web_prototype(&wrapper->shape().realm(), interface_name));
    if (&prototype_object != interface_prototype)
        preserve_wrapper(wrappable, *wrapper);
    return JS::HostABI::object_to_abi(wrapper.ptr());
}

bool web_bindings_a_require_trusted_types_for_directive_was_made()
{
    return ContentSecurityPolicy::Directives::Directive::a_require_trusted_types_for_directive_was_made();
}

void* web_bindings_element_attribute_map(void* element)
{
    return static_cast<DOM::Element*>(static_cast<GC::Cell*>(element))->attributes().ptr();
}

void* web_bindings_relevant_global_object_of_node_document(void* node)
{
    auto& document = static_cast<DOM::Node*>(static_cast<GC::Cell*>(node))->document();
    return JS::HostABI::object_to_abi(&HTML::relevant_global_object(document));
}

size_t web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(void* node, size_t url)
{
    auto& document = static_cast<DOM::Node*>(static_cast<GC::Cell*>(node))->document();
    auto url_string = document.encoding_parse_and_serialize_url(Utf16String::from_raw(static_cast<FlatPtr>(url)));
    if (!url_string.has_value())
        return 0;
    return static_cast<size_t>(move(*url_string).into_raw());
}

void* web_css_realm_document(void* realm)
{
    return static_cast<GC::Cell*>(const_cast<DOM::Document*>(HTML::relevant_window(static_cast<JS::Realm*>(realm)->global_object()).document().ptr()));
}

bool web_bindings_realm_is_secure_context(void* realm)
{
    return HTML::is_secure_context(principal_host_defined_environment_settings_object(*static_cast<JS::Realm*>(realm)));
}

bool web_bindings_realm_exposes_experimental_member(void* realm, ReadonlyBytes name)
{
    auto& settings = principal_host_defined_environment_settings_object(*static_cast<JS::Realm*>(realm));
    return HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(settings, StringView { name });
}

void web_bindings_report_an_exception(void* realm, JSValue exception)
{
    HTML::report_exception(JS::throw_completion(JS::HostABI::value_from_abi(exception)), *static_cast<JS::Realm*>(realm));
}

void web_bindings_report_an_exception_to_global_object(void* realm, JSValue exception)
{
    HTML::report_an_exception(static_cast<JS::Realm*>(realm)->global_object(), JS::HostABI::value_from_abi(exception));
}

HTML::CustomElementReactionsStack* web_bindings_push_element_queue()
{
    auto& reactions_stack = main_thread_similar_origin_window_agent().custom_element_reactions_stack;
    reactions_stack.element_queue_stack.append({});
    return &reactions_stack;
}

void web_bindings_pop_element_queue_and_invoke_reactions(HTML::CustomElementReactionsStack* reactions_stack)
{
    auto& element_queue_stack = reactions_stack->element_queue_stack;
    // OPTIMIZATION: Invoking the custom element reactions in an empty queue does nothing.
    if (element_queue_stack.last().is_empty()) {
        element_queue_stack.take_last();
        return;
    }
    auto queue = element_queue_stack.take_last();
    HTML::invoke_custom_element_reactions(queue);
}

// The navigator compatibility mode, numbered as Web::NavigatorCompatibilityMode is: Chrome, Gecko, WebKit.
u8 web_navigator_compatibility_mode()
{
    return to_underlying(ResourceLoader::navigator_compatibility_mode());
}

bool web_bindings_realm_is_window(void* realm)
{
    return HTML::window_from_global_object(static_cast<JS::Realm*>(realm)->global_object());
}

HTML::Window* web_bindings_window_from_global_object(JSObject* global_object)
{
    return HTML::window_from_global_object(*JS::HostABI::object_from_abi(global_object));
}

void web_bindings_for_each_active_window(void* ctx, void (*on_window)(void*, HTML::Window*))
{
    HTML::Window::for_each_active([&](HTML::Window& window) {
        on_window(ctx, &window);
        return IterationDecision::Continue;
    });
}

JS::Realm* web_bindings_window_realm(HTML::Window* window)
{
    return &HTML::relevant_realm(*window);
}

DOM::Document* web_bindings_window_associated_document(HTML::Window* window)
{
    return &window->associated_document();
}

u64 web_bindings_window_page_id(HTML::Window* window)
{
    return window->page().client().id().value();
}

bool web_bindings_window_pdf_viewer_supported(HTML::Window* window)
{
    return window->page().pdf_viewer_supported();
}

bool web_bindings_window_has_sticky_activation(HTML::Window* window)
{
    return window->has_sticky_activation();
}

bool web_bindings_window_has_transient_activation(HTML::Window* window)
{
    return window->has_transient_activation();
}

void web_bindings_window_consume_user_activation(HTML::Window* window)
{
    window->consume_user_activation();
}

void web_bindings_window_give_transient_activation(HTML::Window* window)
{
    window->set_last_activation_timestamp(HighResolutionTime::current_high_resolution_time(HTML::relevant_realm(*window).global_object()));
    window->set_has_sticky_activation(true);
}

bool web_bindings_is_dedicated_worker_global_scope(JSObject* global_object)
{
    auto* worker_global_scope = Bindings::worker_global_scope_from_global_object(*JS::HostABI::object_from_abi(global_object));
    return worker_global_scope && is<HTML::DedicatedWorkerGlobalScope>(*worker_global_scope);
}

void web_bindings_file_system_request(HTML::EnvironmentSettingsObject* environment, FfiFileSystemRequest const* ffi_request, FfiFileSystemResponse* ffi_response, void* ctx, void (*on_child_name)(void*, u8 const*, size_t))
{
    auto to_string = [](u8 const* characters, size_t length) {
        return String::from_utf8_without_validation({ characters, length });
    };
    auto to_path = [&](u8 const* const* items, size_t const* item_lengths, size_t size) {
        Vector<String> path;
        path.ensure_capacity(size);
        for (size_t i = 0; i < size; ++i)
            path.unchecked_append(to_string(items[i], item_lengths[i]));
        return path;
    };

    FileSystem::Request request;
    request.operation = static_cast<FileSystem::Operation>(ffi_request->operation);
    request.path = to_path(ffi_request->path_items, ffi_request->path_item_lengths, ffi_request->path_size);
    request.destination_path = to_path(ffi_request->destination_path_items, ffi_request->destination_path_item_lengths, ffi_request->destination_path_size);
    request.name = to_string(ffi_request->name, ffi_request->name_length);
    if (ffi_request->has_after)
        request.after = to_string(ffi_request->after, ffi_request->after_length);
    request.kind = static_cast<FileSystem::EntryKind>(ffi_request->kind);
    request.lock_mode = static_cast<FileSystem::LockMode>(ffi_request->lock_mode);
    request.flag = ffi_request->flag;
    request.handle = ffi_request->handle;
    request.capacity = ffi_request->capacity;

    // NB: The process that keeps the files derives the storage key from the environment, and answers for its bucket.
    auto response = Bindings::principal_host_defined_page(environment->realm()).client().page_did_request_file_system_operation(*environment, request);

    auto took_lock = request.operation == FileSystem::Operation::OpenForSyncAccess || request.operation == FileSystem::Operation::OpenForWriting;
    if (took_lock && response.error == FileSystem::Error::None)
        FileSystem::did_take_lock(*environment);

    ffi_response->error = to_underlying(response.error);
    ffi_response->fd = response.file.has_value() ? response.file->take_handle().release() : Core::Handle {}.native();
    ffi_response->lock_fd = response.lock.has_value() ? response.lock->take_handle().release() : Core::Handle {}.native();
    ffi_response->handle = response.handle;
    ffi_response->capacity = response.capacity;
    ffi_response->has_child = response.child_name.has_value();
    ffi_response->child_kind = to_underlying(response.child_kind);
    if (response.child_name.has_value()) {
        auto bytes = response.child_name->bytes();
        on_child_name(ctx, bytes.data(), bytes.size());
    }
}

void web_bindings_guess_mime_type_based_on_filename(u8 const* name, size_t name_length, void* ctx, void (*on_mime_type)(void*, u8 const*, size_t))
{
    auto mime_type = Core::guess_mime_type_based_on_filename({ name, name_length });
    on_mime_type(ctx, mime_type.bytes().data(), mime_type.length());
}

bool web_bindings_is_service_worker_global_scope(JSObject* global_object)
{
    auto* worker_global_scope = Bindings::worker_global_scope_from_global_object(*JS::HostABI::object_from_abi(global_object));
    return worker_global_scope && is<ServiceWorker::ServiceWorkerGlobalScope>(*worker_global_scope);
}

DOM::EventTarget* web_bindings_window_as_event_target(HTML::Window* window)
{
    return window;
}

HTML::LocalNavigable* web_bindings_document_navigable(DOM::Document* document)
{
    return document->navigable().ptr();
}

bool web_bindings_document_is_fully_active(DOM::Document* document)
{
    return document->is_fully_active();
}

static_assert(to_underlying(DOM::PolicyControlledFeature::EncryptedMedia) == 3);
static_assert(to_underlying(DOM::PolicyControlledFeature::Geolocation) == 7);
static_assert(to_underlying(DOM::PolicyControlledFeature::PublickeyCredentialsCreate) == 10);
static_assert(to_underlying(DOM::PolicyControlledFeature::PublickeyCredentialsGet) == 11);

bool web_bindings_document_is_allowed_to_use_feature(DOM::Document* document, u8 feature)
{
    return document->is_allowed_to_use_feature(static_cast<DOM::PolicyControlledFeature>(feature));
}

static_assert(to_underlying(HTML::VisibilityState::Visible) == 0);
static_assert(to_underlying(HTML::VisibilityState::Hidden) == 1);

u8 web_bindings_document_visibility_state(DOM::Document* document)
{
    return to_underlying(document->visibility_state());
}

void web_bindings_document_origin(DOM::Document* document, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    URL::RustIntegration::lend_origin_to_ffi(document->origin(), [&](URL::FFI::FfiOrigin const& ffi_origin) {
        on_origin(origin, &ffi_origin);
    });
}

bool web_bindings_document_has_focus(DOM::Document* document)
{
    return document->has_focus();
}

bool web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(DOM::Document* document)
{
    return document->is_fully_active_descendant_of_a_top_level_traversable_with_user_attention();
}

DOM::DocumentObserver* web_bindings_document_observe_visibility_state(DOM::Document* document, GC::Cell* cell, void (*steps)(JSVM*, GC::Cell*, bool visible))
{
    auto observer = DOM::DocumentObserver::create(*document);
    observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps, HTML::VisibilityState state) {
        steps(JS::HostABI::vm_to_abi(JS::VM::the()), cell.ptr(), state == HTML::VisibilityState::Visible);
    }));
    return observer.ptr();
}

bool web_bindings_document_has_been_destroyed(DOM::Document* document)
{
    return document->has_been_destroyed();
}

URL::FFI::RustUrl web_bindings_document_url(DOM::Document* document)
{
    return document->url().to_rust();
}

void web_bindings_document_load_timing_info(DOM::Document const* document, DOM::DocumentLoadTimingInfo* load_timing_info)
{
    *load_timing_info = document->load_timing_info();
}

void web_bindings_document_previous_document_unload_timing(DOM::Document const* document, DOM::DocumentUnloadTimingInfo* unload_timing)
{
    *unload_timing = document->previous_document_unload_timing();
}

NavigationTiming::PerformanceNavigationTiming* web_bindings_document_navigation_timing_entry(DOM::Document const* document)
{
    return document->navigation_timing_entry().ptr();
}

void web_bindings_document_set_navigation_timing_entry(DOM::Document* document, NavigationTiming::PerformanceNavigationTiming* entry)
{
    document->set_navigation_timing_entry(*entry);
}

bool web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(FlatPtr host_suffix_string, URL::FFI::FfiUrlHost const* original_host)
{
    return DOM::is_a_registrable_domain_suffix_of_or_is_equal_to(Utf16String::from_raw(host_suffix_string), URL::RustIntegration::host_from_ffi(*original_host).value());
}

HTML::EnvironmentSettingsObject* web_bindings_relevant_settings_object(JSObject* global_object)
{
    return &HTML::relevant_settings_object(*JS::HostABI::object_from_abi(global_object));
}

HTML::EnvironmentSettingsObject* web_bindings_principal_realm_settings_object(void* realm)
{
    return &HTML::principal_realm_settings_object(*static_cast<JS::Realm*>(realm));
}

JSObject* web_bindings_environment_settings_object_global_object(HTML::EnvironmentSettingsObject* settings_object)
{
    return JS::HostABI::object_to_abi(&settings_object->global_object());
}

JS::Realm* web_bindings_environment_settings_object_realm(HTML::EnvironmentSettingsObject* settings_object)
{
    return &settings_object->realm();
}

double web_bindings_environment_settings_object_time_origin(HTML::EnvironmentSettingsObject* settings_object)
{
    return settings_object->time_origin();
}

bool web_bindings_environment_settings_object_is_secure_context(HTML::EnvironmentSettingsObject* settings_object)
{
    return HTML::is_secure_context(*settings_object);
}

void web_bindings_environment_settings_object_id(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_id)(void*, ReadonlyBytes))
{
    on_id(ctx, settings_object->id.to_string().bytes());
}

HTML::WorkerGlobalScope* web_bindings_worker_global_scope_from_global_object(JSObject* global_object)
{
    return Bindings::worker_global_scope_from_global_object(*JS::HostABI::object_from_abi(global_object));
}

bool web_bindings_worker_global_scope_is_closing(HTML::WorkerGlobalScope* worker_global_scope)
{
    return worker_global_scope->is_closing();
}

URL::FFI::RustUrl web_bindings_worker_global_scope_url(HTML::WorkerGlobalScope* worker_global_scope)
{
    return worker_global_scope->url().to_rust();
}

void web_bindings_environment_settings_object_origin(HTML::EnvironmentSettingsObject* settings_object, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    URL::RustIntegration::lend_origin_to_ffi(settings_object->origin(), [&](URL::FFI::FfiOrigin const& ffi_origin) {
        on_origin(origin, &ffi_origin);
    });
}

void web_bindings_environment_settings_object_creation_url(HTML::EnvironmentSettingsObject* settings_object, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto rust_url = settings_object->creation_url.to_rust();
    on_url(url, &rust_url);
}

bool web_bindings_environment_settings_object_top_level_origin(HTML::EnvironmentSettingsObject* settings_object, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    if (!settings_object->top_level_origin.has_value())
        return false;
    URL::RustIntegration::lend_origin_to_ffi(*settings_object->top_level_origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        on_origin(origin, &ffi_origin);
    });
    return true;
}

void web_bindings_environment_settings_object_api_base_url(HTML::EnvironmentSettingsObject* settings_object, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto rust_url = settings_object->api_base_url().to_rust();
    on_url(url, &rust_url);
}

double web_bindings_environment_settings_object_current_wall_time(HTML::EnvironmentSettingsObject* settings_object)
{
    return settings_object->current_wall_time();
}

void web_bindings_environment_settings_object_parse_url(HTML::EnvironmentSettingsObject* settings_object, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto string = Utf16String::from_raw(url);
    auto result = settings_object->parse_url(string);
    if (!result.has_value())
        return;
    auto rust_url = result->to_rust();
    on_url(parsed_url, &rust_url);
}

void web_bindings_environment_settings_object_encoding_parse_url(HTML::EnvironmentSettingsObject* settings_object, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto result = settings_object->encoding_parse_url(Utf16String::from_raw(url));
    if (!result.has_value())
        return;
    auto rust_url = result->to_rust();
    on_url(parsed_url, &rust_url);
}

void web_bindings_set_has_pending_activity(void* realm, DOM::EventTarget* event_target, bool has_pending_activity)
{
    HTML::relevant_window_or_worker_global_scope(static_cast<JS::Realm*>(realm)->global_object()).set_has_pending_activity(*event_target, has_pending_activity);
}

void web_bindings_with_temporary_execution_context(void* realm, bool callbacks_enabled, void* context, void (*steps)(void*))
{
    HTML::TemporaryExecutionContext execution_context { *static_cast<JS::Realm*>(realm), callbacks_enabled ? HTML::TemporaryExecutionContext::CallbacksEnabled::Yes : HTML::TemporaryExecutionContext::CallbacksEnabled::No };
    steps(context);
}

bool web_bindings_object_implements_interface(JSObject* object, u16 interface_name)
{
    auto* wrappable = wrappable_impl_from(JS::HostABI::object_from_abi(object));
    return wrappable && wrappable->implements_interface(static_cast<InterfaceName>(interface_name));
}

GC::Cell* web_bindings_cell_of_wrapper(JSObject* wrapper)
{
    return wrappable_impl_from(JS::HostABI::object_from_abi(wrapper));
}

bool web_bindings_object_is_window_proxy(JSObject* object)
{
    return HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(object));
}

JSObject* web_bindings_window_proxy_object_in_realm(JSObject* object, void* realm)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto& window_proxy = *HTML::WindowProxy::from_object(*JS::HostABI::object_from_abi(object));
    if (auto browsing_context = window_proxy.associated_browsing_context())
        return JS::HostABI::object_to_abi(&browsing_context->window_proxy_for(host_defined_wrapper_world(js_realm), js_realm)->object());
    return object;
}

JSObject* web_bindings_create_dom_exception(void* realm, ReadonlyBytes name, FlatPtr message)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto exception = WebIDL::DOMException::create(Utf16FlyString::from_utf8_without_validation(name), Utf16String::from_raw(message));
    return JS::HostABI::object_to_abi(wrap(host_defined_wrapper_world(js_realm), js_realm, exception).ptr());
}

JSCompletion web_bindings_perform_a_security_check(void* realm, JSValue platform_object, ReadonlyBytes identifier, u8 type)
{
    auto& vm = static_cast<JS::Realm*>(realm)->vm();
    auto result = HTML::perform_a_security_check(vm, JS::HostABI::value_from_abi(platform_object), Utf16View::from_ascii(StringView { identifier }), static_cast<HTML::SecurityCheckType>(type));
    if (result.is_error())
        return JS::HostABI::throw_completion_to_abi(result.error().value());
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(JS::js_undefined()));
}

JSCompletion web_bindings_throw_hook_exception(void* realm, DOM::RustFFI::HookException* exception)
{
    auto& js_realm = *static_cast<JS::Realm*>(realm);
    auto completion = WebIDL::exception_to_throw_completion(js_realm.vm(), js_realm, DOM::take_hook_exception(*exception));
    return JS::HostABI::throw_completion_to_abi(completion.value());
}

// https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin
bool web_bindings_extract_an_origin(JSObject* object, void* ctx, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    auto* js_object = JS::HostABI::object_from_abi(object);
    Optional<URL::Origin> origin;

    // NB: IDL only ever sees HTML::WindowProxy but we want to use HTML::Window.
    if (auto* window_proxy = HTML::WindowProxy::from_object(*js_object)) {
        if (auto window = window_proxy->window())
            origin = window->extract_an_origin();
    } else if (auto const* wrappable = wrappable_impl_from(js_object)) {
        origin = wrappable->extract_an_origin();
    }

    if (!origin.has_value())
        return false;
    URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        on_origin(ctx, &ffi_origin);
    });
    return true;
}

void web_bindings_queue_a_microtask(void* realm, JSObject* function)
{
    GC::Ref<JS::Realm> js_realm = *static_cast<JS::Realm*>(realm);
    GC::Ref<JS::FunctionObject> steps = as<JS::FunctionObject>(*JS::HostABI::object_from_abi(function));
    HTML::queue_a_microtask(nullptr, GC::create_function(GC::Heap::the(), GC::captures(js_realm, steps), [](auto& js_realm, auto& steps) {
        HTML::TemporaryExecutionContext execution_context { js_realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        // NB: The steps cannot fail, but they can run into the abort of the script that they call.
        auto& vm = steps->vm();
        auto result = JS::call(vm, *steps, JS::js_undefined());
        VERIFY(!result.is_error() || vm.interrupt_requested());
    }));
}

void web_bindings_deferred_invoke(void* cell, void (*steps)(JSVM*, void*))
{
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(JS::HostABI::vm_to_abi(JS::VM::the()), cell.ptr());
    }));
}

void web_bindings_run_in_parallel(void* realm, void* cell, void (*steps)(JSVM*, void*))
{
    GC::Ref<JS::Realm> js_realm = *static_cast<JS::Realm*>(realm);
    // NB: The function's captures, which the collector traces, keep the cell alive until the steps run.
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(js_realm, GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& js_realm, auto& cell, auto& steps) {
        HTML::TemporaryExecutionContext execution_context { js_realm, HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        steps(JS::HostABI::vm_to_abi(js_realm->vm()), cell.ptr());
    }));
}

void web_bindings_spin_until_promise_is_settled(JSObject* promise)
{
    auto& js_promise = as<JS::Promise>(*JS::HostABI::object_from_abi(promise));
    HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(js_promise), [](auto& js_promise) {
        return js_promise.state() != JS::Promise::State::Pending;
    }));
}

// NB: The task sources of the Rust bindings' TaskSource.
static_assert(to_underlying(HTML::Task::Source::Unspecified) == 0);
static_assert(to_underlying(HTML::Task::Source::UserInteraction) == 2);
static_assert(to_underlying(HTML::Task::Source::Networking) == 3);
static_assert(to_underlying(HTML::Task::Source::Geolocation) == 10);
static_assert(to_underlying(HTML::Task::Source::TimerTask) == 8);
static_assert(to_underlying(HTML::Task::Source::FileReading) == 13);
static_assert(to_underlying(HTML::Task::Source::PerformanceTimeline) == 15);
static_assert(to_underlying(HTML::Task::Source::Clipboard) == 17);
static_assert(to_underlying(HTML::Task::Source::Permissions) == 18);
static_assert(to_underlying(HTML::Task::Source::RemoteEvent) == 20);
static_assert(to_underlying(HTML::Task::Source::WebGL) == 26);
static_assert(to_underlying(HTML::Task::Source::Crypto) == 27);
static_assert(to_underlying(HTML::Task::Source::Storage) == 29);

void web_bindings_queue_a_task(u8 task_source, void* cell, void (*steps)(JSVM*, void*))
{
    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    HTML::queue_a_task(static_cast<HTML::Task::Source>(task_source), nullptr, nullptr, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(JS::HostABI::vm_to_abi(JS::VM::the()), cell.ptr());
    }));
}

u64 web_bindings_queue_a_global_task(JSObject* global_object, u8 task_source, void* cell, void (*steps)(JSVM*, void*))
{
    auto& global = *JS::HostABI::object_from_abi(global_object);
    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    auto task_id = HTML::queue_global_task(static_cast<HTML::Task::Source>(task_source), global, GC::create_function(GC::Heap::the(), GC::captures(global, GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& global, auto& cell, auto& steps) {
        steps(JS::HostABI::vm_to_abi(global.vm()), cell.ptr());
    }));
    return task_id.value();
}

void web_bindings_remove_tasks(void* realm, ReadonlySpan<u64> task_ids)
{
    auto& event_loop = *HTML::relevant_agent(static_cast<JS::Realm*>(realm)->global_object()).event_loop;
    event_loop.task_queue().remove_tasks_matching([&](auto const& task) {
        return task_ids.contains_slow(task.id().value());
    });
}

u64 web_bindings_currently_running_task(void* realm)
{
    auto& event_loop = *HTML::relevant_agent(static_cast<JS::Realm*>(realm)->global_object()).event_loop;
    VERIFY(event_loop.currently_running_task());
    return event_loop.currently_running_task()->id().value();
}

void* web_bindings_create_callback_function(JSObject* callable, bool returns_promise)
{
    auto& object = *JS::HostABI::object_from_abi(callable);
    return GC::Heap::the().allocate<WebIDL::CallbackType>(object, HTML::incumbent_settings_object(), returns_promise ? WebIDL::OperationReturnsPromise::Yes : WebIDL::OperationReturnsPromise::No).ptr();
}

static GC::RootVector<JS::Value> callback_arguments(ReadonlySpan<JSValue> arguments)
{
    GC::RootVector<JS::Value> values;
    values.ensure_capacity(arguments.size());
    for (auto argument : arguments)
        values.unchecked_append(JS::HostABI::value_from_abi(argument));
    return values;
}

JSCompletion web_bindings_invoke_callback_function(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments)
{
    Optional<JS::Value> this_argument;
    if (has_this_value)
        this_argument = JS::HostABI::value_from_abi(this_value);
    auto completion = WebIDL::invoke_callback(*static_cast<WebIDL::CallbackType*>(callback), this_argument, callback_arguments(arguments));
    if (completion.is_error())
        return JS::HostABI::throw_completion_to_abi(completion.value());
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(completion.value()));
}

void web_bindings_invoke_callback_function_and_report(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments)
{
    Optional<JS::Value> this_argument;
    if (has_this_value)
        this_argument = JS::HostABI::value_from_abi(this_value);
    (void)WebIDL::invoke_callback(*static_cast<WebIDL::CallbackType*>(callback), this_argument, WebIDL::ExceptionBehavior::Report, callback_arguments(arguments));
}

JS::Realm* web_bindings_callback_context_realm(void* callback)
{
    return &static_cast<WebIDL::CallbackType*>(callback)->callback_context->realm();
}

JSObject* web_bindings_callback_function_callback(void* callback)
{
    return JS::HostABI::object_to_abi(static_cast<WebIDL::CallbackType*>(callback)->callback.ptr());
}

JSCompletion web_bindings_call_user_object_operation(void* callback, u8 const* operation_name, size_t operation_name_length, ReadonlySpan<JSValue> arguments)
{
    auto name = Utf16FlyString::from_ascii_without_validation(StringView { reinterpret_cast<char const*>(operation_name), operation_name_length });
    auto completion = WebIDL::call_user_object_operation(*static_cast<WebIDL::CallbackType*>(callback), name, {}, callback_arguments(arguments));
    if (completion.is_error())
        return JS::HostABI::throw_completion_to_abi(completion.value());
    return JS::HostABI::normal_completion_to_abi(JS::HostABI::value_to_abi(completion.value()));
}

JS::Realm* web_bindings_callback_associated_realm(void* callback)
{
    return &static_cast<WebIDL::CallbackType*>(callback)->associated_realm();
}

void* web_bindings_invoke_promise_callback_function(void* callback, bool has_this_value, JSValue this_value, ReadonlySpan<JSValue> arguments)
{
    Optional<JS::Value> this_argument;
    if (has_this_value)
        this_argument = JS::HostABI::value_from_abi(this_value);
    return WebIDL::invoke_promise_callback(*static_cast<WebIDL::CallbackType*>(callback), this_argument, callback_arguments(arguments)).ptr();
}
}

}
