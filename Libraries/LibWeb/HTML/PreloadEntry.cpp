/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/PreloadEntry.h>
#include <LibWeb/HTML/Window.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/preload_entry.rs.
PreloadKey* web_html_preload_key_create(Fetch::Infrastructure::Request const&);
void web_html_preload_key_free(PreloadKey*);
PreloadEntry* web_html_preload_entry_create(FlatPtr integrity_metadata);
Fetch::Infrastructure::FetchController* web_html_preload_entry_controller(PreloadEntry const&);
void web_html_preload_entry_set_controller(PreloadEntry&, Fetch::Infrastructure::FetchController&);
bool web_html_preload_entry_has_response(PreloadEntry const&);
void web_html_preload_entry_set_response(PreloadEntry&, Fetch::Infrastructure::Response&);
bool web_html_preload_entry_has_on_response_available(PreloadEntry const&);
void web_html_preload_entry_take_and_call_on_response_available(PreloadEntry&, Fetch::Infrastructure::Response&);
bool web_html_preload_entry_cancelled(PreloadEntry const&);
void web_html_preload_entry_cancel(PreloadEntry&);
void web_html_preload_entry_set_is_speculative(PreloadEntry&);
bool web_html_has_preloaded_resource(DOM::Document const&, PreloadKey const&);
void web_html_set_preloaded_resource(DOM::Document&, PreloadKey const&, PreloadEntry&);
}

GC_DEFINE_ALLOCATOR(PreloadEntry);

GC::Ref<PreloadEntry> PreloadEntry::create()
{
    return GC::Heap::the().allocate<PreloadEntry>();
}

void PreloadEntry::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(on_response_available);
    visitor.visit(controller);
}

void PreloadEntry::cancel()
{
    if (response || cancelled)
        return;
    cancelled = true;
    if (auto callback = on_response_available) {
        on_response_available = nullptr;
        callback->function()(nullptr);
    }
}

// https://html.spec.whatwg.org/multipage/links.html#create-a-preload-key
PreloadKey create_a_preload_key(Fetch::Infrastructure::Request const& request)
{
    // To create a preload key for a request request, return a new preload key whose URL is request's URL, destination
    // is request's destination, mode is request's mode, and credentials mode is request's credentials mode.
    return PreloadKey {
        .url = request.url(),
        .destination = request.destination(),
        .mode = request.mode(),
        .credentials_mode = request.credentials_mode(),
    };
}

