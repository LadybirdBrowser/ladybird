/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16StringBuilder.h>
#include <LibGC/RootHashMap.h>
#include <LibURL/Origin.h>
#include <LibURL/RustIntegration.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/Infra/SerializedURL.h>
#include <LibWeb/MediaSourceExtensions/MediaSource.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/StorageAPI/StorageKey.h>

namespace Web::FileAPI {

void BlobURLEntry::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(object);
    visitor.visit(environment);
}

// https://w3c.github.io/FileAPI/#BlobURLStore
// NB: Only the entries this agent created, in its own heap. The browser process keeps every agent's entries, and is
//     asked for them by blob_url_entry_in_the_user_agent_store().
static thread_local GC::RootHashMap<Utf16String, BlobURLEntry>* s_blob_url_store;

static GC::RootHashMap<Utf16String, BlobURLEntry>& blob_url_store()
{
    if (!s_blob_url_store)
        s_blob_url_store = new GC::RootHashMap<Utf16String, BlobURLEntry>;
    return *s_blob_url_store;
}

void forget_blob_url_store_of_this_agent()
{
    delete s_blob_url_store;
    s_blob_url_store = nullptr;
}

static ErrorOr<BlobURLData> bytes_for_blob_url(Blob& blob)
{
    if (blob.size() < BlobURLData::minimum_shared_size)
        return BlobURLData { TRY(blob.immutable_bytes()) };
    return BlobURLData { TRY(blob.shared_bytes()) };
}

static ErrorOr<SerializedBlobURLEntry> serialize_blob_url_entry(BlobURLEntry const& entry)
{
    auto object = TRY(entry.object.visit(
        [](GC::Ref<Blob> const& blob) -> ErrorOr<SerializedBlobURLEntry::Object> {
            return SerializedBlobURLEntry::Blob { .type = blob->type().to_utf8(), .data = TRY(bytes_for_blob_url(*blob)) };
        },
        [](GC::Ref<MediaSourceExtensions::MediaSource> const&) -> ErrorOr<SerializedBlobURLEntry::Object> {
            return SerializedBlobURLEntry::MediaSource {};
        }));

    return SerializedBlobURLEntry { .object = move(object), .origin = entry.environment->origin(), .environment_policy_container = entry.environment->policy_container()->serialize() };
}

// https://w3c.github.io/FileAPI/#add-an-entry
ErrorOr<Utf16String> add_entry_to_blob_url_store(BlobURLEntry::Object object)
{
    // 1. Let store be the user agent’s blob URL store.
    auto& store = blob_url_store();

    // 2. Let url be the result of generating a new blob URL.
    // 3. Let entry be a new blob URL entry consisting of object and the current settings object.
    // NB: The Hub generates the URL when registering the entry.
    auto& settings = HTML::current_settings_object();
    BlobURLEntry entry { object, settings };

    // 4. Set store[url] to entry.
    auto added_entry = settings.page().client().page_did_add_blob_url_entry(settings, TRY(serialize_blob_url_entry(entry)));
    // AD-HOC: An environment that the Hub does not know of gets a URL that only this agent's store has.
    if (!added_entry.has_value())
        added_entry = AddedBlobURLEntry { .url = generate_a_new_blob_url(settings.origin()), .token = 0 };
    auto url = move(added_entry->url);
    entry.token = added_entry->token;
    store.set(url, move(entry));

    // 5. Return url.
    return url;
}

// https://www.w3.org/TR/FileAPI/#check-for-same-partition-blob-url-usage
bool check_for_same_partition_blob_url_usage(URL::Origin const& blob_url_entry_origin, GC::Ref<HTML::EnvironmentSettingsObject> environment)
{
    // 2. Let environmentStorageKey be the result of obtaining a storage key for non-storage purposes with environment.
    auto environment_storage_key = StorageAPI::obtain_a_storage_key_for_non_storage_purposes(environment);

    return check_for_same_partition_blob_url_usage(blob_url_entry_origin, environment_storage_key.origin);
}

// https://w3c.github.io/FileAPI/#removeTheEntry
void remove_entry_from_blob_url_store(URL::URL const& url)
{
    // 1. Let store be the user agent’s blob URL store;
    auto& store = blob_url_store();

    // 2. Let url string be the result of serializing url.
    auto url_string = utf16_string_from_url_ascii(url.serialize());

    // 3. Remove store[url string].
    store.remove(url_string);
}

// https://w3c.github.io/FileAPI/#lifeTime
// NB: Bindings/Rust/src/html/document_lifecycle.rs calls this.
extern "C" void web_file_api_run_unloading_cleanup_steps(DOM::Document&);
void web_file_api_run_unloading_cleanup_steps(DOM::Document& document)
{
    // 1.  Let environment be the Document's relevant settings object.
    remove_entries_of_environment(document.relevant_settings_object(), document.page());
}

void remove_entries_of_environment(HTML::EnvironmentSettingsObject& environment, Page& page)
{
    // 2.  Let store be the user agent’s blob URL store;
    auto& store = FileAPI::blob_url_store();

    // 3. Remove from store any entries for which the value's environment is equal to environment.
    Vector<Utf16String> urls;
    store.remove_all_matching([&](auto const& url, auto const& entry) {
        if (entry.environment.ptr() != &environment)
            return false;
        urls.append(url);
        return true;
    });
    // NB: Remove them from the browser process's store too, as revokeObjectURL would.
    if (!urls.is_empty())
        page.client().page_did_remove_blob_url_entries(environment, urls);
}

