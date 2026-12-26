/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/JsonObject.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibGC/Weak.h>
#include <LibURL/Parser.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebExtensions/ContentScripts.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>
#include <LibWebCommon/ContentSecurityPolicy/Directives/Names.h>
#include <LibWebCommon/ContentSecurityPolicy/Policy.h>

extern "C" {
bool rust_html_the_end_has_dispatched_dom_content_loaded(Web::DOM::Document const&);
// Defined in Bindings/Rust/src/bindings/world_realms.rs.
GC::Cell* web_bindings_realm_of_wrapper_world_for_window(Web::Bindings::Wrappable* window, GC::ForeignCell& wrapper_world);
// Defined in Bindings/Rust/src/bindings/wrapper_world.rs.
bool web_bindings_wrapper_world_origin_is_decided(GC::ForeignCell& wrapper_world);
void web_bindings_decide_wrapper_world_origin(GC::ForeignCell& wrapper_world, URL::FFI::FfiOrigin const*);
void web_bindings_restrict_compilation_in_wrapper_world(GC::ForeignCell& wrapper_world, bool allows_eval, bool allows_wasm);
// Defined in Bindings/Rust/src/html/running_scripts.rs.
void web_html_run_a_classic_script_for_settled_json_result(Web::HTML::ClassicScript&, bool wants_result, bool clone_result, u64 context, void (*on_settled)(u64 context, bool threw, FlatPtr string));
}

namespace Web::WebExtensions {

namespace {

// The value of run_at whose scripts ran last in a document.
enum class Ran : u8 {
    Nothing,
    DocumentStart,
    DocumentEnd,
};

struct DocumentContentScripts {
    GC::Weak<DOM::Document> document;
    Vector<ContentScriptsOfExtension> scripts;
    Ran ran { Ran::Nothing };
};

struct PendingInjection {
    u64 id { 0 };
    ContentInjection injection;
    ContentInjectionCallback callback;
};

struct DocumentInjections {
    GC::Weak<DOM::Document> document;
    Vector<PendingInjection> injections;
};

struct InsertedStyleSheet {
    String extension_uuid;
    Utf16String text;
    CSS::CascadeOrigin origin;
    u64 handle { 0 };
};

struct DocumentStyleSheets {
    GC::Weak<DOM::Document> document;
    Vector<InsertedStyleSheet> sheets;
};

enum class ScriptResult : u8 {
    Ignore,
    JSON,
    StructuredClone,
};

struct AwaitedResult {
    HTML::CrossProcessId document_id;
    ContentInjectionCallback callback;
};

}

// NB: A document whose content scripts all ran, or that goes away, has no entry. A document that is collected before
//     either leaves a dead one, which the next document with content scripts removes.
static HashMap<HTML::CrossProcessId, DocumentContentScripts>& documents()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, DocumentContentScripts>> documents;
    return *documents;
}

// The style sheets that extensions put in each document, which only the extension that put one in takes out. A document
// that is collected leaves a dead entry, which the next style sheet that an extension puts in removes.
static HashMap<HTML::CrossProcessId, DocumentStyleSheets>& inserted_style_sheets()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, DocumentStyleSheets>> sheets;
    return *sheets;
}

// The injections whose time did not come yet, of each document.
static HashMap<HTML::CrossProcessId, DocumentInjections>& pending_injections()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, DocumentInjections>> injections;
    return *injections;
}

// The injections that wait for the promise that their last script gave to settle, by serial. Those of a document that
// stops being active end then, so that a promise that never settles keeps nothing alive after its document.
static HashMap<u64, AwaitedResult>& awaited_results()
{
    static NeverDestroyed<HashMap<u64, AwaitedResult>> results;
    return *results;
}

void document_has_content_scripts(DOM::Document& document, Vector<ContentScriptsOfExtension> scripts)
{
    if (scripts.is_empty())
        return;
    for (auto const& extension_scripts : scripts)
        load_reached_document(document, extension_scripts.extension_uuid, extension_scripts.extension_load_serial);
    documents().remove_all_matching([](auto const&, auto const& entry) { return !entry.document; });
    documents().set(document.id(), { document, move(scripts), Ran::Nothing });
}

