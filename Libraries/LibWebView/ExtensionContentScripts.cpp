/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashTable.h>
#include <AK/JsonValue.h>
#include <AK/NeverDestroyed.h>
#include <AK/QuickSort.h>
#include <AK/StringBuilder.h>
#include <LibIPC/ReplyScope.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/WebExtensions/DocumentId.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalTraversable.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionContentScripts.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/NavigationLoader.h>
#include <LibWebView/ViewImplementation.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionContentScripts {

// NB: An about:blank or about:srcdoc frame inherits its origin from its parent, if the origin is the same, and a parent
//     that is such a frame itself inherited it from its own parent.
// FIXME: Match a top-level about:blank document against the URL of the document that it inherits its origin from.
Optional<URL::URL> principal_url_of(CanonicalNavigable const& navigable, URL::Origin const& origin)
{
    if (origin.is_opaque())
        return {};
    for (auto const* ancestor = navigable.parent(); ancestor && ancestor->active_document().origin().is_same_origin(origin); ancestor = ancestor->parent()) {
        auto url = ancestor->active_document_url();
        if (url.scheme() != "about"sv)
            return url;
    }
    return {};
}

// Whether the extension may put anything into the document that the page hosts. Nothing goes into the documents of
// private sessions, unless the extension runs in them, or into an error page or the PDF viewer, which are the browser's
// own.
static bool may_put_content_into(Extension const& extension, WebContentPage const& page, CanonicalDocument const& document)
{
    return extension.may_run_in(page.client().is_private()) && !document.is_the_browsers_own();
}

static String fallback_origin(NavigationLoader const& loader, Web::HTML::DocumentInitialization const& document)
{
    auto const& url = document.creation_url;
    if (url.scheme() == "blob"sv)
        return loader.result().blob_content_script_origin;
    auto is_blank = Web::HTML::url_matches_about_blank(url) || Web::HTML::url_matches_about_srcdoc(url);
    if (url.scheme() == "data"sv || (document.origin.is_opaque() && is_blank)) {
        auto const& creator = loader.creator_origin();
        if (creator.has_value())
            return creator->is_opaque() ? loader.creator_content_script_precursor() : creator->serialize();
        return {};
    }
    if (is_blank)
        return document.origin.serialize();
    return {};
}

void add_to_population(WebContentPage& page, NavigationLoader const& loader, CanonicalDocument* populated_document, Web::HTML::NavigationPopulation& population)
{
    if (!population.document.has_value() || !populated_document || populated_document->id() != population.document->initialization.document_id)
        return;
    auto& document = *population.document;
    if (populated_document->is_the_browsers_own())
        return;
    auto& initialization = document.initialization;
    auto fallback_url = fallback_origin(loader, initialization);
    if (initialization.origin.is_opaque()) {
        auto const& url = initialization.creation_url;
        if (has_flag(initialization.sandboxing_flags, Web::HTML::SandboxingFlagSet::SandboxedOrigin) && url.scheme().is_one_of("http"sv, "https"sv))
            populated_document->set_content_script_precursor(url.origin().serialize());
        else
            populated_document->set_content_script_precursor(fallback_url);
    }

    auto const& extensions = Application::extension_registry().extensions();
    if (extensions.is_empty())
        return;
    auto navigable = page.traversable().find(population.navigable_id);
    if (!navigable.has_value())
        return;

    auto principal_url = principal_url_of(*navigable, initialization.origin);
    if (!navigable->parent() && Web::HTML::url_matches_about_blank(initialization.creation_url)
        && !initialization.origin.is_opaque() && loader.creator_origin() == initialization.origin)
        principal_url = URL::Parser::basic_parse(initialization.origin.serialize());
    HashTable<u64> extensions_with_content_scripts;
    for (auto const& extension : extensions) {
        if (!may_put_content_into(*extension, page, *populated_document))
            continue;
        if (auto scripts = extension->content_scripts_of_document(initialization.creation_url, principal_url, fallback_url, !navigable->parent(), page.client().is_private()); scripts.has_value()) {
            initialization.content_scripts.append(scripts.release_value());
            extensions_with_content_scripts.set(extension->load_serial());
        }
        bool messaging = false;
        if (auto scripts = extension->user_scripts_of_document(initialization.creation_url, !navigable->parent(), messaging); scripts.has_value()) {
            initialization.content_scripts.append(scripts.release_value());
            if (messaging)
                extensions_with_content_scripts.set(extension->user_script_serial());
        }
    }
    populated_document->did_get_content_scripts(move(extensions_with_content_scripts));
}

