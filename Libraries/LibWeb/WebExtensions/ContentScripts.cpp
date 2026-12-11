/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Weak.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebExtensions/ContentScripts.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>

extern "C" {
// Defined in Bindings/Rust/src/bindings/world_realms.rs.
GC::Cell* web_bindings_realm_of_wrapper_world_for_window(Web::Bindings::Wrappable* window, Web::Bindings::WrapperWorld* wrapper_world);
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

}

// NB: A document whose content scripts all ran, or that goes away, has no entry. A document that is collected before
//     either leaves a dead one, which the next document with content scripts removes.
static HashMap<HTML::CrossProcessId, DocumentContentScripts>& documents()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, DocumentContentScripts>> documents;
    return *documents;
}

void document_has_content_scripts(DOM::Document& document, Vector<ContentScriptsOfExtension> scripts)
{
    if (scripts.is_empty())
        return;
    documents().remove_all_matching([](auto const&, auto const& entry) { return !entry.document; });
    documents().set(document.id(), { document, move(scripts), Ran::Nothing });
}

static void run_scripts(DOM::Document& document, ContentScriptsOfExtension const& scripts, Vector<ContentScriptFile> const& files)
{
    auto& world = HTML::relevant_agent(document).extension_world(Utf16String::from_utf8(scripts.extension_uuid));
    for (auto const& file : files) {
        // NB: A script before this one may have made the document inactive.
        auto window = document.window();
        if (!window || !document.is_fully_active())
            return;
        auto* world_realm = web_bindings_realm_of_wrapper_world_for_window(window.ptr(), &world);
        // NB: The scripts of the extension get their API before the first of them runs.
        create_content_script_context(document, scripts.extension_uuid, scripts.api_bootstrap_json, *world_realm);
        auto& settings = document.relevant_settings_object();
        auto script = HTML::ClassicScript::create(file.url.to_byte_string(), Utf16String::from_utf8(file.source), settings, settings.api_base_url(), 1, HTML::ClassicScript::MutedErrors::No, HTML::ScriptRegistry::IsInlineSource::No, world_realm);
        (void)script->run();
    }
}

void document_stopped_being_active(DOM::Document& document)
{
    if (!document.optional_id().has_value())
        return;
    // NB: Destroying a document aborts its parser, which changes its readiness, and no content script may run then.
    if (auto entry = documents().find(document.id()); entry != documents().end() && entry->value.document.ptr().ptr() == &document)
        documents().remove(entry);
}

void run_content_scripts_whose_time_came(DOM::Document& document)
{
    // NB: A document of no browsing context, as one that DOMParser or an SVG image makes, has no ID, and gets no content
    //     scripts.
    if (!document.optional_id().has_value())
        return;
    if (documents().is_empty())
        return;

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
        if (ran == Ran::DocumentStart && document.readiness() == HTML::DocumentReadyState::Loading)
            return;
        if (ran == Ran::DocumentEnd && document.readiness() != HTML::DocumentReadyState::Complete)
            return;

        Vector<ContentScriptsOfExtension> to_run;
        for (auto& scripts : state.scripts) {
            ContentScriptsOfExtension files;
            files.extension_uuid = scripts.extension_uuid;
            files.api_bootstrap_json = scripts.api_bootstrap_json;
            if (ran == Ran::Nothing) {
                files.style_sheets = move(scripts.style_sheets);
                files.document_start_scripts = move(scripts.document_start_scripts);
            } else if (ran == Ran::DocumentStart) {
                files.document_end_scripts = move(scripts.document_end_scripts);
            } else {
                files.document_idle_scripts = move(scripts.document_idle_scripts);
            }
            to_run.append(move(files));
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
            run_scripts(document, files, files.document_start_scripts);
            run_scripts(document, files, files.document_end_scripts);
            run_scripts(document, files, files.document_idle_scripts);
        }
    }
}

}