// https://html.spec.whatwg.org/multipage/links.html#consume-a-preloaded-resource
bool consume_a_preloaded_resource(
    Window& window,
    URL::URL const& url,
    Optional<Fetch::Infrastructure::Request::Destination> destination,
    Fetch::Infrastructure::Request::Mode mode,
    Fetch::Infrastructure::Request::CredentialsMode credentials_mode,
    Utf16View integrity_metadata,
    GC::Ref<GC::Function<void(RefPtr<Fetch::Infrastructure::Response>)>> on_response_available,
    Fetch::Engine::BodyIntent consumer_body_intent,
    bool& preload_reports_timing)
{
    // 1. Let key be a preload key whose URL is url, destination is destination, mode is mode, and credentials mode is
    //    credentialsMode.
    auto key = PreloadKey {
        .url = url,
        .destination = destination,
        .mode = mode,
        .credentials_mode = credentials_mode,
    };

    // 2. Let preloads be window's associated Document's map of preloaded resources.
    auto& preloads = window.associated_document().map_of_preloaded_resources();

    // 3. If key does not exist in preloads, then return false.
    auto it = preloads.find(key);
    if (it == preloads.end())
        return false;

    // 4. Let entry be preloads[key].
    auto entry = it->value;

    // FIXME: 5. If the result of running match integrity metadata given integrityMetadata and entry's integrity metadata
    //           is false, then return false.
    (void)integrity_metadata;

    // AD-HOC: A sync XHR consumer, whose event loop is paused while it's blocked, can't park on an in-flight entry whose
    //         fetch's response has already arrived: Its processing may already be queued against the event loop,
    //         beyond the reach of step 7's re-targeting, so it could not hand the response over. Return false, so
    //         the consumer fetches on its own (as Blink/WebKit have every sync request do; see step 7), and leave the
    //         entry in the map: The preload completes once the loop resumes.
    if (!entry->response && consumer_body_intent == Fetch::Engine::BodyIntent::SyncAccumulate && entry->controller
        && entry->controller->response_arrived()) {
        return false;
    }

    // 6. Remove preloads[key].
    preloads.remove(it);

    // AD-HOC: A cancelled entry has no response to give. Return false, so the consumer fetches on its own.
    if (entry->cancelled)
        return false;

    // AD-HOC: A preload reports its own timing to Resource Timing, but a speculative fetch does not. Let the consumer
    //         know, so that it only reports timing when the preload does not.
    preload_reports_timing = !entry->is_speculative;

    // 7. If entry's response is null, then set entry's on response available to onResponseAvailable.
    if (!entry->response) {
        entry->on_response_available = on_response_available;

        // AD-HOC: A sync XHR consumer has its event loop paused while it waits, so the preload's fetch, whose response
        //         is otherwise handed over thru event-loop tasks, could never deliver. Move it onto a parallel queue of
        //         its own, with the consumer's body intent: fetch response handover then reads its body and runs its
        //         algorithms without the event loop, as it does for the consumer. Gecko too lets a sync XHR consume an
        //         in-flight preload (XMLHttpRequestMainThread::FindPreload, FetchPreloader::AsyncConsume); Blink never
        //         reuses a resource for a sync request (Resource::CanReuse), and WebKit's sync load bypasses its cache
        //         and preloads (DocumentThreadableLoader::loadRequest).
        if (consumer_body_intent == Fetch::Engine::BodyIntent::SyncAccumulate && entry->controller)
            entry->controller->retarget(ParallelQueue::create(), consumer_body_intent);
    }
    // 8. Otherwise, call onResponseAvailable with entry's response.
    else {
        on_response_available->function()(*entry->response);
    }

    // 9. Return true.
    return true;
}

void discard_speculative_preloads(DOM::Document& document)
{
    document.map_of_preloaded_resources().remove_all_matching([](auto const&, auto const& entry) { return entry->is_speculative; });
}

PreloadKey* web_html_preload_key_create(Fetch::Infrastructure::Request const& request)
{
    return make<PreloadKey>(create_a_preload_key(request)).leak_ptr();
}

void web_html_preload_key_free(PreloadKey* key)
{
    delete key;
}

PreloadEntry* web_html_preload_entry_create(FlatPtr integrity_metadata)
{
    auto entry = PreloadEntry::create();
    entry->integrity_metadata = Utf16String::from_raw(integrity_metadata);
    return entry.ptr();
}

Fetch::Infrastructure::FetchController* web_html_preload_entry_controller(PreloadEntry const& entry)
{
    return entry.controller.ptr();
}

void web_html_preload_entry_set_controller(PreloadEntry& entry, Fetch::Infrastructure::FetchController& controller)
{
    entry.controller = controller;
}

bool web_html_preload_entry_has_response(PreloadEntry const& entry)
{
    return entry.response;
}

void web_html_preload_entry_set_response(PreloadEntry& entry, Fetch::Infrastructure::Response& response)
{
    entry.response = response;
}

bool web_html_preload_entry_has_on_response_available(PreloadEntry const& entry)
{
    return entry.on_response_available != nullptr;
}

void web_html_preload_entry_take_and_call_on_response_available(PreloadEntry& entry, Fetch::Infrastructure::Response& response)
{
    auto on_response_available = entry.on_response_available;
    entry.on_response_available = nullptr;
    on_response_available->function()(response);
}

bool web_html_preload_entry_cancelled(PreloadEntry const& entry)
{
    return entry.cancelled;
}

void web_html_preload_entry_cancel(PreloadEntry& entry)
{
    entry.cancel();
}

void web_html_preload_entry_set_is_speculative(PreloadEntry& entry)
{
    entry.is_speculative = true;
}

bool web_html_has_preloaded_resource(DOM::Document const& document, PreloadKey const& key)
{
    return document.map_of_preloaded_resources().contains(key);
}

void web_html_set_preloaded_resource(DOM::Document& document, PreloadKey const& key, PreloadEntry& entry)
{
    document.map_of_preloaded_resources().set(key, entry);
}

}