// The documents that extensions put scripts into, with the load serials of those extensions. A document that went away
// stays until the next injection.
static HashMap<Web::HTML::CrossProcessId, HashTable<u64>>& injected_documents()
{
    static NeverDestroyed<HashMap<Web::HTML::CrossProcessId, HashTable<u64>>> documents;
    return *documents;
}

static void cancel_injections_of(Extension const&);

void extension_did_unload(Extension const& extension)
{
    cancel_injections_of(extension);
    injected_documents().remove_all_matching([&](auto const&, auto& load_serials) {
        load_serials.remove(extension.load_serial());
        return load_serials.is_empty();
    });
}

// NB: The document has the content scripts that matched as it was created, so those decide, and not the URLs that the
//     document or its parent have now.
bool run_in(Extension const& extension, WebContentPage const& page, CanonicalNavigable const& navigable)
{
    return run_in(extension, page, navigable, navigable.active_document());
}

bool run_in(Extension const& extension, WebContentPage const& page, CanonicalNavigable const& navigable, CanonicalDocument const& document)
{
    if (!may_put_content_into(extension, page, document))
        return false;
    if (auto injected = injected_documents().get(document.id()); injected.has_value() && injected->contains(extension.load_serial()))
        return true;
    // NB: The document got the content scripts of the extensions that had loaded then. An extension that loaded again
    //     since, with the same UUID, gave it none of its own.
    if (document.extension_load_serial() < extension.load_serial())
        return false;
    if (auto const& extensions_with_content_scripts = document.extensions_with_content_scripts(); extensions_with_content_scripts.has_value())
        return extensions_with_content_scripts->contains(extension.load_serial());
    // NB: Content scripts registered as the extension runs may have been registered after the document was created,
    //     so only those of the manifest count here.
    return extension.content_scripts_run_in_document(document.creation_url(), principal_url_of(navigable, document.origin()), !navigable.parent());
}

bool user_scripts_run_in(Extension const& extension, WebContentPage const& page, CanonicalDocument const& document)
{
    auto const& scripts = document.extensions_with_content_scripts();
    return extension.user_script_serial() && scripts.has_value() && scripts->contains(extension.user_script_serial())
        && may_put_content_into(extension, page, document);
}

// Calls the callback for each navigable with an active document that a page hosts.
static void for_each_hosted_navigable(Function<void(WebContentPage&, CanonicalNavigable const&)> const& callback)
{
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (!client.is_open())
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            // NB: A page that is not open never answers, and one that closed has no traversable.
            if (!page.is_open() || !page.has_traversable())
                return IterationDecision::Continue;
            page.for_each_navigable_with_a_hosted_active_document([&](CanonicalNavigable const& navigable) {
                callback(page, navigable);
                return IterationDecision::Continue;
            });
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
}

void for_each_document(Extension const& extension, Function<void(WebContentPage&, CanonicalNavigable const&)> const& callback)
{
    for_each_hosted_navigable([&](WebContentPage& page, CanonicalNavigable const& navigable) {
        if (run_in(extension, page, navigable))
            callback(page, navigable);
    });
}

void for_each_message_target(Extension const& extension, Web::HTML::CrossProcessId sender_document_id, CanonicalTraversable const& traversable, ExtensionTabsAction const& action, Function<void(WebContentPage&, Web::HTML::CrossProcessId, Optional<String>)> const& callback)
{
    for_each_hosted_navigable([&](WebContentPage& page, CanonicalNavigable const& navigable) {
        if (&page.traversable() != &traversable)
            return;
        if (action.frame_id.has_value() && navigable.extension_frame_id() != *action.frame_id)
            return;
        auto document_id = navigable.active_document().id();
        if (!action.document_ids.is_empty() && !action.document_ids.contains_slow(document_id))
            return;
        if (run_in(extension, page, navigable))
            callback(page, document_id, extension.uuid());
        if (user_scripts_run_in(extension, page, navigable.active_document()))
            callback(page, document_id, extension.user_script_context_id());
        if (document_id != sender_document_id && extension.may_run_in(page.client().is_private()) && page.client().hosted_extension().ptr() == &extension && navigable.active_document().extension_uuid() == extension.uuid())
            callback(page, document_id, {});
    });
}