// The realm that the document's Window has in the world of the user script with the number of its registration.
// NB: Each user script has a world of its own, so that it shares no object with the content scripts of its extension,
//     which have the API of the extension, or with another user script.
static GC::Cell& user_script_realm(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial, u64 user_script_number)
{
    auto world_name = Utf16String::formatted("{}/{}/user/{}", extension_uuid, extension_load_serial, user_script_number);
    auto& world = Bindings::extension_world(world_name);
    return *web_bindings_realm_of_wrapper_world_for_window(document.window().ptr(), world);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Content_scripts#xhr_and_fetch
// In Manifest V2, the requests of content scripts to the files of their extension have the extension's origin, and the
// Hub lets them load every file of it. In Manifest V3, they have the page's origin, as the page's own requests do.
// NB: The world of a load of an extension has the same bootstrap data in every document, so it decides once.
static Optional<URL::Origin> origin_of_extension_world(String const& api_bootstrap_json)
{
    auto bootstrap = JsonValue::from_string(api_bootstrap_json);
    if (bootstrap.is_error() || !bootstrap.value().is_object())
        return {};
    auto const& object = bootstrap.value().as_object();
    auto manifest = object.get_object("manifest"sv);
    if (!manifest.has_value() || manifest->get_integer<u64>("manifest_version"sv) != 2u)
        return {};
    auto base_url = object.get_string("baseURL"sv).map([](auto const& url) { return URL::Parser::basic_parse(url); });
    if (!base_url.has_value() || !base_url->has_value())
        return {};
    return (*base_url)->origin();
}

// https://w3c.github.io/webappsec-csp/#can-compile-strings
// https://w3c.github.io/webappsec-csp/#can-compile-wasm-bytes
static void apply_user_script_policy(GC::ForeignCell& world, String const& csp)
{
    using namespace ContentSecurityPolicy;
    auto allows_eval = true;
    auto allows_wasm = true;
    for (auto text : csp.bytes_as_string_view().split_view(',')) {
        auto policy = Policy::parse_a_serialized_csp(text.to_byte_string(), Policy::Source::Header, Policy::Disposition::Enforce);
        auto* directive = policy->get_directive_by_name(Directives::Names::ScriptSrc.view());
        if (!directive)
            directive = policy->get_directive_by_name(Directives::Names::DefaultSrc.view());
        if (!directive)
            continue;
        auto includes = [&](Utf16View source) {
            return any_of(directive->value(), [&](auto const& value) { return value.equals_ignoring_ascii_case(source); });
        };
        auto eval = includes(u"'unsafe-eval'"sv);
        allows_eval &= eval;
        allows_wasm &= eval || includes(u"'wasm-unsafe-eval'"sv);
    }
    web_bindings_restrict_compilation_in_wrapper_world(world, allows_eval, allows_wasm);
}

// Makes the script of the extension with the file, to run in the extension's wrapper world of the document, in the
// page's own world, or in the world of a user script, or nothing if the document is no longer fully active.
static GC::Ptr<HTML::ClassicScript> create_script(DOM::Document& document, String const& extension_uuid, u64 extension_load_serial, String const& api_bootstrap_json, ContentScriptFile const& file)
{
    auto window = document.window();
    if (!window || !document.is_fully_active())
        return {};
    auto& settings = document.relevant_settings_object();
    // INTEROP: The base URL of a content script is the URL of its own file, or the extension's for code, so that what
    //          it imports resolves against the extension's URL. The URLs that it parses, as for fetch(), still resolve
    //          against the document's.
    auto base_url = URL::Parser::basic_parse(file.url).value_or(settings.api_base_url());
    if (file.world == ContentScriptWorld::Main) {
        // NB: A script in the page's world gets nothing of the extension, so the page, which can see and change all
        //     that it does, gains nothing from it. Those of a load that was replaced do not run.
        if (!content_script_load_is_current(document, extension_uuid, extension_load_serial))
            return {};
        return HTML::ClassicScript::create(file.url.to_byte_string(), Utf16String::from_utf8(file.source), settings, move(base_url), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No);
    }
    if (file.world == ContentScriptWorld::UserScript) {
        if (!content_script_load_is_current(document, extension_uuid, extension_load_serial))
            return {};
        auto& world_realm = user_script_realm(document, extension_uuid, extension_load_serial, file.user_script_number);
        return HTML::ClassicScript::create(file.url.to_byte_string(), Utf16String::from_utf8(file.source), settings, move(base_url), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No, &world_realm);
    }
    // NB: Each load of the extension has a world of its own, so that the scripts of a load that was replaced share no
    //     object with those of the load that replaced it.
    auto is_user_script_world = extension_uuid.bytes_as_string_view().starts_with("user-script:"sv);
    auto world_name = is_user_script_world
        ? Utf16String::formatted("{}/{}/{}", extension_uuid, extension_load_serial, api_bootstrap_json)
        : Utf16String::formatted("{}/{}", extension_uuid, extension_load_serial);
    auto& world = Bindings::extension_world(world_name);
    if (!web_bindings_wrapper_world_origin_is_decided(world)) {
        if (auto origin = origin_of_extension_world(api_bootstrap_json); origin.has_value()) {
            URL::RustIntegration::lend_origin_to_ffi(*origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
                web_bindings_decide_wrapper_world_origin(world, &ffi_origin);
            });
        } else {
            web_bindings_decide_wrapper_world_origin(world, nullptr);
        }
        if (is_user_script_world) {
            auto bootstrap = MUST(JsonValue::from_string(api_bootstrap_json));
            auto config = bootstrap.as_object().get_object("userScriptWorld"sv);
            apply_user_script_policy(world, config->get_string("csp"sv).value_or("script-src 'self'"_string));
        }
    }
    auto* world_realm = web_bindings_realm_of_wrapper_world_for_window(window.ptr(), world);
    // NB: The scripts of the extension get their API before the first of them runs. Those of a load that was replaced
    //     in the document do not run.
    if (!create_content_script_context(document, extension_uuid, extension_load_serial, api_bootstrap_json, *world_realm))
        return {};
    // NB: All code that is not of a file has the URL of the extension, so the cache could only keep one such script.
    if (base_url.serialize_path() == "/"sv)
        return HTML::ClassicScript::create(file.url.to_byte_string(), Utf16String::from_utf8(file.source), settings, move(base_url), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No, world_realm);
    // OPTIMIZATION: The files of an extension run in every document that they match, so they are compiled once.
    return HTML::ClassicScript::create_cached(file.url.to_byte_string(), Utf16String::from_utf8(file.source), settings, move(base_url), Utf16String::formatted("extension {}", extension_uuid), *world_realm);
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/user_scripts
// Runs the API script of the user scripts of the extension once in the document, as a content script of the extension,
// and lets it see the user script whose first file this is with userScripts.onBeforeScript. Returns whether the user
// script may still run.
static bool prepare_user_script(DOM::Document& document, ContentScriptsOfExtension const& scripts, ContentScriptFile const& file)
{
    if (!scripts.user_script_api_script.has_value())
        return true;
    // NB: The API script runs once in the document, so it is only compiled for its first turn.
    if (!user_script_api_script_ran(document, scripts.extension_uuid)) {
        auto api_script = create_script(document, scripts.extension_uuid, scripts.extension_load_serial, scripts.api_bootstrap_json, *scripts.user_script_api_script);
        if (!api_script)
            return false;
        if (take_user_script_api_script_turn(document, scripts.extension_uuid)) {
            (void)api_script->run();
            // NB: The API script may have made the document inactive.
            if (!document.is_fully_active())
                return false;
        }
    }
    // NB: A load that another one replaced in the document meanwhile hands its user script to no handler.
    if (!content_script_load_is_current(document, scripts.extension_uuid, scripts.extension_load_serial))
        return false;
    fire_before_user_script(document, scripts.extension_uuid, user_script_realm(document, scripts.extension_uuid, scripts.extension_load_serial, file.user_script_number), file.user_script_metadata_json);
    return document.is_fully_active();
}

static void run_scripts(DOM::Document& document, ContentScriptsOfExtension const& scripts, Vector<ContentScriptFile> const& files)
{
    u64 user_script_number = 0;
    for (auto const& file : files) {
        // NB: The files of a user script come one after another.
        if (file.world == ContentScriptWorld::UserScript && file.user_script_number != user_script_number) {
            user_script_number = file.user_script_number;
            if (!prepare_user_script(document, scripts, file))
                return;
        }
        // NB: A script before this one may have made the document inactive.
        auto script = create_script(document, scripts.extension_uuid, scripts.extension_load_serial, scripts.api_bootstrap_json, file);
        if (!script)
            return;
        (void)script->run();
    }
}

static CSS::CascadeOrigin cascade_origin_of(ContentInjection const& injection)
{
    return injection.is_user_style_sheet ? CSS::CascadeOrigin::User : CSS::CascadeOrigin::Author;
}

// Runs the script of the document, and calls the callback once with the message of what it threw, or else with what its
// result settled to as JSON if it wants the result, unless the document stops being active before.
static void run_script_for_settled_result(DOM::Document& document, HTML::ClassicScript& script, ScriptResult format, ContentInjectionCallback callback)
{
    static u64 next_serial = 1;
    auto serial = next_serial++;
    awaited_results().set(serial, { document.id(), move(callback) });
    web_html_run_a_classic_script_for_settled_json_result(script, format != ScriptResult::Ignore, format == ScriptResult::StructuredClone, serial, [](u64 serial, bool threw, FlatPtr string) {
        auto result = Utf16String::adopt_raw(string).to_utf8();
        if (auto awaited = awaited_results().take(serial); awaited.has_value())
            awaited->callback(threw ? ContentInjectionOutcome::Threw : ContentInjectionOutcome::Done, move(result));
    });
}

static void inject_now(DOM::Document& document, ContentInjection const& injection, ContentInjectionCallback callback)
{
    switch (injection.kind) {
    case ContentInjectionKind::Script: {
        // The scripts run in order. Only the last result crosses back to the extension, either as JSON or as
        // a JSON string containing a structured clone. A script that throws keeps the others from running.
        for (size_t index = 0; index < injection.files.size(); ++index) {
            auto script = create_script(document, injection.extension_uuid, injection.extension_load_serial, injection.api_bootstrap_json, injection.files[index]);
            if (!script)
                break;
            if (index + 1 == injection.files.size()) {
                auto format = injection.clone_result ? ScriptResult::StructuredClone : ScriptResult::JSON;
                run_script_for_settled_result(document, *script, format, move(callback));
                return;
            }
            auto outcome = ContentInjectionOutcome::Done;
            Optional<String> message;
            run_script_for_settled_result(document, *script, ScriptResult::Ignore, [&](ContentInjectionOutcome script_outcome, Optional<String> script_message) {
                outcome = script_outcome;
                message = move(script_message);
            });
            if (outcome != ContentInjectionOutcome::Done) {
                callback(outcome, move(message));
                return;
            }
        }
        callback(ContentInjectionOutcome::Done, {});
        return;
    }
    case ContentInjectionKind::InsertStyleSheet: {
        auto origin = cascade_origin_of(injection);
        auto& sheets = inserted_style_sheets();
        sheets.remove_all_matching([](auto const&, auto const& entry) { return !entry.document; });
        auto& entry = sheets.ensure(document.id(), [&] { return DocumentStyleSheets { document, {} }; });
        for (auto const& file : injection.files) {
            auto text = Utf16String::from_utf8(file.source);
            auto handle = document.style_scope().add_injected_style_sheet(text, origin);
            entry.sheets.append({ injection.extension_uuid, move(text), origin, handle });
        }
        callback(ContentInjectionOutcome::Done, {});
        return;
    }
    case ContentInjectionKind::RemoveStyleSheet: {
        auto origin = cascade_origin_of(injection);
        if (auto entry = inserted_style_sheets().find(document.id()); entry != inserted_style_sheets().end() && entry->value.document == &document) {
            for (auto const& file : injection.files) {
                auto text = Utf16String::from_utf8(file.source);
                entry->value.sheets.remove_all_matching([&](auto const& sheet) {
                    if (sheet.extension_uuid != injection.extension_uuid || sheet.origin != origin || sheet.text != text)
                        return false;
                    (void)document.style_scope().remove_injected_style_sheet(sheet.handle);
                    return true;
                });
            }
            if (entry->value.sheets.is_empty())
                inserted_style_sheets().remove(entry);
        }
        callback(ContentInjectionOutcome::Done, {});
        return;
    }
    }
    VERIFY_NOT_REACHED();
}

enum class AtIdle : u8 {
    No,
    Yes,
};

static bool time_came(DOM::Document const& document, ContentInjectionTime time, AtIdle at_idle = AtIdle::No)
{
    switch (time) {
    // INTEROP: A script that runs at document_start in a document whose parser has yet to start, as one whose parser
    //          start is held, waits for its document element, as content scripts do, so that it can add elements to
    //          the document, as in other browsers.
    case ContentInjectionTime::DocumentStart:
        return document.ready_to_run_scripts() || document.document_element() || document.readiness() != HTML::DocumentReadyState::Loading;
    case ContentInjectionTime::DocumentEnd:
        return document.readiness() != HTML::DocumentReadyState::Loading;
    case ContentInjectionTime::DocumentIdle:
        return document.readiness() == HTML::DocumentReadyState::Complete
            || (at_idle == AtIdle::Yes && document.readiness() == HTML::DocumentReadyState::Interactive
                && rust_html_the_end_has_dispatched_dom_content_loaded(document));
    }
    VERIFY_NOT_REACHED();
}

void inject_content(DOM::Document& document, u64 injection_id, ContentInjection injection, ContentInjectionCallback callback)
{
    // NB: The injections of a document that went away or became inactive before their time came do nothing.
    Vector<PendingInjection> abandoned;
    pending_injections().remove_all_matching([&](auto const&, auto& entry) {
        if (entry.document && entry.document->is_fully_active())
            return false;
        abandoned.extend(move(entry.injections));
        return true;
    });
    for (auto const& pending : abandoned)
        pending.callback(ContentInjectionOutcome::DocumentWentAway, {});

    if (!document.is_fully_active()) {
        callback(ContentInjectionOutcome::DocumentWentAway, {});
        return;
    }
    load_reached_document(document, injection.extension_uuid, injection.extension_load_serial);
    if (time_came(document, injection.run_at)) {
        inject_now(document, injection, move(callback));
        return;
    }
    auto& entry = pending_injections().ensure(document.id(), [&] { return DocumentInjections { document, {} }; });
    entry.injections.append({ injection_id, move(injection), move(callback) });
    if (entry.injections.size() == 1 && rust_html_the_end_has_dispatched_dom_content_loaded(document))
        queue_idle_content_scripts(document);
}

void cancel_declared_content_scripts(u64 extension_load_serial)
{
    documents().remove_all_matching([&](auto const&, auto& entry) {
        entry.scripts.remove_all_matching([&](auto const& scripts) {
            return scripts.extension_load_serial == extension_load_serial;
        });
        return entry.scripts.is_empty();
    });
}

void cancel_injection(u64 injection_id)
{
    pending_injections().remove_all_matching([&](auto const&, auto& entry) {
        entry.injections.remove_all_matching([&](auto const& pending) { return pending.id == injection_id; });
        return entry.injections.is_empty();
    });
}

void document_stopped_being_active(DOM::Document& document)
{
    if (!document.optional_id().has_value())
        return;
    // NB: Destroying a document aborts its parser, which changes its readiness, and no content script may run then.
    if (auto entry = documents().find(document.id()); entry != documents().end() && entry->value.document.ptr().ptr() == &document)
        documents().remove(entry);
    if (!awaited_results().is_empty()) {
        Vector<ContentInjectionCallback> ended;
        awaited_results().remove_all_matching([&](auto const&, auto& awaited) {
            if (awaited.document_id != document.id())
                return false;
            ended.append(move(awaited.callback));
            return true;
        });
        for (auto const& callback : ended)
            callback(ContentInjectionOutcome::DocumentWentAway, {});
    }
    if (pending_injections().is_empty())
        return;
    auto entry = pending_injections().find(document.id());
    if (entry == pending_injections().end() || entry->value.document.ptr().ptr() != &document)
        return;
    auto injections = move(entry->value.injections);
    pending_injections().remove(entry);
    for (auto const& pending : injections)
        pending.callback(ContentInjectionOutcome::DocumentWentAway, {});
}

static void run_injections_whose_time_came(DOM::Document& document, AtIdle at_idle)
{
    // NB: An injection can change the readiness of the document, or make it go away, so each round looks the document
    //     up again, and takes the injection that it does out of the entry first.
    while (true) {
        auto entry = pending_injections().find(document.id());
        if (entry == pending_injections().end() || entry->value.document.ptr().ptr() != &document || !document.is_fully_active())
            return;
        auto& injections = entry->value.injections;
        auto index = injections.find_first_index_if([&](auto const& pending) { return time_came(document, pending.injection.run_at, at_idle); });
        if (!index.has_value())
            return;
        auto pending = injections.take(*index);
        if (injections.is_empty())
            pending_injections().remove(entry);
        inject_now(document, pending.injection, move(pending.callback));
    }
}

static void run_declared_content_scripts_whose_time_came(DOM::Document& document, AtIdle at_idle)
{
    if (documents().is_empty())
        return;

    // NB: A script can change the readiness of the document as it runs, as window.stop() does. The scripts of the next
    //     run_at then wait for the other scripts of this one, which the loop below runs first.
    static NeverDestroyed<HashTable<HTML::CrossProcessId>> documents_running_scripts;
    if (documents_running_scripts->set(document.id()) != HashSetResult::InsertedNewEntry)
        return;
    ScopeGuard stop_running_scripts = [id = document.id()] { documents_running_scripts->remove(id); };

    // NB: The scripts that run can change the readiness of the document, or make it go away, so each round looks the
    //     document up again, and takes the files that it runs out of the entry first.
    while (true) {
        auto entry = documents().find(document.id());
        if (entry == documents().end() || entry->value.document.ptr().ptr() != &document || !document.is_fully_active())
            return;

        auto& state = entry->value;
        auto ran = state.ran;
        // NB: The document_start scripts wait for the document's history entry, with which its navigation API entries
        //     are set up, so that they can use the History and Navigation APIs.
        if (ran == Ran::Nothing && !document.latest_entry())
            return;
        // INTEROP: The scripts that run at document_start wait for the document element of a document that is still
        //          loading, so that they see what comes before it, as the doctype that decides the mode of the
        //          document, as in other browsers.
        if (ran == Ran::Nothing && document.readiness() == HTML::DocumentReadyState::Loading && !document.document_element())
            return;
        if (ran == Ran::DocumentStart && document.readiness() == HTML::DocumentReadyState::Loading)
            return;
        if (ran == Ran::DocumentEnd && !time_came(document, ContentInjectionTime::DocumentIdle, at_idle))
            return;

        Vector<ContentScriptsOfExtension> to_run;
        for (auto& scripts : state.scripts) {
            auto take_if = [](bool condition, Vector<ContentScriptFile>& files) {
                return condition ? move(files) : Vector<ContentScriptFile> {};
            };
            to_run.append({
                .extension_uuid = scripts.extension_uuid,
                .extension_load_serial = scripts.extension_load_serial,
                .api_bootstrap_json = scripts.api_bootstrap_json,
                .style_sheets = take_if(ran == Ran::Nothing, scripts.style_sheets),
                .user_style_sheets = take_if(ran == Ran::Nothing, scripts.user_style_sheets),
                .document_start_scripts = take_if(ran == Ran::Nothing, scripts.document_start_scripts),
                .document_end_scripts = take_if(ran == Ran::DocumentStart, scripts.document_end_scripts),
                .document_idle_scripts = take_if(ran == Ran::DocumentEnd, scripts.document_idle_scripts),
                .user_script_api_script = scripts.user_script_api_script,
            });
        }
        if (ran == Ran::DocumentEnd)
            documents().remove(entry);
        else
            state.ran = ran == Ran::Nothing ? Ran::DocumentStart : Ran::DocumentEnd;

        for (auto const& files : to_run) {
            // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/manifest.json/content_scripts
            // INTEROP: The style sheets of content scripts are author style sheets, as in other browsers.
            for (auto const& style_sheet : files.style_sheets)
                document.style_scope().add_injected_style_sheet(Utf16String::from_utf8(style_sheet.source), CSS::CascadeOrigin::Author);
            for (auto const& style_sheet : files.user_style_sheets)
                document.style_scope().add_injected_style_sheet(Utf16String::from_utf8(style_sheet.source), CSS::CascadeOrigin::User);
            run_scripts(document, files, files.document_start_scripts);
            run_scripts(document, files, files.document_end_scripts);
            run_scripts(document, files, files.document_idle_scripts);
        }
    }
}

void queue_idle_content_scripts(DOM::Document& document)
{
    if (!document.optional_id().has_value() || !document.is_fully_active())
        return;
    if (!pending_injections().contains(document.id())) {
        auto entry = documents().find(document.id());
        if (entry == documents().end() || !any_of(entry->value.scripts, [](auto const& scripts) { return !scripts.document_idle_scripts.is_empty(); }))
            return;
    }
    HTML::queue_global_task(HTML::Task::Source::IdleTask, HTML::relevant_settings_object(document), GC::create_function(GC::Heap::the(), GC::captures(document, document.parser_generation()), [](DOM::Document& document, u64 generation) {
        if (document.parser_generation() != generation)
            return;
        run_declared_content_scripts_whose_time_came(document, AtIdle::Yes);
        run_injections_whose_time_came(document, AtIdle::Yes);
    }),
        HTML::Task::Priority::Idle);
}

void run_content_scripts_whose_time_came(DOM::Document& document)
{
    // NB: A document of no browsing context, as one that DOMParser or an SVG image makes, has no ID, and gets no content
    //     scripts.
    if (!document.optional_id().has_value())
        return;
    run_declared_content_scripts_whose_time_came(document, AtIdle::No);
    if (!pending_injections().is_empty())
        run_injections_whose_time_came(document, AtIdle::No);
}

}
