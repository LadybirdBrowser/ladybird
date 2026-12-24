/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// The state of a shared resource request and the callbacks of its users are kept in
// Bindings/Rust/src/html/shared_resource_request.rs, which C++ reads the facts of a request from without a call.
// C++ fetches the resource and decodes the image.
class SharedResourceRequest final : public GC::ForeignCell {
public:
    // NB: Only requests with the same mode, credentials mode, integrity metadata and referrer policy share a
    //     resource. The origin is the same for every request of a document.
    struct Key {
        URL::URL url;
        Fetch::Infrastructure::Request::Mode mode;
        Fetch::Infrastructure::Request::CredentialsMode credentials_mode;
        Utf16String integrity_metadata;
        ReferrerPolicy::ReferrerPolicy referrer_policy { ReferrerPolicy::ReferrerPolicy::EmptyString };

        [[nodiscard]] bool operator==(Key const&) const = default;
    };

    // What the request owns of C++: its key, and the MIME type of the image once it is known.
    struct Resource {
        AK_ALLOC_WITH_KMALLOC;

        Key key;
        Optional<String> image_mime_type;
    };

    [[nodiscard]] static GC::Ref<SharedResourceRequest> get_or_create(DOM::Document&, URL::URL const&, CORSSettingAttribute);
    [[nodiscard]] static GC::Ref<SharedResourceRequest> get_or_create(DOM::Document&, Fetch::Infrastructure::Request const&);

    // Creates a private request that decodes a raster image from the body of a response,
    // instead of fetching it. No fetch checks this resource against the policies of the document, so it is only for
    // the element that presents it, and get_or_create() never returns it.
    // Calls on_body_read once reading the body has ended, whether or not that succeeded.
    [[nodiscard]] static GC::Ref<SharedResourceRequest> create_from_image_response_body(DOM::Document&, URL::URL const&, Fetch::Infrastructure::Body const&, bool is_cors_cross_origin, GC::Ptr<GC::Function<void()>> on_body_read);

    // Ends a request created from a response body whose fetch was stopped or is no longer wanted, as that body will
    // never be read to its end. Does nothing once the request has finished.
    void response_body_fetch_was_stopped();

    URL::URL const& url() const { return key().url; }
    Key const& key() const { return facts().resource->key; }
    Optional<String> const& image_mime_type() const { return facts().resource->image_mime_type; }
    [[nodiscard]] bool can_be_shared() const { return facts().can_be_shared; }

    [[nodiscard]] GC::Ptr<DecodedImageData> image_data() const { return facts().image_data; }
    [[nodiscard]] bool can_be_pruned_from_memory_cache() const;
    [[nodiscard]] u64 cache_touch_serial() const { return facts().cache_touch_serial; }
    void touch_memory_cache_entry();

    void fetch_resource(NonnullRefPtr<Fetch::Infrastructure::Request>);

    // Records a user that waits for the fetch without callbacks, so that the fetch delays the load event for it.
    void wait_without_callbacks();

    // Whether a user that waits for the fetch reads the pixels of the image, rather than having its box draw it. A large
    // still image that is only drawn is decoded once it is drawn, see PixelUse in shared_resource_request.rs.
    enum class ReadsPixels : u8 {
        No,
        Yes,
    };

    void add_callbacks(GC::Ptr<GC::Function<void()>> on_finish, GC::Ptr<GC::Function<void()>> on_fail, GC::Ptr<GC::Function<void()>> on_stop = {}, ReadsPixels = ReadsPixels::No);

    enum class DelaysLoadEvent : u8 {
        No,
        Yes,
    };

    // Returns an ID for remove_callbacks(), or nothing if the callbacks already ran.
    Optional<u64> add_removable_callbacks(GC::Ptr<GC::Function<void()>> on_finish, GC::Ptr<GC::Function<void()>> on_fail, GC::Ptr<GC::Function<void()>> on_stop = {}, ReadsPixels = ReadsPixels::No, DelaysLoadEvent = DelaysLoadEvent::Yes);
    void remove_callbacks(u64 id);

    bool is_fetching() const { return facts().state == State::Fetching; }
    bool needs_fetching() const { return facts().state == State::New; }
    bool is_stopped() const { return facts().state == State::Stopped; }

private:
    [[nodiscard]] static GC::Ref<SharedResourceRequest> get_or_create(DOM::Document&, Key);

    enum class IsSVGImage {
        No,
        Yes,
    };

    void handle_successful_fetch(URL::URL const&, IsSVGImage, ByteBuffer data, bool image_data_is_cors_cross_origin);
    void decode_bitmap(Core::AnonymousBuffer encoded_data, bool image_data_is_cors_cross_origin);
    void handle_failed_fetch();
    void handle_stopped_fetch();

    enum class State : u8 {
        New,
        Fetching,
        Finished,
        Failed,
        Stopped,
    };

    // What shared_resource_request.rs keeps at the start of a request, see SharedResourceRequestFacts there.
    struct Facts {
        GC::Ptr<DecodedImageData> image_data;
        GC::Ref<DOM::Document> document;
        Resource* resource;
        u64 cache_touch_serial;
        State state;
        bool can_be_shared;
    };
    static_assert(sizeof(Facts) == DOM::RustFFI::SHARED_RESOURCE_REQUEST_FACTS_SIZE);
    // NB: libweb_rust reads whether the request of an image button is pending, see Rust/src/html/image_provider.rs.
    static_assert(offsetof(Facts, state) == DOM::RustFFI::SHARED_RESOURCE_REQUEST_FACTS_STATE_OFFSET);
    static_assert(to_underlying(State::New) == DOM::RustFFI::SHARED_RESOURCE_REQUEST_STATE_NEW);
    static_assert(to_underlying(State::Fetching) == DOM::RustFFI::SHARED_RESOURCE_REQUEST_STATE_FETCHING);

    Facts const& facts() const { return *reinterpret_cast<Facts const*>(reinterpret_cast<u8 const*>(this) + DOM::RustFFI::SHARED_RESOURCE_REQUEST_FACTS_OFFSET); }
    DOM::Document& document() const { return facts().document; }
};

}

namespace AK {

template<>
struct Traits<Web::HTML::SharedResourceRequest::Key> : public DefaultTraits<Web::HTML::SharedResourceRequest::Key> {
    static unsigned hash(Web::HTML::SharedResourceRequest::Key const& key)
    {
        auto hash = pair_int_hash(Traits<URL::URL>::hash(key.url), to_underlying(key.mode));
        hash = pair_int_hash(hash, to_underlying(key.credentials_mode));
        hash = pair_int_hash(hash, key.integrity_metadata.hash());
        return pair_int_hash(hash, to_underlying(key.referrer_policy));
    }
};

}
