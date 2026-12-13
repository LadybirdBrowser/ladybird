/*
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefCounted.h>
#include <AK/Utf16String.h>
#include <LibCore/EventLoop.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>
#include <LibWeb/HTML/Scripting/ScriptCompilation.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

// NB: A compilation is held outside of the GC heap.
GC_UNTRACED_CAPTURE(Web::HTML::ScriptCompilation);

namespace Web::HTML {

static ReadonlyBytes body_bytes_view(Fetch::Infrastructure::FetchAlgorithms::BodyBytes const& body_bytes)
{
    return body_bytes.get<Core::ImmutableBytes>().bytes();
}

static ByteBuffer take_body_bytes_as_byte_buffer(Fetch::Infrastructure::FetchAlgorithms::BodyBytes& body_bytes)
{
    return body_bytes.get<Core::ImmutableBytes>().copy_to_byte_buffer().release_value_but_fixme_should_propagate_errors();
}

// The key that a script compiled from a response is stored under, if the rules of HTTP caching let a cache store the
// response, and the request has a partition to store it in.
static Optional<ScriptCompilation::CacheKey> compiled_script_cache_key(Fetch::Infrastructure::Request const& request, URL::URL const& url, u32 status_code, HTTP::HeaderList const& response_headers)
{
    if (!Fetch::Fetching::http_memory_cache_enabled() || request.cache_mode() == HTTP::CacheMode::NoStore)
        return {};
    if (!HTTP::is_cacheable(request.method(), request.header_list()) || !HTTP::is_cacheable(status_code, response_headers))
        return {};

    auto partition = Fetch::Fetching::determine_the_http_cache_partition(request);
    if (!partition.has_value())
        return {};

    return ScriptCompilation::CacheKey {
        .partition = partition.release_value(),
        .url_without_fragment = Utf16String::from_utf8(HTTP::serialize_url_for_cache_storage(url)),
    };
}

// Submit parsing and top-level bytecode generation to the thread pool, then bounce back to the main thread via
// deferred_invoke once the worker is done, and on to a task of the settings object's global there. Syntax errors still
// come back in the compilation so the main thread can report them through the same Script/ModuleScript construction
// paths; successful programs still need to be turned into records on the main thread.
// A compilation that found its program in the cache of compiled scripts skips all of this.
static void compile_off_thread(EnvironmentSettingsObject& settings_object, ScriptCompilation compilation, GC::Ref<GC::Function<void(ScriptCompilation)>> on_compiled)
{
    // The script runs in a task of the settings object's global, so never beside a rendering update in flight that holds
    // back the tasks of its document, and the microtasks it queues (e.g. promise reactions from react_to_promise during
    // module linking) are drained after it.
    auto run_callback = [settings_object = GC::make_root(settings_object), on_compiled = GC::make_root(on_compiled)](ScriptCompilation compilation) mutable {
        compilation.finish();
        queue_global_task(Task::Source::Networking, *settings_object, GC::create_function(GC::Heap::the(), GC::captures(on_compiled, move(compilation)), [](auto& on_compiled, auto& compilation) {
            on_compiled->function()(move(compilation));
        }));
    };

    if (!compilation.needs_compiling()) {
        run_callback(move(compilation));
        return;
    }

    auto compile = [compilation = move(compilation)]() mutable {
        compilation.compile();
        return move(compilation);
    };
    Platform::run_on_thread_pool<ScriptCompilation>(move(compile), move(run_callback));
}

GC_DEFINE_ALLOCATOR(FetchContext);

ScriptFetchOptions default_script_fetch_options()
{
    // The default script fetch options are a script fetch options whose cryptographic nonce is the empty string,
    // integrity metadata is the empty string, parser metadata is "not-parser-inserted", credentials mode is "same-origin",
    // referrer policy is the empty string, and fetch priority is "auto".
    return ScriptFetchOptions {
        .cryptographic_nonce = {},
        .integrity_metadata = {},
        .parser_metadata = Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted,
        .credentials_mode = Fetch::Infrastructure::Request::CredentialsMode::SameOrigin,
        .referrer_policy = {},
        .fetch_priority = Fetch::Infrastructure::Request::Priority::Auto
    };
}

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/module_loading.rs.
GC::Cell* web_html_module_map_of_world_realm(GC::Cell& world_realm);
void web_html_set_module_map_of_world_realm(GC::Cell& world_realm, GC::Cell& module_map);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
FlatPtr web_html_resolve_a_module_integrity_metadata(URL::FFI::RustUrl const&, EnvironmentSettingsObject const&);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
EnvironmentSettingsObject* web_html_script_settings_object(Script&);
void web_html_script_base_url(Script&, void* base_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
}

EnvironmentSettingsObject* web_html_script_settings_object(Script& script)
{
    return &script.settings_object();
}

void web_html_script_base_url(Script& script, void* base_url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    if (!script.base_url().has_value())
        return;
    auto rust_url = script.base_url()->to_rust();
    on_url(base_url, &rust_url);
}

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/module_loading.rs, which runs
// https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule.
extern "C" {
bool web_html_global_object_is_worklet_or_service_worker_global_scope(EnvironmentSettingsObject&);
void web_html_run_on_fetch_script_complete(GC::Function<void(GC::Ptr<Script>)>&, Script*);
void web_html_fetch_descendants_of_and_link_a_module_script(ModuleScript&, FetchContext&, EnvironmentSettingsObject& callback_settings, GC::Function<void(GC::Ptr<Script>)>& on_complete);
void web_html_fetch_imported_module(Script* referencing_script, EnvironmentSettingsObject&, GC::Cell* world_realm, FetchContext* load_state, URL::FFI::RustUrl const&, FlatPtr module_type, GC::Cell& load);

// Defined in Libraries/LibWeb/Bindings/Rust/src/html/module_loading.rs.
void web_html_finish_loading_imported_module(GC::Cell& load, Script* module_script);
}

// Whether the global object of the settings object implements WorkletGlobalScope or ServiceWorkerGlobalScope.
bool web_html_global_object_is_worklet_or_service_worker_global_scope(EnvironmentSettingsObject& settings_object)
{
    auto const& global_object = settings_object.global_object_impl();
    return global_object.implements_interface("WorkletGlobalScope"_string) || global_object.implements_interface("ServiceWorkerGlobalScope"_string);
}

void web_html_run_on_fetch_script_complete(GC::Function<void(GC::Ptr<Script>)>& on_complete, Script* script)
{
    on_complete.function()(script);
}

// Steps 10 to 16 of https://html.spec.whatwg.org/multipage/webappapis.html#hostloadimportedmodule, given
// referencingScript (or null), settingsObject, loadState (or null), url, moduleRequest's module type, which the caller
// lends, and the cell that onSingleFetchComplete is given. The module script is of world_realm, a realm of a wrapper
// world other than the main one, if not null.
void web_html_fetch_imported_module(Script* referencing_script, EnvironmentSettingsObject& settings_object, GC::Cell* world_realm, FetchContext* load_state, URL::FFI::RustUrl const& rust_url, FlatPtr module_type, GC::Cell& load)
{
    URL::URL url;
    url.set_from_rust(rust_url);

    // 4. Let originalFetchOptions be the default script fetch options.
    auto original_fetch_options = default_script_fetch_options();

    // 5. Let fetchReferrer be "client".
    Fetch::Infrastructure::Request::ReferrerType fetch_referrer = Fetch::Infrastructure::Request::Referrer::Client;

    // 6. If referrer is a Script Record or a Cyclic Module Record, then:
    if (referencing_script) {
        // 3. Set fetchReferrer to referencingScript's base URL.
        fetch_referrer = referencing_script->base_url().value();

        // 4. Set originalFetchOptions to referencingScript's fetch options.
        original_fetch_options = referencing_script->fetch_options();
    }

    // 10. Let fetchOptions be the result of getting the descendant script fetch options given originalFetchOptions, url, and settingsObject.
    auto fetch_options = get_descendant_script_fetch_options(original_fetch_options, url, settings_object, world_realm);

    // 11. Let destination be "script".
    auto destination = Fetch::Infrastructure::Request::Destination::Script;

    // 12. Let fetchClient be settingsObject.
    FetchClient fetch_client { GC::Ref { settings_object } };

    // 15. If loadState is not undefined, then:
    PerformTheFetchHook perform_fetch;
    if (load_state) {
        // 1. Set destination to loadState.[[Destination]].
        destination = load_state->destination;

        // 2. Set fetchClient to loadState.[[FetchClient]].
        fetch_client = load_state->fetch_client;

        // For step 13
        perform_fetch = load_state->perform_fetch;
    }

    // NB: The Rust bindings run onSingleFetchComplete given moduleScript.
    auto on_single_fetch_complete = create_on_fetch_script_complete(settings_object.heap(), GC::captures(GC::Ref { load }), [](auto& load, GC::Ptr<Script> const& module_script) {
        web_html_finish_loading_imported_module(*load, module_script.ptr());
    });

    // 16. Fetch a single imported module script given url, fetchClient, destination, fetchOptions, settingsObject, fetchReferrer,
    //     moduleRequest, and onSingleFetchComplete as defined below.
    //     If loadState is not undefined and loadState.[[PerformFetch]] is not null, pass loadState.[[PerformFetch]] along as well.
    fetch_single_imported_module_script(move(url), fetch_client, destination, fetch_options, settings_object, fetch_referrer, Utf16String::from_raw(module_type), perform_fetch, on_single_fetch_complete, world_realm);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#set-up-the-classic-script-request
static void set_up_classic_script_request(Fetch::Infrastructure::Request& request, ScriptFetchOptions const& options)
{
    // Set request's cryptographic nonce metadata to options's cryptographic nonce, its integrity metadata to options's
    // integrity metadata, its parser metadata to options's parser metadata, its referrer policy to options's referrer
    // policy, its render-blocking to options's render-blocking, and its priority to options's fetch priority.
    request.set_cryptographic_nonce_metadata(options.cryptographic_nonce);
    request.set_integrity_metadata(options.integrity_metadata);
    request.set_parser_metadata(options.parser_metadata);
    request.set_referrer_policy(options.referrer_policy);
    request.set_render_blocking(options.render_blocking);
    request.set_priority(options.fetch_priority);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#set-up-the-module-script-request
void set_up_module_script_request(Fetch::Infrastructure::Request& request, ScriptFetchOptions const& options)
{
    // Set request's cryptographic nonce metadata to options's cryptographic nonce, its integrity metadata to options's
    // integrity metadata, its parser metadata to options's parser metadata, its credentials mode to options's credentials
    // mode, its referrer policy to options's referrer policy, its render-blocking to options's render-blocking, and its
    // priority to options's fetch priority.
    request.set_cryptographic_nonce_metadata(options.cryptographic_nonce);
    request.set_integrity_metadata(options.integrity_metadata);
    request.set_parser_metadata(options.parser_metadata);
    request.set_credentials_mode(options.credentials_mode);
    request.set_referrer_policy(options.referrer_policy);
    request.set_render_blocking(options.render_blocking);
    request.set_priority(options.fetch_priority);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#get-the-descendant-script-fetch-options
ScriptFetchOptions get_descendant_script_fetch_options(ScriptFetchOptions const& original_options, URL::URL const& url, EnvironmentSettingsObject& settings_object, GC::Ptr<GC::Cell> world_realm)
{
    // 1. Let newOptions be a copy of originalOptions.
    auto new_options = original_options;

    // 2. Let integrity be the result of resolving a module integrity metadata with url and settingsObject.
    // INTEROP: The integrity metadata of the page's import map, like the rest of the import map, does not govern the
    //          modules that script of a wrapper world other than the main one imports.
    auto integrity = world_realm ? Utf16String {} : resolve_a_module_integrity_metadata(url, settings_object);

    // 3. Set newOptions's integrity metadata to integrity.
    new_options.integrity_metadata = integrity;

    // 4. Set newOptions's fetch priority to "auto".
    new_options.fetch_priority = Fetch::Infrastructure::Request::Priority::Auto;

    // 5. Return newOptions.
    return new_options;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
Utf16String resolve_a_module_integrity_metadata(URL::URL const& url, EnvironmentSettingsObject& settings_object)
{
    return Utf16String::adopt_raw(web_html_resolve_a_module_integrity_metadata(url.to_rust(), settings_object));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
void fetch_classic_script(URL::URL const& url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions options, CORSSettingAttribute cors_setting, Utf16String character_encoding, OnFetchScriptComplete on_complete)
{
    // 1. Let request be the result of creating a potential-CORS request given url, "script", and CORS setting.
    auto request = create_potential_CORS_request(url, Fetch::Infrastructure::Request::Destination::Script, cors_setting);

    // 2. Set request's client to settings object.
    request->set_client(settings_object.address());

    // 3. Set request's initiator type to "script".
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Script);

    // 4. Set up the classic script request given request and options.
    set_up_classic_script_request(*request, options);

    // NB: The script is created in several places below. They all hand it to onComplete, which is where we set its
    //     fetch options to options.
    on_complete = create_on_fetch_script_complete(GC::Heap::the(), GC::captures(options, on_complete), [](auto& options, auto& on_complete, GC::Ptr<Script> script) {
        if (script)
            script->set_fetch_options(options);
        on_complete->function()(script);
    });

    // 5. Fetch request with the following processResponseConsumeBody steps given response response and null, failure,
    //    or a byte sequence bodyBytes:
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(request, settings_object, move(character_encoding), on_complete), [](NonnullRefPtr<Fetch::Infrastructure::Request>& request, EnvironmentSettingsObject& settings_object, Utf16String& character_encoding, OnFetchScriptComplete& on_complete, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        // NB: Whether response was CORS-cross-origin must be determined before unwrapping it, since the internal
        //     response of an opaque filtered response is never CORS-cross-origin itself.
        auto response_was_cors_cross_origin = response->is_cors_cross_origin();

        // 1. Set response to response's unsafe response.
        response = response->unsafe_response();

        // 2. If either of the following conditions are met:
        // - bodyBytes is null or failure; or
        // - response's status is not an ok status,
        if (body_bytes.template has<Empty>() || body_bytes.template has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>() || !Fetch::Infrastructure::is_ok_status(response->status())) {
            // then run onComplete given null, and abort these steps.
            on_complete->function()(nullptr);
            return;
        }

        // 3. Let potentialMIMETypeForEncoding be the result of extracting a MIME type given response's header list.
        auto potential_mime_type_for_encoding = Fetch::Infrastructure::extract_mime_type(response->header_list());

        // 4. Set character encoding to the result of legacy extracting an encoding given potentialMIMETypeForEncoding
        //    and character encoding.
        auto fallback_character_encoding = TextCodec::get_standardized_encoding(character_encoding);
        VERIFY(fallback_character_encoding.has_value());
        auto extracted_character_encoding = Fetch::Infrastructure::legacy_extract_an_encoding(potential_mime_type_for_encoding, *fallback_character_encoding);

        // 5. Let source text be the result of decoding bodyBytes to Unicode, using character encoding as the fallback
        //    encoding.
        auto fallback_decoder = TextCodec::decoder_for(extracted_character_encoding);
        VERIFY(fallback_decoder.has_value());
        auto source_text = TextCodec::decode_to_utf16(body_bytes_view(body_bytes), *fallback_decoder).release_value_but_fixme_should_propagate_errors();

        // 6. Let muted errors be true if response was CORS-cross-origin, and false otherwise.
        auto muted_errors = response_was_cors_cross_origin ? ClassicScript::MutedErrors::Yes : ClassicScript::MutedErrors::No;

        // 7. Let script be the result of creating a classic script given source text, settings object's realm, response's URL,
        //    options, and muted errors.
        auto response_url = response->url().value_or({});

        // NB: The filename is the request's URL. The response's URL could reveal where a cross-origin request was
        //     redirected.
        auto filename = request->url().to_byte_string();
        auto source_filename = utf16_string_from_url_ascii(filename.view());

        auto cache_key = compiled_script_cache_key(request, request->url(), response->status(), response->header_list());
        auto compilation = ScriptCompilation::start(move(source_filename), move(source_text), ScriptCompilation::Type::ClassicScript, 1, move(cache_key));

        compile_off_thread(settings_object, move(compilation),
            GC::create_function(GC::Heap::the(), GC::captures(move(response_url), move(filename), muted_errors, on_complete, settings_object), [](URL::URL& response_url, ByteString& filename, ClassicScript::MutedErrors muted_errors, OnFetchScriptComplete& on_complete, EnvironmentSettingsObject& settings_object, ScriptCompilation compilation) {
                auto script = ClassicScript::create_from_compilation(move(filename), move(compilation), settings_object, move(response_url), muted_errors);
                on_complete->function()(script);
            }));
    });

    Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
WebIDL::ExceptionOr<void> fetch_classic_worker_script(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete)
{
    // 1. Let request be a new request whose URL is url, client is fetchClient, destination is destination, initiator type is "other",
    //    mode is "same-origin", credentials mode is "same-origin", parser metadata is "not-parser-inserted",
    //    and whose use-URL-credentials flag is set.
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(url);
    request->set_client(Fetch::Fetching::request_client(fetch_client));
    request->set_destination(destination);
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Other);
    request->set_mode(Fetch::Infrastructure::Request::Mode::SameOrigin);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::SameOrigin);
    request->set_parser_metadata(Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted);
    request->set_use_url_credentials(true);

    auto process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(settings_object, on_complete), [](EnvironmentSettingsObject& settings_object, OnFetchScriptComplete& on_complete, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        // 1. Set response to response's unsafe response.
        response = response->unsafe_response();

        // 2. If either of the following conditions are met:
        // - bodyBytes is null or failure; or
        // - response's status is not an ok status,
        if (body_bytes.template has<Empty>() || body_bytes.template has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>() || !Fetch::Infrastructure::is_ok_status(response->status())) {
            // then run onComplete given null, and abort these steps.
            on_complete->function()(nullptr);
            return;
        }

        // 3. If all of the following are true:
        // - response's URL's scheme is an HTTP(S) scheme; and
        // - the result of extracting a MIME type from response's header list is not a JavaScript MIME type,
        auto maybe_mime_type = Fetch::Infrastructure::extract_mime_type(response->header_list());
        auto mime_type_is_javascript = maybe_mime_type.has_value() && maybe_mime_type->is_javascript();

        if (response->url().has_value() && Fetch::Infrastructure::is_http_or_https_scheme(response->url()->scheme()) && !mime_type_is_javascript) {
            auto mime_type_serialized = maybe_mime_type.has_value() ? maybe_mime_type->serialized() : "unknown"_string;
            dbgln("Invalid non-javascript mime type \"{}\" for worker script at {}", mime_type_serialized, response->url().value());

            // then run onComplete given null, and abort these steps.
            on_complete->function()(nullptr);
            return;
        }
        // NOTE: Other fetch schemes are exempted from MIME type checking for historical web-compatibility reasons.
        //       We might be able to tighten this in the future; see https://github.com/whatwg/html/issues/3255.

        // 4. Let sourceText be the result of UTF-8 decoding bodyBytes.
        auto source_text = Utf16String::from_utf8_with_replacement_character(body_bytes_view(body_bytes));

        // 5. Let script be the result of creating a classic script using sourceText, settingsObject,
        //    response's URL, and the default classic script fetch options.
        auto response_url = response->url().value_or({});
        auto script = ClassicScript::create(response_url.to_byte_string(), source_text, settings_object, response_url);

        // 6. Run onComplete given script.
        on_complete->function()(script);
    });

    // 2. If performFetch was given, run performFetch with request, true, and with processResponseConsumeBody as defined below.
    if (perform_fetch != nullptr) {
        TRY(perform_fetch->function()(request, TopLevelModule::Yes, process_response_consume_body));
    }

    // Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    else {
        Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
        fetch_algorithms_input.process_response_consume_body = process_response_consume_body;
        Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
    }
    return {};
}

// NB: The response and body bytes of a classic worker imported script's fetch, which its processResponseConsumeBody
//     sets while the fetching algorithm pauses.
struct ImportedScriptResponseHolder : RefCounted<ImportedScriptResponseHolder> {
    void visit_edges(GC::Cell::Visitor& visitor) const { visitor.visit(response); }

    GC::Ptr<Fetch::Infrastructure::ResponseView> response;
    Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes;
};

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-imported-script
WebIDL::ExceptionOr<GC::Ref<ClassicScript>> fetch_a_classic_worker_imported_script(URL::URL const& url, HTML::EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch)
{
    // 1. Let response be null.
    // 2. Let bodyBytes be null.
    auto holder = make_ref_counted<ImportedScriptResponseHolder>();

    // 3. Let request be a new request whose URL is url, client is settingsObject, destination is "script", initiator type is "other",
    //    parser metadata is "not-parser-inserted", and whose use-URL-credentials flag is set.
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(url);
    request->set_client(settings_object.address());
    request->set_destination(Fetch::Infrastructure::Request::Destination::Script);
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Other);
    request->set_parser_metadata(Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted);
    request->set_use_url_credentials(true);

    auto process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(holder), [](NonnullRefPtr<ImportedScriptResponseHolder>& holder, GC::Ref<Fetch::Infrastructure::ResponseView> res, Fetch::Infrastructure::FetchAlgorithms::BodyBytes bb) {
        // 1. Set bodyBytes to bb.
        holder->body_bytes = move(bb);

        // 2. Set response to res.
        holder->response = res;
    });

    // 4. If performFetch was given, run performFetch with request, true, and with processResponseConsumeBody as defined below.
    if (perform_fetch) {
        TRY(perform_fetch->function()(request, TopLevelModule::Yes, process_response_consume_body));
    }
    // Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    // AD-HOC: The fetch runs on a parallel queue, since the event loop it would otherwise queue tasks on is paused below.
    else {
        Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::SyncAccumulate };
        fetch_algorithms_input.process_response_consume_body = process_response_consume_body;
        Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)), Fetch::Fetching::UseParallelQueue::Yes);
    }

    // 5. Pause until response is not null.
    auto& event_loop = settings_object.responsible_event_loop();
    auto response_is_not_null = GC::create_function(GC::Heap::the(), GC::captures(holder), [](NonnullRefPtr<ImportedScriptResponseHolder>& holder) -> bool {
        return !!holder->response;
    });
    if (perform_fetch) {
        // AD-HOC: The event loop is spun rather than paused, since a perform the fetch hook may queue tasks on it.
        event_loop.spin_until(response_is_not_null);
    } else {
        auto pause_handle = event_loop.pause(EventLoop::UpdateTheRendering::No);
        Platform::EventLoopPlugin::the().spin_until(response_is_not_null);
    }
    auto response = holder->response;
    auto body_bytes = move(holder->body_bytes);

    // NB: The event loop gives up on an aborted script before the response comes.
    if (!response)
        return WebIDL::NetworkError::create("Network error"_utf16);

    // NB: Whether response was CORS-cross-origin must be determined before unwrapping it, since the internal
    //     response of an opaque filtered response is never CORS-cross-origin itself.
    auto response_was_cors_cross_origin = response->is_cors_cross_origin();

    // 6. Set response to response's unsafe response.
    response = response->unsafe_response();

    // 7. If any of the following are true:
    //    - bodyBytes is null or failure;
    //    - response's status is not an ok status; or
    //    - the result of extracting a MIME type from response's header list is not a JavaScript MIME type,
    //    then throw a "NetworkError" DOMException.
    if (body_bytes.template has<Empty>() || body_bytes.template has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>()
        || !Fetch::Infrastructure::is_ok_status(response->status())
        || !Fetch::Infrastructure::extract_mime_type(response->header_list()).has_value() || !Fetch::Infrastructure::extract_mime_type(response->header_list())->is_javascript()) {
        return WebIDL::NetworkError::create("Network error"_utf16);
    }

    // 8. Let sourceText be the result of UTF-8 decoding bodyBytes.
    auto source_text = Utf16String::from_utf8_with_replacement_character(body_bytes_view(body_bytes));

    // 9. Let mutedErrors be true if response was CORS-cross-origin, and false otherwise.
    auto muted_errors = response_was_cors_cross_origin ? ClassicScript::MutedErrors::Yes : ClassicScript::MutedErrors::No;

    // 10. Let script be the result of creating a classic script given sourceText, settingsObject, response's URL, the default classic script fetch options, and mutedErrors.
    auto response_url = response->url().value_or({});
    auto script = ClassicScript::create(url.to_byte_string(), source_text, settings_object, response_url, 1, muted_errors);

    // 11. Return script.
    return script;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-worker-script-tree
WebIDL::ExceptionOr<void> fetch_module_worker_script_graph(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete, Fetch::Infrastructure::Request::CredentialsMode credentials_mode)
{
    return fetch_worklet_module_worker_script_graph(url, fetch_client, destination, settings_object, move(perform_fetch), move(on_complete), credentials_mode);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-worklet/module-worker-script-graph
WebIDL::ExceptionOr<void> fetch_worklet_module_worker_script_graph(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete, Fetch::Infrastructure::Request::CredentialsMode credentials_mode)
{
    // 1. Let options be a script fetch options whose cryptographic nonce is the empty string,
    //    integrity metadata is the empty string, parser metadata is "not-parser-inserted",
    //    credentials mode is credentialsMode, referrer policy is the empty string, and fetch priority is "auto".
    auto options = ScriptFetchOptions {
        .cryptographic_nonce = {},
        .integrity_metadata = {},
        .parser_metadata = Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted,
        .credentials_mode = credentials_mode,
        .referrer_policy = ReferrerPolicy::ReferrerPolicy::EmptyString,
        .fetch_priority = Fetch::Infrastructure::Request::Priority::Auto
    };

    // onSingleFetchComplete given result is the following algorithm:
    auto on_single_fetch_complete = create_on_fetch_script_complete(GC::Heap::the(), GC::captures(fetch_client, destination, perform_fetch, on_complete), [](auto& fetch_client, auto& destination, auto& perform_fetch, auto& on_complete, GC::Ptr<Script> result) {
        // 1. If result is null, run onComplete with null, and abort these steps.
        if (!result) {
            dbgln("on single fetch complete with nool");
            on_complete->function()(nullptr);
            return;
        }

        // 2. Fetch the descendants of and link result given fetchClient, destination, and onComplete. If performFetch was given, pass it along as well.
        fetch_descendants_of_and_link_a_module_script(as<ModuleScript>(*result), fetch_client, destination, perform_fetch, on_complete);
    });

    // 2. Fetch a single module script given url, fetchClient, destination, options, settingsObject, "client", true,
    //    and onSingleFetchComplete as defined below. If performFetch was given, pass it along as well.
    fetch_single_module_script(url, fetch_client, destination, options, settings_object, Fetch::Infrastructure::Request::Referrer::Client, {}, TopLevelModule::Yes, move(perform_fetch), on_single_fetch_complete);

    return {};
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-destination-from-module-type
Fetch::Infrastructure::Request::Destination fetch_destination_from_module_type(Fetch::Infrastructure::Request::Destination default_destination, Utf16View module_type)
{
    // 1. If moduleType is "json", then return "json".
    if (module_type == "json"sv)
        return Fetch::Infrastructure::Request::Destination::JSON;

    // 2. If moduleType is "css", then return "style".
    if (module_type == "css"sv)
        return Fetch::Infrastructure::Request::Destination::Style;

    // 3. If moduleType is "text", then return "text".
    if (module_type == "text"sv)
        return Fetch::Infrastructure::Request::Destination::Text;

    // 4. Return defaultDestination.
    return default_destination;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-module-script
// The module map of the realm that a Window has in a wrapper world other than the main one, which the first module
// script of that realm creates.
static ModuleMap& module_map_of_world_realm(GC::Cell& world_realm)
{
    if (auto* module_map = web_html_module_map_of_world_realm(world_realm))
        return static_cast<ModuleMap&>(*module_map);
    auto module_map = GC::Heap::the().allocate<ModuleMap>();
    web_html_set_module_map_of_world_realm(world_realm, *module_map);
    return *module_map;
}

void fetch_single_module_script(URL::URL const& url,
    FetchClient const& fetch_client,
    Fetch::Infrastructure::Request::Destination destination,
    ScriptFetchOptions const& options,
    EnvironmentSettingsObject& settings_object,
    Web::Fetch::Infrastructure::Request::ReferrerType const& referrer,
    Optional<Utf16String> const& module_type_of_module_request,
    TopLevelModule is_top_level,
    PerformTheFetchHook perform_fetch,
    OnFetchScriptComplete on_complete,
    GC::Ptr<GC::Cell> world_realm)
{
    // 1. Let moduleType be "javascript-or-wasm".
    Utf16String module_type = "javascript-or-wasm"_utf16;

    // 2. If moduleRequest was given, then set moduleType to the result of running the module type from module request steps given moduleRequest.
    // NB: Callers that were given moduleRequest pass the result of running the module type from module request steps
    //     given it, which the Rust bindings run.
    if (module_type_of_module_request.has_value())
        module_type = *module_type_of_module_request;

    // 3. Assert: the result of running the module type allowed steps given moduleType and settingsObject is true.
    //    Otherwise, we would not have reached this point because a failure would have been raised when inspecting
    //    moduleRequest.[[Attributes]] in HostLoadImportedModule or fetch a single imported module script.
    VERIFY(module_type_allowed(settings_object, module_type));

    // 4. Let moduleMap be settingsObject's module map.
    // INTEROP: A module script of a wrapper world other than the main one is of the module map of the realm that the
    //          Window has in that world, so that the module instances of a world are its own.
    auto& module_map = world_realm ? module_map_of_world_realm(*world_realm) : settings_object.module_map();

    // 5. If moduleMap[(url, moduleType)] is a module script, run onComplete given
    //    moduleMap[(url, moduleType)], and return.
    auto entry = module_map.get(url, module_type);
    if (entry.has_value() && entry->has<GC::Ref<ModuleScript>>()) {
        on_complete->function()(entry->get<GC::Ref<ModuleScript>>());
        return;
    }

    // 6. If moduleMap[(url, moduleType)] is a list, append onComplete to moduleMap[(url, moduleType)], and return.
    if (entry.has_value() && entry->has<ModuleMap::CallbackList>()) {
        module_map.append(url, module_type, GC::create_function(GC::Heap::the(), GC::captures(on_complete), [](auto& on_complete, GC::Ptr<ModuleScript> module_script) {
            on_complete->function()(module_script);
        }));
        return;
    }

    // 7. Set moduleMap[(url, moduleType)] to « onComplete ».
    GC::RootVector<ModuleMap::CallbackFunction> callbacks;
    callbacks.append(GC::create_function(GC::Heap::the(), GC::captures(on_complete), [](auto& on_complete, GC::Ptr<ModuleScript> module_script) { on_complete->function()(module_script); }));
    module_map.set(url, module_type, move(callbacks));

    // 8. Let request be a new request whose URL is url, mode is "cors", referrer is referrer, and client is fetchClient.
    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(url);
    request->set_mode(Fetch::Infrastructure::Request::Mode::CORS);
    request->set_referrer(referrer);
    request->set_client(Fetch::Fetching::request_client(fetch_client));

    // 9. Set request's destination to the result of running the fetch destination from module type steps given destination and moduleType.
    request->set_destination(fetch_destination_from_module_type(destination, module_type.utf16_view()));

    // 10. If destination is "worker", "sharedworker", or "serviceworker", and isTopLevel is true, then set request's mode to "same-origin".
    if ((destination == Fetch::Infrastructure::Request::Destination::Worker || destination == Fetch::Infrastructure::Request::Destination::SharedWorker || destination == Fetch::Infrastructure::Request::Destination::ServiceWorker) && is_top_level == TopLevelModule::Yes)
        request->set_mode(Fetch::Infrastructure::Request::Mode::SameOrigin);

    // 11. Set request's initiator type to "script".
    request->set_initiator_type(Fetch::Infrastructure::Request::InitiatorType::Script);

    // 12. Set up the module script request given request and options.
    set_up_module_script_request(request, options);

    // INTEROP: The page's policies do not govern the fetch of a module that script of a wrapper world other than the
    //          main one imports, as they do not govern what that script compiles: its request has a copy of the page's
    //          policy container without the Content Security Policy and the integrity policies. No service worker of
    //          the page handles the fetch either.
    if (world_realm) {
        auto policy_container = settings_object.policy_container()->clone();
        policy_container->csp_list = {};
        policy_container->integrity_policy = {};
        policy_container->report_only_integrity_policy = {};
        request->set_policy_container(move(policy_container));
        request->set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::None);
    }

    // 13. If performFetch was given, run performFetch with request, isTopLevel, and with processResponseConsumeBody as defined below.
    //     Otherwise, fetch request with processResponseConsumeBody set to processResponseConsumeBody as defined below.
    //     In both cases, let processResponseConsumeBody given response response and null, failure, or a byte sequence bodyBytes be the following algorithm:
    auto process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(request, module_map, url, module_type, settings_object, options, world_realm), [](NonnullRefPtr<Fetch::Infrastructure::Request>& request, ModuleMap& module_map, URL::URL& url, Utf16String& module_type, EnvironmentSettingsObject& settings_object, ScriptFetchOptions& options, GC::Ptr<GC::Cell>& world_realm, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto internal_response = response->unsafe_response();

        // 1. If any of the following are true:
        //    - bodyBytes is null or failure; or
        //    - response's status is not an ok status,
        if (body_bytes.has<Empty>() || body_bytes.has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>() || !Fetch::Infrastructure::is_ok_status(response->status())) {
            // then:
            // 1. Let callbacks be moduleMap[(url, moduleType)].
            // 2. Remove moduleMap[(url, moduleType)].
            // 3. For each callback of callbacks: run callback given null.
            // 4. Return.
            module_map.complete_fetch(url, module_type, nullptr);
            return;
        }

        // 2. Let mimeType be the result of extracting a MIME type from response's header list.
        auto mime_type = Fetch::Infrastructure::extract_mime_type(response->header_list());

        // 3. Let moduleScript be null.
        GC::Ptr<ModuleScript> module_script;

        // 4. Let referrerPolicy be the result of parsing the `Referrer-Policy` header given response. [REFERRERPOLICY]
        // INTEROP: Other browsers also honor the header of a CORS cross-origin response, whose filtered header list
        //          hides it. The policy only applies to the fetches of this module's descendants, whose referrer is
        //          this module's own URL.
        auto referrer_policy = ReferrerPolicy::parse_a_referrer_policy_from_a_referrer_policy_header(internal_response->record());

        // 5. If referrerPolicy is not the empty string, set options's referrer policy to referrerPolicy.
        if (referrer_policy != ReferrerPolicy::ReferrerPolicy::EmptyString)
            options.referrer_policy = referrer_policy;

        //  6. If mimeType's essence is "application/wasm" and moduleType is "javascript-or-wasm", then set moduleScript
        //     to the result of creating a WebAssembly module script given bodyBytes, settingsObject, response's URL, and
        //     options.
        if (mime_type.has_value() && mime_type->essence() == "application/wasm"sv && module_type == "javascript-or-wasm"sv) {
            module_script = ModuleScript::create_a_webassembly_module_script(url.to_byte_string(), take_body_bytes_as_byte_buffer(body_bytes), settings_object, response->url().value_or({}), world_realm);
            module_script->set_fetch_options(options);
        }

        // 7. Otherwise
        else {
            // 1. Let sourceText be the result of UTF-8 decoding bodyBytes.
            auto source_text = Utf16String::from_utf8_with_replacement_character(body_bytes_view(body_bytes));

            // 2. If moduleType is "text", then set moduleScript to the result of creating a text module script given
            //    sourceText and settingsObject.
            if (module_type == "text"sv) {
                module_script = ModuleScript::create_a_text_module_script(url.to_byte_string(), source_text, settings_object, world_realm);
            }

            // 3. If mimeType is a JavaScript MIME type and moduleType is "javascript-or-wasm", then set moduleScript to
            //    the result of creating a JavaScript module script given sourceText, settingsObject, response's URL,
            //    and options.
            if (mime_type.has_value() && mime_type->is_javascript() && module_type == "javascript-or-wasm"sv) {
                auto url_string = url.to_byte_string();
                auto response_url = response->url().value_or({});
                auto module_type_string = module_type;
                auto source_filename = utf16_string_from_url_ascii(url_string.view());

                auto cache_key = compiled_script_cache_key(request, url, internal_response->status(), internal_response->header_list());
                auto compilation = ScriptCompilation::start(move(source_filename), move(source_text), ScriptCompilation::Type::Module, 0, move(cache_key));

                compile_off_thread(settings_object, move(compilation),
                    GC::create_function(GC::Heap::the(), GC::captures(url, move(url_string), move(response_url), move(module_type_string), options, settings_object, module_map, world_realm), [](URL::URL& url, ByteString& url_string, URL::URL& response_url, Utf16String& module_type_string, ScriptFetchOptions& options, EnvironmentSettingsObject& settings_object, ModuleMap& module_map, GC::Ptr<GC::Cell>& world_realm, ScriptCompilation compilation) {
                        auto module_script = ModuleScript::create_from_compilation(url_string, move(compilation), settings_object, move(response_url), world_realm);
                        module_script->set_fetch_options(options);
                        module_map.complete_fetch(url, module_type_string, module_script);
                    }));
                return;
            }

            // 4. If the MIME type essence of mimeType is "text/css" and moduleType is "css", then set moduleScript to
            //    the result of creating a CSS module script given sourceText and settingsObject.
            if (mime_type.has_value() && mime_type->essence() == "text/css"sv && module_type == "css"sv) {
                module_script = ModuleScript::create_a_css_module_script(url.to_byte_string(), source_text, settings_object, world_realm);
            }

            // 5. If mimeType is a JSON MIME type and moduleType is "json", then set moduleScript to the result of
            //    creating a JSON module script given sourceText and settingsObject.
            if (mime_type.has_value() && mime_type->is_json() && module_type == "json"sv) {
                module_script = ModuleScript::create_a_json_module_script(url.to_byte_string(), source_text, settings_object, world_realm);
            }
        }

        // 8. Let callbacks be moduleMap[(url, moduleType)].
        // 9. If moduleScript is null, then remove moduleMap[(url, moduleType)]; otherwise set
        //    moduleMap[(url, moduleType)] to moduleScript.
        // 10. For each callback of callbacks: run callback given moduleScript.
        module_map.complete_fetch(url, module_type, module_script);
    });

    if (perform_fetch != nullptr) {
        auto result = perform_fetch->function()(request, is_top_level, process_response_consume_body);
        // NB: The perform fetch hook can abort without running processResponseConsumeBody.
        if (result.is_exception())
            module_map.complete_fetch(url, module_type, nullptr);
    } else {
        Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
        fetch_algorithms_input.process_response_consume_body = process_response_consume_body;
        Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
    }
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-script-tree
void fetch_external_module_script_graph(URL::URL const& url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions const& options, OnFetchScriptComplete on_complete)
{
    auto steps = create_on_fetch_script_complete(GC::Heap::the(), GC::captures(settings_object, on_complete), [](auto& settings_object, auto& on_complete, GC::Ptr<Script> result) {
        // 1. If result is null, run onComplete given null, and abort these steps.
        if (!result) {
            on_complete->function()(nullptr);
            return;
        }

        // 2. Fetch the descendants of and link result given settingsObject, "script", and onComplete.
        auto& module_script = as<ModuleScript>(*result);
        fetch_descendants_of_and_link_a_module_script(module_script, GC::Ref { settings_object }, Fetch::Infrastructure::Request::Destination::Script, nullptr, on_complete);
    });

    // 1. Fetch a single module script given url, settingsObject, "script", options, settingsObject, "client", true, and with the following steps given result:
    fetch_single_module_script(url, GC::Ref { settings_object }, Fetch::Infrastructure::Request::Destination::Script, options, settings_object, Web::Fetch::Infrastructure::Request::Referrer::Client, {}, TopLevelModule::Yes, nullptr, steps);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-modulepreload-module-script-graph
void fetch_modulepreload_module_script_graph(URL::URL const& url, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, ScriptFetchOptions const& options, OnFetchScriptComplete on_complete)
{
    auto steps = create_on_fetch_script_complete(GC::Heap::the(), GC::captures(settings_object, destination, on_complete), [](auto& settings_object, auto& destination, auto& on_complete, GC::Ptr<Script> result) {
        // 1. Run onComplete given result.
        on_complete->function()(result);

        // 2. Assert: settingsObject's global object implements Window.
        VERIFY(as_if<HTML::Window>(settings_object.global_object_impl()));

        // 3. If result is not null, optionally fetch the descendants of and link result given settingsObject,
        //    destination, and an empty algorithm.
        if (result) {
            auto on_descendants_complete = create_on_fetch_script_complete(GC::Heap::the(), [](auto) { });
            fetch_descendants_of_and_link_a_module_script(as<ModuleScript>(*result), GC::Ref { settings_object }, destination, nullptr, on_descendants_complete);
        }
    });

    // 1. Fetch a single module script given url, settingsObject, destination, options, settingsObject, "client", true,
    //    and with the following steps given result.
    // INTEROP: A modulepreload with an as value of "style", "json", or "text" must populate the same module map
    //          entry as an import with the corresponding type attribute. The HTML algorithm does not currently pass
    //          a module request to fetch a single module script, but this behavior is covered by web-platform-tests.
    // NB: This passes the module type of a module request whose "type" attribute is the module type.
    Optional<Utf16String> module_type;
    if (destination == Fetch::Infrastructure::Request::Destination::Style)
        module_type = "css"_utf16;
    else if (destination == Fetch::Infrastructure::Request::Destination::JSON)
        module_type = "json"_utf16;
    else if (destination == Fetch::Infrastructure::Request::Destination::Text)
        module_type = "text"_utf16;
    fetch_single_module_script(url, GC::Ref { settings_object }, destination, options, settings_object, Web::Fetch::Infrastructure::Request::Referrer::Client, module_type, TopLevelModule::Yes, nullptr, steps);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-an-inline-module-script-graph
void fetch_inline_module_script_graph(ByteString const& filename, Utf16String source_text, URL::URL const& base_url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions const& options, size_t source_line_number, OnFetchScriptComplete on_complete)
{
    // 1. Let script be the result of creating a JavaScript module script using sourceText, settingsObject, baseURL, and options.
    auto script = ModuleScript::create_a_javascript_module_script(filename, move(source_text), settings_object, base_url, source_line_number, ScriptRegistry::IsInlineSource::Yes);
    script->set_fetch_options(options);

    // 2. Fetch the descendants of and link script, given settingsObject, "script", and onComplete.
    fetch_descendants_of_and_link_a_module_script(*script, GC::Ref { settings_object }, Fetch::Infrastructure::Request::Destination::Script, nullptr, on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-single-imported-module-script
void fetch_single_imported_module_script(URL::URL const& url,
    FetchClient const& fetch_client,
    Fetch::Infrastructure::Request::Destination destination,
    ScriptFetchOptions const& options,
    EnvironmentSettingsObject& settings_object,
    Fetch::Infrastructure::Request::ReferrerType referrer,
    Utf16String const& module_type,
    PerformTheFetchHook perform_fetch,
    OnFetchScriptComplete on_complete,
    GC::Ptr<GC::Cell> world_realm)
{
    // 1. Assert: moduleRequest.[[Attributes]] does not contain any Record entry such that entry.[[Key]] is not "type",
    //    because we only asked for "type" attributes in HostGetSupportedImportAttributes.
    // 2. Let moduleType be the result of running the module type from module request steps given moduleRequest.
    // NB: The Rust bindings make the assertion, and pass the module type of moduleRequest.

    // 3. If the result of running the module type allowed steps given moduleType and settingsObject is false,
    //    then run onComplete given null, and return.
    if (!module_type_allowed(settings_object, module_type)) {
        on_complete->function()(nullptr);
        return;
    }

    // 4. Fetch a single module script given url, fetchClient, destination, options, settingsObject, referrer, moduleRequest, false,
    //    and onComplete. If performFetch was given, pass it along as well.
    fetch_single_module_script(url, fetch_client, destination, options, settings_object, referrer, module_type, TopLevelModule::No, perform_fetch, on_complete, world_realm);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-the-descendants-of-and-link-a-module-script
void fetch_descendants_of_and_link_a_module_script(ModuleScript& module_script,
    FetchClient const& fetch_client,
    Fetch::Infrastructure::Request::Destination destination,
    PerformTheFetchHook perform_fetch,
    OnFetchScriptComplete on_complete)
{
    // 3. Let state be Record { [[ErrorToRethrow]]: null, [[Destination]]: destination, [[PerformFetch]]: null, [[FetchClient]]: fetchClient }.
    // NB: The Rust bindings make the [[ErrorToRethrow]] of the state.
    auto state = GC::Heap::the().allocate<FetchContext>(destination, nullptr, fetch_client);

    // 4. If performFetch was given, set state.[[PerformFetch]] to performFetch.
    state->perform_fetch = perform_fetch;

    // AD-HOC: A fetch client another process hosts has no realm here, so the callback runs in the module script's
    //         settings object.
    auto& callback_settings = fetch_client.visit(
        [](GC::Ref<EnvironmentSettingsObject> const& settings_object) -> EnvironmentSettingsObject& { return settings_object; },
        [&](NonnullRefPtr<RemoteEnvironmentSettings const> const&) -> EnvironmentSettingsObject& { return module_script.settings_object(); });

    // NB: The Rust bindings run the other steps.
    web_html_fetch_descendants_of_and_link_a_module_script(module_script, *state, callback_settings, *on_complete);
}

}