// https://w3c.github.io/FileAPI/#blob-url-resolve
Optional<URL::BlobURLEntry> resolve_a_blob_url(URL::URL const& url)
{
    // 1. Assert: url’s scheme is "blob".
    VERIFY(url.scheme() == "blob"sv);

    // 2. Let store be the user agent’s blob URL store.
    auto& store = blob_url_store();

    // 3. Let url string be the result of serializing url with the exclude fragment flag set.
    auto url_string = utf16_string_from_url_ascii(url.serialize(URL::ExcludeFragment::Yes));

    // 4. If store[url string] exists, return store[url string]; otherwise return failure.
    auto entry = store.get(url_string);
    if (!entry.has_value())
        return {};

    auto object = entry->object.visit(
        [&](GC::Ref<Blob> const& blob) -> ErrorOr<URL::BlobURLEntry::Object> {
            return URL::BlobURLEntry::Blob { entry->token, BlobURLObject::create(blob->type().to_utf8(), TRY(bytes_for_blob_url(*blob))) };
        },
        [](GC::Ref<MediaSourceExtensions::MediaSource> const&) -> ErrorOr<URL::BlobURLEntry::Object> {
            return URL::BlobURLEntry::MediaSource {};
        });
    if (object.is_error())
        return {};
    return URL::BlobURLEntry { .object = object.release_value(), .environment { .origin = entry->environment->origin() } };
}

// https://url.spec.whatwg.org/#concept-url-blob-entry
// The blob URL entry of url, from the URL record itself if the parser resolved one, and from the browser process
// otherwise.
Optional<SerializedBlobURLEntry> blob_url_entry_in_the_user_agent_store(Page& page, URL::URL const& url)
{
    if (url.scheme() != "blob"sv)
        return {};

    Optional<URL::BlobURLEntry::Token> token;

    if (auto const& entry = url.blob_url_entry(); entry.has_value()) {
        auto object = entry->object.visit(
            [&](URL::BlobURLEntry::Blob const& blob) -> Optional<SerializedBlobURLEntry::Object> {
                token = blob.token;
                if (!blob.object)
                    return {};
                auto const& blob_object = as<BlobURLObject>(*blob.object);
                return SerializedBlobURLEntry::Blob { .token = blob.token, .type = blob_object.type(), .data = blob_object.data() };
            },
            [](URL::BlobURLEntry::MediaSource const&) -> Optional<SerializedBlobURLEntry::Object> {
                return SerializedBlobURLEntry::MediaSource {};
            });
        if (object.has_value()) {
            // NB: The URL record does not hold the environment's policy container, which this process's store has
            //     while the entry is in it.
            auto local_entry = local_blob_url_entry(url);
            auto environment_policy_container = local_entry.has_value() ? local_entry->environment->policy_container()->serialize() : HTML::SerializedPolicyContainer {};
            return SerializedBlobURLEntry { .object = object.release_value(), .origin = entry->environment.origin, .environment_policy_container = move(environment_policy_container) };
        }
    }

    // https://w3c.github.io/FileAPI/#blob-url-resolve
    // 3. Let url string be the result of serializing url with the exclude fragment flag set.
    auto url_string = utf16_string_from_url_ascii(url.serialize(URL::ExcludeFragment::Yes));

    // 4. If store[url string] exists, return store[url string]; otherwise return failure.
    return page.client().page_did_request_blob_url_entry(url_string, token);
}

// The origin of the environment of url's blob URL entry. The browser process gives it for every entry, including those
// whose object this process may not obtain.
Optional<URL::Origin> blob_url_entry_origin(Page& page, URL::URL const& url)
{
    if (url.scheme() != "blob"sv)
        return {};
    if (auto const& entry = url.blob_url_entry(); entry.has_value())
        return entry->environment.origin;
    return page.client().page_did_request_blob_url_entry_origin(utf16_string_from_url_ascii(url.serialize(URL::ExcludeFragment::Yes)));
}

// The entry as this process's own store has it, for callers that need the object itself and not a copy of its bytes.
Optional<BlobURLEntry const&> local_blob_url_entry(URL::URL const& url)
{
    auto url_string = utf16_string_from_url_ascii(url.serialize(URL::ExcludeFragment::Yes));
    return blob_url_store().get(url_string);
}

// Another URL for the blob of a URL record that was parsed before its URL was revoked. The caller revokes it.
Optional<Utf16String> add_url_for_blob_of_revoked_url(DOM::Document& document, URL::URL const& url)
{
    if (url.scheme() != "blob"sv || !url.blob_url_entry().has_value() || local_blob_url_entry(url).has_value())
        return {};

    auto& page = document.page();
    auto entry = blob_url_entry_in_the_user_agent_store(page, url);
    if (!entry.has_value() || !entry->object.has<SerializedBlobURLEntry::Blob>())
        return {};

    auto& settings = document.relevant_settings_object();
    entry->environment_policy_container = settings.policy_container()->serialize();
    return page.client().page_did_add_blob_url_entry(settings, *entry).map([](auto const& added_entry) { return added_entry.url; });
}

// Called by Bindings/Rust/src/page/page.rs.
extern "C" void web_page_blob_url_entry_origin(Page&, URL::FFI::RustUrl const*, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*));

// Calls on_origin with the origin of the environment of the blob URL entry of the URL, if it has one.
void web_page_blob_url_entry_origin(Page& page, URL::FFI::RustUrl const* rust_url, void* origin, void (*on_origin)(void*, URL::FFI::FfiOrigin const*))
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    if (auto entry_origin = blob_url_entry_origin(page, url); entry_origin.has_value())
        URL::RustIntegration::lend_origin_to_ffi(*entry_origin, [&](auto const& ffi_origin) { on_origin(origin, &ffi_origin); });
}

}
