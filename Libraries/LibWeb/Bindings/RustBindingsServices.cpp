/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/MimeData.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/FileSystem/Locks.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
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
#include <LibWeb/WebIDL/Promise.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Directive.h>

// What the Rust bindings of the interfaces implemented in Rust ask of LibWeb's C++ bindings, declared on the Rust
// side in Libraries/LibWeb/Bindings/Rust/src/bindings/services.rs.

namespace Web::Bindings {

// NB: The exports for the C++ callers that need the wrapper of a wrappable, and for the Rust bindings, which wrap it,
//     declared on the Rust side in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" {
Wrappable* web_bindings_wrappable_relevant_global_impl(Wrappable*);
RustInterfaceCell* web_bindings_wrappable_rust_interface_owner(Wrappable*, u16* interface_name);
}

Wrappable* web_bindings_wrappable_relevant_global_impl(Wrappable* wrappable)
{
    return wrappable->relevant_global_impl().ptr();
}

RustInterfaceCell* web_bindings_wrappable_rust_interface_owner(Wrappable* wrappable, u16* interface_name)
{
    auto name = InterfaceName::Unknown;
    auto* owner = wrappable->rust_interface_owner(name);
    *interface_name = to_underlying(name);
    return owner;
}

extern "C" {

void* web_bindings_wrapper_world(HostDefined*, bool* is_main_world);
void web_bindings_deferred_invoke(void* cell, void (*steps)(void*));
void web_bindings_queue_a_task(u8 task_source, void* cell, void (*steps)(void*));
u64 web_bindings_queue_a_global_task(HTML::EnvironmentSettingsObject& global_settings_object, u8 task_source, u8 priority, void* cell, void (*steps)(void*));
void web_bindings_queue_a_timer_task(HTML::EnvironmentSettingsObject& global_settings_object, u32 timer_nesting_level, void* cell, void (*steps)(void*));
void web_bindings_remove_tasks(HTML::EnvironmentSettingsObject*, ReadonlySpan<u64> task_ids);
u64 web_bindings_currently_running_task(HTML::EnvironmentSettingsObject*);
void web_bindings_spin_until(GC::Cell* cell, bool (*condition)(GC::Cell*));
bool web_bindings_settings_objects_are_same_origin_domain(HTML::EnvironmentSettingsObject*, HTML::EnvironmentSettingsObject*);
bool web_bindings_is_settings_object_of_inactive_window(HTML::EnvironmentSettingsObject*);
u8 web_navigator_compatibility_mode();
bool web_bindings_settings_object_exposes_experimental_member(HTML::EnvironmentSettingsObject*, ReadonlyBytes name);
void web_bindings_for_each_active_window(void* ctx, void (*on_window)(void*, HTML::Window*));
DOM::Document* web_bindings_window_associated_document(HTML::Window*);
u64 web_bindings_window_page_id(HTML::Window*);
bool web_bindings_window_pdf_viewer_supported(HTML::Window*);
bool web_bindings_window_has_sticky_activation(HTML::Window*);
bool web_bindings_window_has_transient_activation(HTML::Window*);
void web_bindings_window_consume_user_activation(HTML::Window*);
void web_bindings_window_give_transient_activation(HTML::Window*);
bool web_bindings_wrappable_is_dedicated_worker_global_scope(Wrappable*);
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
bool web_bindings_wrappable_is_service_worker_global_scope(Wrappable*);
HTML::LocalNavigable* web_bindings_document_navigable(DOM::Document*);
HTML::Window* web_bindings_document_window(DOM::Document*);
bool web_bindings_document_is_fully_active(DOM::Document*);
bool web_bindings_document_is_allowed_to_use_feature(DOM::Document*, u8 feature);
u8 web_bindings_document_visibility_state(DOM::Document*);
void web_bindings_document_origin(DOM::Document*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
bool web_bindings_document_has_focus(DOM::Document*);
bool web_bindings_document_is_fully_active_descendant_of_a_top_level_traversable_with_user_attention(DOM::Document*);
DOM::DocumentObserver* web_bindings_document_observe_visibility_state(DOM::Document*, GC::Cell*, void (*steps)(GC::Cell*, bool visible));
bool web_bindings_document_has_been_destroyed(DOM::Document*);
URL::FFI::RustUrl web_bindings_document_url(DOM::Document*);
void web_bindings_document_base_url(DOM::Document*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_document_fallback_base_url(DOM::Document*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_document_encoding_parse_url(DOM::Document*, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
HTML::PolicyContainer* web_bindings_document_policy_container(DOM::Document*);
HTML::PolicyContainer* web_bindings_policy_container_clone(HTML::PolicyContainer const*);
void web_bindings_policy_container_unref(HTML::PolicyContainer const*);
bool web_bindings_document_is_decoded_svg(DOM::Document*);
bool web_paint_timing_has_dispatched_scroll_event(HTML::Window*);
void web_bindings_document_load_timing_info(DOM::Document const*, DOM::DocumentLoadTimingInfo*);
void web_bindings_document_previous_document_unload_timing(DOM::Document const*, DOM::DocumentUnloadTimingInfo*);
NavigationTiming::PerformanceNavigationTiming* web_bindings_document_navigation_timing_entry(DOM::Document const*);
void web_bindings_document_set_navigation_timing_entry(DOM::Document*, NavigationTiming::PerformanceNavigationTiming*);
bool web_bindings_is_a_registrable_domain_suffix_of_or_is_equal_to(FlatPtr host_suffix_string, URL::FFI::FfiUrlHost const* original_host);
HTML::WorkerGlobalScope* web_bindings_wrappable_as_worker_global_scope(Wrappable*);
HTML::EnvironmentSettingsObject* web_bindings_principal_realm_settings_object(HostDefined*);
double web_bindings_environment_settings_object_time_origin(HTML::EnvironmentSettingsObject*);
bool web_bindings_environment_settings_object_is_secure_context(HTML::EnvironmentSettingsObject*);
bool web_bindings_environment_settings_object_cross_origin_isolated_capability(HTML::EnvironmentSettingsObject*);
bool web_bindings_environment_settings_object_agent_cluster(HTML::EnvironmentSettingsObject*, u64* agent_cluster);
void web_bindings_environment_settings_object_id(HTML::EnvironmentSettingsObject*, void* ctx, void (*on_id)(void*, ReadonlyBytes));
bool web_bindings_worker_global_scope_is_closing(HTML::WorkerGlobalScope*);
URL::FFI::RustUrl web_bindings_worker_global_scope_url(HTML::WorkerGlobalScope*);
void web_bindings_set_has_pending_activity(HTML::EnvironmentSettingsObject*, DOM::EventTarget*, bool has_pending_activity);
void web_bindings_environment_settings_object_origin(HTML::EnvironmentSettingsObject*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_bindings_environment_settings_object_creation_url(HTML::EnvironmentSettingsObject*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
bool web_bindings_environment_settings_object_top_level_origin(HTML::EnvironmentSettingsObject*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));
void web_bindings_environment_settings_object_api_base_url(HTML::EnvironmentSettingsObject*, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*));
double web_bindings_environment_settings_object_current_wall_time(HTML::EnvironmentSettingsObject*);
void web_bindings_environment_settings_object_parse_url(HTML::EnvironmentSettingsObject*, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_environment_settings_object_encoding_parse_url(HTML::EnvironmentSettingsObject*, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_bindings_with_temporary_execution_context(HTML::EnvironmentSettingsObject*, bool callbacks_enabled, void* context, void (*steps)(void*));
bool web_bindings_wrappable_implements_interface(Wrappable*, u16 interface_name);
HTML::WindowProxy* web_bindings_window_proxy_in_world(HTML::WindowProxy* window_proxy, WrapperWorld* wrapper_world);
bool web_bindings_a_require_trusted_types_for_directive_was_made();
void* web_bindings_element_attribute_map(void* element);
void* web_bindings_relevant_settings_object_of_node_document(void* node);
void* web_bindings_node_document(void* node);
size_t web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(void* node, size_t url);
u8 web_bindings_take_hook_exception(DOM::RustFFI::HookException* exception, u8* simple_exception_type, FlatPtr* message, WebIDL::DOMException** dom_exception);
bool web_bindings_extract_an_origin(Wrappable* wrappable, void* ctx, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));

// The wrapper world of the host defined data of a realm.
void* web_bindings_wrapper_world(HostDefined* host_defined, bool* is_main_world)
{
    auto& wrapper_world = *host_defined->wrapper_world;
    *is_main_world = wrapper_world.is_main_world();
    return &wrapper_world;
}

bool web_bindings_a_require_trusted_types_for_directive_was_made()
{
    return ContentSecurityPolicy::Directives::Directive::a_require_trusted_types_for_directive_was_made();
}

void* web_bindings_element_attribute_map(void* element)
{
    return static_cast<DOM::Element*>(static_cast<GC::Cell*>(element))->attributes().ptr();
}

void* web_bindings_relevant_settings_object_of_node_document(void* node)
{
    auto& document = static_cast<DOM::Node*>(static_cast<GC::Cell*>(node))->document();
    return &document.relevant_settings_object();
}

void* web_bindings_node_document(void* node)
{
    return static_cast<GC::Cell*>(&static_cast<DOM::Node*>(static_cast<GC::Cell*>(node))->document());
}

size_t web_bindings_encoding_parse_and_serialize_url_relative_to_node_document(void* node, size_t url)
{
    auto& document = static_cast<DOM::Node*>(static_cast<GC::Cell*>(node))->document();
    auto url_string = document.encoding_parse_and_serialize_url(Utf16String::from_raw(static_cast<FlatPtr>(url)));
    if (!url_string.has_value())
        return 0;
    return static_cast<size_t>(move(*url_string).into_raw());
}

bool web_bindings_settings_object_exposes_experimental_member(HTML::EnvironmentSettingsObject* settings_object, ReadonlyBytes name)
{
    return HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(*settings_object, StringView { name });
}

// The navigator compatibility mode, numbered as Web::NavigatorCompatibilityMode is: Chrome, Gecko, WebKit.
u8 web_navigator_compatibility_mode()
{
    return to_underlying(ResourceLoader::navigator_compatibility_mode());
}

void web_bindings_for_each_active_window(void* ctx, void (*on_window)(void*, HTML::Window*))
{
    HTML::Window::for_each_active([&](HTML::Window& window) {
        on_window(ctx, &window);
        return IterationDecision::Continue;
    });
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
    window->set_last_activation_timestamp(HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*window)));
    window->set_has_sticky_activation(true);
}

bool web_bindings_wrappable_is_dedicated_worker_global_scope(Wrappable* wrappable)
{
    return wrappable && is<HTML::DedicatedWorkerGlobalScope>(*wrappable);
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
    auto response = environment->page().client().page_did_request_file_system_operation(*environment, request);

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

bool web_bindings_wrappable_is_service_worker_global_scope(Wrappable* wrappable)
{
    return wrappable && is<ServiceWorker::ServiceWorkerGlobalScope>(*wrappable);
}

HTML::LocalNavigable* web_bindings_document_navigable(DOM::Document* document)
{
    return document->navigable().ptr();
}

HTML::Window* web_bindings_document_window(DOM::Document* document)
{
    return document->window().ptr();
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

DOM::DocumentObserver* web_bindings_document_observe_visibility_state(DOM::Document* document, GC::Cell* cell, void (*steps)(GC::Cell*, bool visible))
{
    auto observer = DOM::DocumentObserver::create(*document);
    observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, steps), [](auto& cell, auto& steps, HTML::VisibilityState state) {
        steps(cell.ptr(), state == HTML::VisibilityState::Visible);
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

void web_bindings_document_base_url(DOM::Document* document, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    // NB: The base URL is a temporary that the Rust URL may point into, so it is lent for the call.
    auto base_url = document->base_url();
    auto rust_url = base_url.to_rust();
    on_url(url, &rust_url);
}

void web_bindings_document_fallback_base_url(DOM::Document* document, void* url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto fallback_base_url = document->fallback_base_url();
    auto rust_url = fallback_base_url.to_rust();
    on_url(url, &rust_url);
}

void web_bindings_document_encoding_parse_url(DOM::Document* document, FlatPtr url, void* parsed_url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    auto result = document->encoding_parse_url(Utf16String::from_raw(url));
    if (!result.has_value())
        return;
    auto rust_url = result->to_rust();
    on_url(parsed_url, &rust_url);
}

HTML::PolicyContainer* web_bindings_document_policy_container(DOM::Document* document)
{
    return &document->policy_container().leak_ref();
}

HTML::PolicyContainer* web_bindings_policy_container_clone(HTML::PolicyContainer const* policy_container)
{
    return &policy_container->clone().leak_ref();
}

void web_bindings_policy_container_unref(HTML::PolicyContainer const* policy_container)
{
    policy_container->unref();
}

bool web_bindings_document_is_decoded_svg(DOM::Document* document)
{
    return document->is_decoded_svg();
}

bool web_paint_timing_has_dispatched_scroll_event(HTML::Window* window)
{
    return window->has_dispatched_scroll_event();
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

// The settings object of the realm whose host defined data this is, which is that of its principal realm.
HTML::EnvironmentSettingsObject* web_bindings_principal_realm_settings_object(HostDefined* host_defined)
{
    return host_defined->principal_host_defined().environment_settings_object.ptr();
}

double web_bindings_environment_settings_object_time_origin(HTML::EnvironmentSettingsObject* settings_object)
{
    return settings_object->time_origin();
}

bool web_bindings_environment_settings_object_is_secure_context(HTML::EnvironmentSettingsObject* settings_object)
{
    return HTML::is_secure_context(*settings_object);
}

bool web_bindings_environment_settings_object_cross_origin_isolated_capability(HTML::EnvironmentSettingsObject* settings_object)
{
    return settings_object->cross_origin_isolated_capability() == HTML::CanUseCrossOriginIsolatedAPIs::Yes;
}

void web_bindings_environment_settings_object_id(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_id)(void*, ReadonlyBytes))
{
    on_id(ctx, settings_object->id.to_string().bytes());
}

HTML::WorkerGlobalScope* web_bindings_wrappable_as_worker_global_scope(Wrappable* wrappable)
{
    return wrappable ? as_if<HTML::WorkerGlobalScope>(*wrappable) : nullptr;
}

bool web_bindings_worker_global_scope_is_closing(HTML::WorkerGlobalScope* worker_global_scope)
{
    return worker_global_scope->is_closing();
}

URL::FFI::RustUrl web_bindings_worker_global_scope_url(HTML::WorkerGlobalScope* worker_global_scope)
{
    return worker_global_scope->url().to_rust();
}

bool web_bindings_environment_settings_object_agent_cluster(HTML::EnvironmentSettingsObject* settings_object, u64* agent_cluster)
{
    auto id = settings_object->agent_cluster_id();
    if (!id.has_value())
        return false;
    *agent_cluster = *id;
    return true;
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

void web_bindings_set_has_pending_activity(HTML::EnvironmentSettingsObject* settings_object, DOM::EventTarget* event_target, bool has_pending_activity)
{
    HTML::global_window_or_worker_global_scope(*settings_object).set_has_pending_activity(*event_target, has_pending_activity);
}

void web_bindings_with_temporary_execution_context(HTML::EnvironmentSettingsObject* settings_object, bool callbacks_enabled, void* context, void (*steps)(void*))
{
    HTML::TemporaryExecutionContext execution_context { *settings_object, callbacks_enabled ? HTML::TemporaryExecutionContext::CallbacksEnabled::Yes : HTML::TemporaryExecutionContext::CallbacksEnabled::No };
    steps(context);
}

bool web_bindings_wrappable_implements_interface(Wrappable* wrappable, u16 interface_name)
{
    return wrappable->implements_interface(static_cast<InterfaceName>(interface_name));
}

// The WindowProxy whose object scripts of the wrapper world see for the WindowProxy, or null if it is null.
HTML::WindowProxy* web_bindings_window_proxy_in_world(HTML::WindowProxy* window_proxy, WrapperWorld* wrapper_world)
{
    if (!window_proxy)
        return nullptr;
    return &window_proxy->main_world_window_proxy().window_proxy_for(*wrapper_world);
}

// Takes the exception that the slot holds: 0 for a simple exception, whose type and message it writes, 1 for a
// DOMException, which it writes, and 2 for the pending JavaScript exception, which the Rust bindings then take.
u8 web_bindings_take_hook_exception(DOM::RustFFI::HookException* exception, u8* simple_exception_type, FlatPtr* message, WebIDL::DOMException** dom_exception)
{
    return DOM::take_hook_exception(*exception).visit([&](WebIDL::SimpleException& simple_exception) -> u8 {
            *simple_exception_type = to_underlying(simple_exception.type);
            *message = move(simple_exception.message).into_raw();
            return 0; }, [&](GC::Ref<WebIDL::DOMException> const& exception) -> u8 {
            *dom_exception = exception.ptr();
            return 1; }, [](WebIDL::PendingJavaScriptException const&) -> u8 { return 2; });
}

// https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin
bool web_bindings_extract_an_origin(Wrappable* wrappable, void* ctx, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    auto origin = wrappable->extract_an_origin();
    if (!origin.has_value())
        return false;
    URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        on_origin(ctx, &ffi_origin);
    });
    return true;
}

void web_bindings_deferred_invoke(void* cell, void (*steps)(void*))
{
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

void web_bindings_spin_until(GC::Cell* cell, bool (*condition)(GC::Cell*))
{
    // NB: The function's captures, which the collector traces, keep the cell alive while the event loop spins.
    HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *cell }, condition), [](auto& cell, auto& condition) {
        return condition(cell.ptr());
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

void web_bindings_queue_a_task(u8 task_source, void* cell, void (*steps)(void*))
{
    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    HTML::queue_a_task(static_cast<HTML::Task::Source>(task_source), nullptr, nullptr, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
}

u64 web_bindings_queue_a_global_task(HTML::EnvironmentSettingsObject& global_settings_object, u8 task_source, u8 priority, void* cell, void (*steps)(void*))
{
    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    auto task_id = HTML::queue_global_task(static_cast<HTML::Task::Source>(task_source), global_settings_object, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }),
        static_cast<HTML::Task::Priority>(priority));
    return task_id.value();
}

// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-initialisation-steps
// NB: Steps 12 and 13 of the timer initialization steps: the task that queue_global_task() queues on the timer task
//     source, which carries the timer nesting level.
void web_bindings_queue_a_timer_task(HTML::EnvironmentSettingsObject& global_settings_object, u32 timer_nesting_level, void* cell, void (*steps)(void*))
{
    GC::Ptr<DOM::Document const> document;
    if (auto* window = as_if<HTML::Window>(global_settings_object.global_object_impl()))
        document = &window->associated_document();
    // NB: The task's captures, which the collector traces, keep the cell alive until the steps run.
    auto task = HTML::Task::create(HTML::Task::Source::TimerTask, document, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *static_cast<GC::Cell*>(cell) }, steps), [](auto& cell, auto& steps) {
        steps(cell.ptr());
    }));
    task->set_timer_nesting_level(timer_nesting_level);
    HTML::relevant_agent(global_settings_object).event_loop->task_queue().add(task);
}

void web_bindings_remove_tasks(HTML::EnvironmentSettingsObject* settings_object, ReadonlySpan<u64> task_ids)
{
    auto& event_loop = *HTML::relevant_agent(*settings_object).event_loop;
    event_loop.task_queue().remove_tasks_matching([&](auto const& task) {
        return task_ids.contains_slow(task.id().value());
    });
}

u64 web_bindings_currently_running_task(HTML::EnvironmentSettingsObject* settings_object)
{
    auto& event_loop = *HTML::relevant_agent(*settings_object).event_loop;
    auto task_id = event_loop.currently_running_task_id();
    VERIFY(task_id.has_value());
    return task_id->value();
}

bool web_bindings_settings_objects_are_same_origin_domain(HTML::EnvironmentSettingsObject* settings_object, HTML::EnvironmentSettingsObject* other_settings_object)
{
    return settings_object->origin().is_same_origin_domain(other_settings_object->origin());
}

// AD-HOC: None of invoking a callback function, constructing one, or calling a user object's operation checks that the
//         callback's realm can still run script, so a callback from a page that's been navigated away from (or an
//         iframe that's been removed) would keep running wherever a live object holds it — a timer on the new page's
//         Window, e.g., which lets the old page's code re-arm itself there and keep the whole old page alive. So the
//         Rust bindings refuse to call into a realm whose global object is a Window whose associated Document isn't
//         fully active. See https://github.com/whatwg/webidl/issues/993.
bool web_bindings_is_settings_object_of_inactive_window(HTML::EnvironmentSettingsObject* settings_object)
{
    // Only a Window's settings object has a responsible document: the Window's associated Document.
    auto document = settings_object->responsible_document();
    return document && !document->is_fully_active();
}
}

// NB: The Rust bindings read and destroy the sequences of objects that the C++ steps of a [RustBindings] member return,
//     in Libraries/LibWeb/Bindings/Rust/src/bindings/cpp_steps.rs.
extern "C" {

size_t web_bindings_cpp_steps_object_sequence_length(CppStepsObjectSequence const*);
size_t web_bindings_cpp_steps_object_sequence_length(CppStepsObjectSequence const* sequence)
{
    return sequence->words.size();
}

u64 web_bindings_cpp_steps_object_sequence_word(CppStepsObjectSequence const*, size_t index);
u64 web_bindings_cpp_steps_object_sequence_word(CppStepsObjectSequence const* sequence, size_t index)
{
    return sequence->words[index];
}

void web_bindings_destroy_cpp_steps_object_sequence(CppStepsObjectSequence*);
void web_bindings_destroy_cpp_steps_object_sequence(CppStepsObjectSequence* sequence)
{
    delete sequence;
}
}

}