namespace {

// A request of tabs.executeScript(), scripting.executeScript() and the like, which waits for the documents it went to.
struct PendingInjection {
    AK_ALLOC_WITH_KMALLOC;

    ExtensionAPIReply reply;
    // The load of the extension that asked.
    u64 extension_load_serial { 0 };
    bool is_script { false };
    bool is_insertion_of_style_sheet { false };
    bool is_of_scripting_api { false };
    HashMap<Web::HTML::CrossProcessId, RefPtr<WebContentPage>> awaited_documents;
    IPC::ReplyScope requests;
    // What the scripts did in each document, in the order of the frames: the JSON of their result, or the message of
    // what they threw. A document that went away before its time came has neither.
    struct Result {
        u64 frame_id { 0 };
        Web::HTML::CrossProcessId document_id;
        Optional<String> json;
        Optional<String> error;
    };
    Vector<Result> results;
    // The message of what the scripts threw first.
    Optional<String> first_error;
    // The length of the JSON of the results that the Hub holds, in bytes.
    size_t results_length { 0 };
    // Whether a document did the injection, rather than go away before it.
    bool was_done { false };
};

}

static Vector<NonnullOwnPtr<PendingInjection>>& pending_injections()
{
    static NeverDestroyed<Vector<NonnullOwnPtr<PendingInjection>>> injections;
    return *injections;
}

static void answer(PendingInjection const& injection)
{
    // NB: A throw rejects a call of the tabs API, and is the result of its frame for the scripting API.
    if (injection.first_error.has_value() && !injection.is_of_scripting_api) {
        injection.reply(injection.first_error, {});
        return;
    }
    // NB: A style sheet that no document took in is not there to be taken out, so its insertion fails.
    if (injection.is_insertion_of_style_sheet && !injection.was_done && !injection.is_of_scripting_api) {
        injection.reply("The tab has no document"_string, {});
        return;
    }
    if (!injection.is_script) {
        injection.reply({}, {});
        return;
    }
    StringBuilder builder;
    builder.append('[');
    bool first = true;
    for (auto const& result : injection.results) {
        if (!result.json.has_value() && !result.error.has_value())
            continue;
        if (!first)
            builder.append(',');
        first = false;
        if (!injection.is_of_scripting_api) {
            builder.append(*result.json);
            continue;
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/InjectionResult
        builder.appendff("{{\"frameId\":{},\"documentId\":\"{}\",", result.frame_id, Web::WebExtensions::document_id_for_api(result.document_id));
        if (result.error.has_value())
            builder.appendff("\"error\":{}}}", JsonValue(*result.error).serialized());
        else
            builder.appendff("\"result\":{}}}", *result.json);
    }
    builder.append(']');
    injection.reply({}, builder.to_string_without_validation());
}

// The longest message of a throw that the Hub takes from a document.
static constexpr size_t max_error_message_length = 64 * KiB;

// The most bytes of JSON of the results of one injection that the Hub holds, over all its documents, as each document
// may send a result of up to that length.
static constexpr size_t max_results_length = 64 * MiB;

static void record_result(PendingInjection& injection, size_t index, Web::WebExtensions::ContentInjectionOutcome outcome, Optional<String> result)
{
    injection.was_done |= outcome != Web::WebExtensions::ContentInjectionOutcome::DocumentWentAway;
    if (injection.is_script && outcome == Web::WebExtensions::ContentInjectionOutcome::Threw) {
        auto message = result.has_value() && result->bytes().size() <= max_error_message_length ? result.release_value() : "The script threw an error"_string;
        if (!injection.first_error.has_value())
            injection.first_error = message;
        injection.results[index].error = move(message);
    } else if (injection.is_script && result.has_value()) {
        if (result->bytes().size() > max_results_length - injection.results_length) {
            auto message = "The results are too long"_string;
            if (!injection.first_error.has_value())
                injection.first_error = message;
            injection.results[index].error = move(message);
        } else if (!Extension::message_response_error(*result).has_value()) {
            injection.results_length += result->bytes().size();
            injection.results[index].json = move(result);
        } else {
            injection.results[index].json = "null"_string;
        }
    }
}

void inject(Extension const& extension, ExtensionAPIReply reply, CanonicalTraversable const& traversable, ExtensionTabsAction const& action)
{
    auto reject = [&](String error) {
        reply(move(error), {});
    };

    // NB: The injection goes into the frames that it names, or into every frame, of those that the extension has the
    //     host permission for. An injection of the tabs API fails if the extension lacks it for the frame that it
    //     names, and one of the scripting API if it lacks it for all of them.
    struct Target {
        RefPtr<WebContentPage> page;
        CanonicalNavigable const* navigable { nullptr };
    };
    Vector<Target> targets;
    HashTable<u64> found_frame_ids;
    HashTable<Web::HTML::CrossProcessId> missing_document_ids;
    for (auto document_id : action.document_ids)
        missing_document_ids.set(document_id);
    bool may_inject_into_named_frames = true;
    auto tab = traversable.view();
    if (!tab.has_value()) {
        reject("The tab is gone"_string);
        return;
    }
    auto tab_id = tab->view_id();
    for_each_hosted_navigable([&](WebContentPage& page, CanonicalNavigable const& navigable) {
        if (&page.traversable() != &traversable)
            return;
        auto const& document = navigable.active_document();
        auto names_document = missing_document_ids.remove(document.id());
        auto is_named = action.frame_ids.contains_slow(navigable.extension_frame_id());
        if (!is_named && !names_document && !action.all_frames)
            return;
        auto may_inject = may_put_content_into(extension, page, document) && extension.may_inject_into(document.creation_url(), principal_url_of(navigable, document.origin()), action.match_about_blank, tab_id);
        if (is_named) {
            found_frame_ids.set(navigable.extension_frame_id());
            may_inject_into_named_frames &= may_inject;
        }
        if (may_inject)
            targets.append({ page, &navigable });
    });
    if (action.is_of_scripting_api) {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/scripting/InjectionTarget
        for (auto document_id : action.document_ids) {
            if (missing_document_ids.contains(document_id)) {
                reject(MUST(String::formatted("Invalid documentId: {}", Web::WebExtensions::document_id_for_api(document_id))));
                return;
            }
        }
        Vector<u64> missing_frame_ids;
        for (auto frame_id : action.frame_ids) {
            if (!found_frame_ids.contains(frame_id))
                missing_frame_ids.append(frame_id);
        }
        if (!missing_frame_ids.is_empty()) {
            reject(MUST(String::formatted("Invalid frame IDs: [{}].", MUST(String::join(", "sv, missing_frame_ids)))));
            return;
        }
        if (targets.is_empty()) {
            auto is_top_level_frame_only = !action.all_frames && action.frame_ids.size() == 1 && action.frame_ids.first() == 0;
            reject(is_top_level_frame_only ? "Missing host permission for the tab"_string : "Missing host permission for the tab or frames"_string);
            return;
        }
    } else {
        if (found_frame_ids.is_empty()) {
            auto frame_id = action.frame_ids.is_empty() ? 0 : action.frame_ids.first();
            reject(frame_id != 0 ? MUST(String::formatted("Frame not found: {}", frame_id)) : "The tab has no document"_string);
            return;
        }
        if (!may_inject_into_named_frames) {
            reject("Missing host permission for the tab"_string);
            return;
        }
    }
    // NB: The top-level frame comes first, as the frames of a page come before those of another.
    quick_sort(targets, [](auto const& a, auto const& b) { return !a.navigable->parent() && b.navigable->parent(); });

    // NB: An injection waits for its documents for as long as they take to reach its time, so the Hub holds a bounded
    //     number of them for each extension.
    static constexpr size_t max_pending_injections_per_extension = 1024;
    size_t pending_injections_of_extension = 0;
    for (auto const& pending : pending_injections()) {
        if (pending->extension_load_serial == extension.load_serial())
            ++pending_injections_of_extension;
    }
    if (pending_injections_of_extension >= max_pending_injections_per_extension) {
        reject("Too many injections are pending"_string);
        return;
    }

    auto is_script = action.kind == ExtensionTabsAction::Kind::ExecuteScript;
    Web::WebExtensions::ContentInjection injection {
        .kind = is_script                                         ? Web::WebExtensions::ContentInjectionKind::Script
            : action.kind == ExtensionTabsAction::Kind::InsertCSS ? Web::WebExtensions::ContentInjectionKind::InsertStyleSheet
                                                                  : Web::WebExtensions::ContentInjectionKind::RemoveStyleSheet,
        .extension_uuid = extension.uuid(),
        .extension_load_serial = extension.load_serial(),
        .api_bootstrap_json = extension.api_bootstrap_json(tab->is_private()),
        .files = action.files,
        .run_at = action.run_at,
        .is_user_style_sheet = action.is_user_style_sheet,
        .clone_result = action.clone_result,
    };

    if (is_script) {
        // NB: The documents that went away put nothing in the way of the scripts of the documents that took their IDs.
        HashTable<Web::HTML::CrossProcessId> live_documents;
        for_each_hosted_navigable([&](WebContentPage&, CanonicalNavigable const& navigable) {
            live_documents.set(navigable.active_document().id());
        });
        injected_documents().remove_all_matching([&](auto const& id, auto const&) { return !live_documents.contains(id); });
        for (auto const& target : targets)
            injected_documents().ensure(target.navigable->active_document().id()).set(extension.load_serial());
    }

    auto pending = adopt_own(*new PendingInjection {
        .reply = move(reply),
        .extension_load_serial = extension.load_serial(),
        .is_script = is_script,
        .is_insertion_of_style_sheet = action.kind == ExtensionTabsAction::Kind::InsertCSS,
        .is_of_scripting_api = action.is_of_scripting_api,
        .awaited_documents = {},
        .requests = {},
        .results = {},
        .first_error = {},
    });
    pending->results.ensure_capacity(targets.size());
    for (size_t index = 0; index < targets.size(); ++index) {
        auto const& target = targets[index];
        auto document_id = target.navigable->active_document().id();
        pending->results.unchecked_append({ .frame_id = target.navigable->extension_frame_id(), .document_id = document_id, .json = {}, .error = {} });
        pending->awaited_documents.set(document_id, target.page);
        target.page->async_inject_extension_content(target.navigable->id(), document_id, injection, pending->requests.track([&pending = *pending, document_id, index](IPC::ReplyOr<Messages::WebContentServer::InjectExtensionContentResponse> response) {
            if (!pending.awaited_documents.remove(document_id))
                return;
            if (!response.is_error())
                record_result(pending, index, response.value().outcome(), response.value().take_result());
            if (pending.awaited_documents.is_empty()) {
                answer(pending);
                pending_injections().remove_first_matching([&](auto& entry) { return entry.ptr() == &pending; });
            }
        }));
    }
    pending_injections().append(move(pending));
}

// Stops waiting for the documents that the predicate matches, and answers the injections that await no more documents.
static void stop_awaiting_documents(Function<bool(Web::HTML::CrossProcessId, RefPtr<WebContentPage> const&)> const& predicate)
{
    pending_injections().remove_all_matching([&](auto& injection) {
        if (!injection->awaited_documents.remove_all_matching(predicate) || !injection->awaited_documents.is_empty())
            return false;
        answer(*injection);
        return true;
    });
}

static void cancel_injections_of(Extension const& extension)
{
    pending_injections().remove_all_matching([&](auto& injection) {
        if (injection->extension_load_serial != extension.load_serial())
            return false;
        injection->reply("The extension unloaded"_string, {});
        return true;
    });
}

void page_did_close(WebContentPage& page)
{
    stop_awaiting_documents([&](auto, auto const& awaited) { return awaited == &page; });
}

void document_did_go_away(WebContentPage const& page, Web::HTML::CrossProcessId document_id)
{
    if (pending_injections().is_empty())
        return;
    stop_awaiting_documents([&](auto id, auto const& awaited) { return id == document_id && awaited == &page; });
}

}
