/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/NeverDestroyed.h>
#include <AK/Time.h>
#include <LibCore/Timer.h>
#include <LibFetch/ContentSecurityPolicy/FetchIntegration.h>
#include <LibFetch/Fetch/Engine/FetchExecutor.h>
#include <LibFetch/Fetch/Engine/KnownHSTSHostProvider.h>
#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Responses.h>
#include <LibFetch/Fetch/Infrastructure/PortBlocking.h>
#include <LibFetch/MixedContent/AbstractOperations.h>
#include <LibFetch/UpgradeInsecureRequests/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibHTTP/Cache/MemoryCache.h>
#include <LibWeb/ContentSecurityPolicy/BlockingAlgorithms.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/PreloadEntry.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>
#include <LibWebCommon/MimeSniff/Resource.h>

namespace Web::HTML {

extern "C" {
void* web_rust_shared_resource_request_create(DOM::Document&, SharedResourceRequest::Resource*, bool can_be_shared);
void web_rust_shared_resource_request_touch(SharedResourceRequest const*);
u64 web_rust_shared_resource_request_add_callbacks(SharedResourceRequest*, GC::Function<void()>* on_finish, GC::Function<void()>* on_fail, GC::Function<void()>* on_stop, bool delays_load_event);
void web_rust_shared_resource_request_remove_callbacks(SharedResourceRequest*, u64 id);
void web_rust_shared_resource_request_wait_without_callbacks(SharedResourceRequest*);
void web_rust_shared_resource_request_will_fetch(SharedResourceRequest*);
void web_rust_shared_resource_request_set_fetch_controller(SharedResourceRequest*, Fetch::Infrastructure::FetchController*);
void web_rust_shared_resource_request_did_load(SharedResourceRequest*, DecodedImageData*);
void web_rust_shared_resource_request_did_fail(SharedResourceRequest*);
void web_rust_shared_resource_request_did_stop(SharedResourceRequest*);

DOM::DocumentLoadEventDelayer* web_html_shared_resource_request_create_load_event_delayer(DOM::Document&);
void web_html_shared_resource_request_destroy_load_event_delayer(DOM::DocumentLoadEventDelayer*);
void web_html_shared_resource_request_destroy_resource(SharedResourceRequest::Resource*);
void web_html_shared_resource_request_end_rendering_pending_operation(GC::Cell const*);
void web_html_shared_resource_request_remove_from_document(DOM::Document&, SharedResourceRequest const*);
void web_html_shared_resource_request_prune_image_resource_caches(DOM::Document&);
}

static GC::Cell const* rendering_pending_operation_token(SharedResourceRequest const& request)
{
    // NB: The token only tells the operations apart.
    return reinterpret_cast<GC::Cell const*>(&request);
}

static GC::Ref<SharedResourceRequest> create(DOM::Document& document, SharedResourceRequest::Key key, bool can_be_shared)
{
    auto* resource = new SharedResourceRequest::Resource { move(key), {} };
    return *static_cast<SharedResourceRequest*>(web_rust_shared_resource_request_create(document, resource, can_be_shared));
}

GC::Ref<SharedResourceRequest> SharedResourceRequest::get_or_create(DOM::Document& document, URL::URL const& url, CORSSettingAttribute cors_setting)
{
    using Request = Fetch::Infrastructure::Request;
    auto mode = cors_setting == CORSSettingAttribute::NoCORS ? Request::Mode::NoCORS : Request::Mode::CORS;
    auto credentials_mode = cors_setting == CORSSettingAttribute::Anonymous ? Request::CredentialsMode::SameOrigin : Request::CredentialsMode::Include;
    return get_or_create(document, { url, mode, credentials_mode, {}, ReferrerPolicy::ReferrerPolicy::EmptyString });
}

GC::Ref<SharedResourceRequest> SharedResourceRequest::get_or_create(DOM::Document& document, Key key)
{
    auto& shared_resource_requests = document.shared_resource_requests();
    if (auto it = shared_resource_requests.find(key); it != shared_resource_requests.end()) {
        it->value->touch_memory_cache_entry();
        return *it->value;
    }
    auto request = create(document, key, true);
    shared_resource_requests.set(move(key), request);
    return request;
}

GC::Ref<SharedResourceRequest> SharedResourceRequest::get_or_create(DOM::Document& document, Fetch::Infrastructure::Request const& request)
{
    return get_or_create(document, { request.url(), request.mode(), request.credentials_mode(), request.integrity_metadata(), request.referrer_policy() });
}

GC::Ref<SharedResourceRequest> SharedResourceRequest::create_from_image_response_body(DOM::Document& document, URL::URL const& url, Fetch::Infrastructure::Body const& body, bool is_cors_cross_origin, GC::Ptr<GC::Function<void()>> on_body_read)
{
    using Request = Fetch::Infrastructure::Request;
    // NB: The element that presents the image may start to wait for it only after the body has been read, so the
    //     request delays the load event from the start.
    auto request = create(document, Key { url, Request::Mode::NoCORS, Request::CredentialsMode::Include, {}, ReferrerPolicy::ReferrerPolicy::EmptyString }, false);

    GC::Weak weak_request { *request };
    auto process_body = GC::create_function(GC::Heap::the(), GC::captures(weak_request, on_body_read, is_cors_cross_origin), [](auto& weak_request, auto& on_body_read, auto is_cors_cross_origin, ByteBuffer data) {
        // NB: A document for an SVG image is an XML document, so this is never an SVG image.
        if (auto request = weak_request.ptr())
            request->handle_successful_fetch(request->url(), IsSVGImage::No, move(data), is_cors_cross_origin);
        if (on_body_read)
            on_body_read->function()();
    });
    auto process_body_error = GC::create_function(GC::Heap::the(), GC::captures(weak_request, on_body_read), [](auto& weak_request, auto& on_body_read, Streams::StreamError) {
        if (auto request = weak_request.ptr())
            request->handle_failed_fetch();
        if (on_body_read)
            on_body_read->function()();
    });

    auto& settings_object = HTML::relevant_settings_object(document);
    body.fully_read(settings_object, process_body, process_body_error, GC::Ref { settings_object });
    return request;
}

// The first frame of the image of a response that the HTTP memory cache stores, which is kept with the stored response.
// A document that needs the image then has it at once. Otherwise the image would only be there after a fetch and a
// decode in another process, and so after the document was rendered without it.
class FrameOfStoredImage final : public HTTP::MemoryCache::Attachment {
public:
    FrameOfStoredImage(URL::URL url, Gfx::DecodedImageFrame frame, size_t frame_count, Gfx::IntSize natural_size, bool can_decode_at_reduced_sizes, Optional<String> image_mime_type)
        : m_url(move(url))
        , m_frame(move(frame))
        , m_frame_count(frame_count)
        , m_natural_size(natural_size)
        , m_can_decode_at_reduced_sizes(can_decode_at_reduced_sizes)
        , m_image_mime_type(move(image_mime_type))
    {
        s_bytes_of_kept_frames += m_frame->size_in_bytes();
        kept_frames().set(this);
        ++kept_frame_count_by_url().ensure(m_url);
        did_use();
        drop_least_recently_used_frames_over_the_limit();
        drop_unused_frames_from_time_to_time();
    }

    virtual ~FrameOfStoredImage() override
    {
        drop_frame();
    }

    // NB: A gain map has pixels of its own, which the limits do not count.
    static bool can_keep(Gfx::DecodedImageFrame const& frame) { return !frame.gain_map() && frame.size_in_bytes() <= largest_kept_frame; }
    // Whether a frame is kept with a stored response for the URL, which is far cheaper to tell than whether a fetch
    // would give that response.
    static bool keeps_frame_for(URL::URL const& url) { return kept_frame_count_by_url().contains(url); }

    Optional<Gfx::DecodedImageFrame> const& frame() const { return m_frame; }
    size_t frame_count() const { return m_frame_count; }
    Gfx::IntSize natural_size() const { return m_natural_size; }
    bool can_decode_at_reduced_sizes() const { return m_can_decode_at_reduced_sizes; }
    Optional<String> const& image_mime_type() const { return m_image_mime_type; }

    void did_use() { m_last_use = MonotonicTime::now_coarse(); }

    static void drop_frame_with_pixels_of(Gfx::DecodedImageFrame const& frame)
    {
        for (auto* stored_image : kept_frames()) {
            if (stored_image->m_frame->has_same_pixels_as(frame)) {
                stored_image->drop_frame();
                return;
            }
        }
    }

private:
    // NB: The frames that an image of a document shows as well take up no memory of their own. The others are the
    //     images of documents that are gone, which stay for a while so that the next document can show them at once.
    static constexpr size_t kept_frame_byte_limit = 64 * MiB;
    static constexpr size_t largest_kept_frame = kept_frame_byte_limit / 2;
    static constexpr AK::Duration unused_frame_lifetime = AK::Duration::from_seconds(60);
    static constexpr AK::Duration time_between_looks_for_unused_frames = AK::Duration::from_seconds(30);

    // NB: Images are only loaded on the main thread.
    static HashTable<FrameOfStoredImage*>& kept_frames()
    {
        static NeverDestroyed<HashTable<FrameOfStoredImage*>> s_kept_frames;
        return *s_kept_frames;
    }

    static HashMap<URL::URL, size_t>& kept_frame_count_by_url()
    {
        static NeverDestroyed<HashMap<URL::URL, size_t>> s_kept_frame_count_by_url;
        return *s_kept_frame_count_by_url;
    }

    void drop_frame()
    {
        if (!m_frame.has_value())
            return;
        VERIFY(s_bytes_of_kept_frames >= m_frame->size_in_bytes());
        s_bytes_of_kept_frames -= m_frame->size_in_bytes();
        m_frame.clear();
        kept_frames().remove(this);
        auto& count = *kept_frame_count_by_url().get(m_url);
        if (--count == 0)
            kept_frame_count_by_url().remove(m_url);
    }

    static void drop_least_recently_used_frames_over_the_limit()
    {
        while (s_bytes_of_kept_frames > kept_frame_byte_limit) {
            FrameOfStoredImage* least_recently_used = nullptr;
            for (auto* stored_image : kept_frames()) {
                if (!least_recently_used || stored_image->m_last_use < least_recently_used->m_last_use)
                    least_recently_used = stored_image;
            }
            VERIFY(least_recently_used);
            least_recently_used->drop_frame();
        }
    }

    static void drop_unused_frames_from_time_to_time()
    {
        static Core::Timer* s_timer;
        if (!s_timer) {
            s_timer = &Core::Timer::create_repeating(time_between_looks_for_unused_frames, [] {
                auto now = MonotonicTime::now_coarse();
                Vector<FrameOfStoredImage*> unused;
                for (auto* stored_image : kept_frames()) {
                    if (now - stored_image->m_last_use >= unused_frame_lifetime && !stored_image->m_frame->pixels_are_held_elsewhere())
                        unused.append(stored_image);
                }
                for (auto* stored_image : unused)
                    stored_image->drop_frame();
                if (kept_frames().is_empty())
                    s_timer->stop();
            }).leak_ref();
        }
        if (!s_timer->is_active())
            s_timer->start();
    }

    static inline size_t s_bytes_of_kept_frames { 0 };

    URL::URL m_url;
    Optional<Gfx::DecodedImageFrame> m_frame;
    size_t m_frame_count { 0 };
    Gfx::IntSize m_natural_size;
    bool m_can_decode_at_reduced_sizes { false };
    Optional<String> m_image_mime_type;
    MonotonicTime m_last_use;
};

static bool is_same_origin_as_its_url(Fetch::Infrastructure::Request const& request)
{
    return request.current_url().origin().is_same_origin(request.origin().get<URL::Origin>());
}

// The response of the HTTP memory cache that a fetch of the request by the document would end with, as it is stored and
// without the network, or none where that cannot be told without the fetch.
// NB: A fetch does much more than take a response from the cache. Each step of it that can refuse or replace the
//     response either is run here or keeps the stored response from being used.
static Optional<HTTP::MemoryCache::Entry const&> stored_response_that_a_fetch_would_give(DOM::Document& document, Fetch::Infrastructure::Request& request)
{
    using Request = Fetch::Infrastructure::Request;
    using Blocking = Fetch::Infrastructure::RequestOrResponseBlocking;

    // NB: An SVG image may only fetch data: URLs, and nothing tells its document how large it draws its images.
    if (document.is_decoded_svg())
        return {};
    if (request.method() != "GET"sv || !request.body().has<Empty>())
        return {};
    // NB: A request that was redirected has a stored response for each of its URLs.
    if (request.url_list().size() != 1 || !Fetch::Infrastructure::is_http_or_https_scheme(request.current_url().scheme()))
        return {};
    if (request.mode() != Request::Mode::NoCORS && request.mode() != Request::Mode::CORS)
        return {};
    if (!request.integrity_metadata().is_empty() || request.local_urls_only())
        return {};
    // NB: A fetch tells the observers of network activity what it does, and a WebDriver BiDi network configuration can
    //     change its request or have it bypass the cache.
    auto const& network_activity_observers = *HTML::relevant_agent(document).network_activity_observers;
    if (network_activity_observers.observes_fetches() || network_activity_observers.has_devtools_client() || network_activity_observers.network_configuration())
        return {};

    // https://fetch.spec.whatwg.org/#concept-fetch
    // 4. Populate request from client given request.
    auto client = Fetch::Fetching::resolve_fetch_client(request);
    if (!client.has_value() || !HTML::settings_object_of_fetch_client(client))
        return {};
    Fetch::Fetching::populate_request_from_client(request, client);

    // https://fetch.spec.whatwg.org/#concept-fetch
    // 16. If request is a subresource request, then:
    // NB: The fetch then gives the response of a preloaded resource of the document, and consumes it.
    if (document.map_of_preloaded_resources().contains(HTML::create_a_preload_key(request)))
        return {};

    // NB: HTTP fetch has the service worker of a client that has one answer the request.
    if (request.service_workers_mode() == Request::ServiceWorkersMode::All && request.client_snapshot()->active_service_worker.has_value())
        return {};

    // https://fetch.spec.whatwg.org/#concept-main-fetch
    // 5. Upgrade request to a potentially trustworthy URL, if appropriate.
    UpgradeInsecureRequests::upgrade_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 6. Upgrade a mixed content request to a potentially trustworthy URL, if appropriate.
    MixedContent::upgrade_a_mixed_content_request_to_a_potentially_trustworthy_url_if_appropriate(request);

    // 10. Set request’s current URL’s scheme to "https" if all of the following conditions are true:
    // NB: This comes before the stored response is looked up, which is the one for the request's current URL.
    if (auto host = Fetch::Fetching::host_to_match_against_known_hsts_hosts(request); host.has_value()) {
        auto& agent = HTML::relevant_agent(document);
        auto is_known_hsts_host = agent.fetch_executor->known_hsts_host_provider().known_answer(*host);
        if (!is_known_hsts_host.has_value())
            return {};
        if (*is_known_hsts_host)
            Fetch::Fetching::upgrade_request_to_https(request);
    }

    // NB: A request with the mode "cors" for a URL of another origin has an `Origin` header field, and its response
    //     has to pass a CORS check for that origin.
    auto is_same_origin = is_same_origin_as_its_url(request);
    if (request.mode() == Request::Mode::CORS && !is_same_origin)
        return {};

    auto stored_response = Fetch::Fetching::response_stored_in_http_memory_cache(request);
    if (!stored_response.has_value() || !Fetch::Infrastructure::is_ok_status(stored_response->status_code))
        return {};

    // 7. If should request be blocked due to a bad port, should fetching request be blocked as mixed content, should
    //    request be blocked by Content Security Policy, or should request be blocked by Integrity Policy Policy
    //    returns blocked, then set response to a network error.
    // NB: The fetch that the caller then starts reports a violation. An integrity policy only blocks scripts and style
    //     sheets.
    ContentSecurityPolicy::ViolationReporter report_no_violation = [](NonnullRefPtr<ContentSecurityPolicy::Policy const>) { };
    if (Fetch::Infrastructure::block_bad_port(request) == Blocking::Blocked
        || MixedContent::should_fetching_request_be_blocked_as_mixed_content(request) == Blocking::Blocked
        || ContentSecurityPolicy::should_request_be_blocked_by_content_security_policy(request, report_no_violation) == ContentSecurityPolicy::Directives::Directive::Result::Blocked) {
        return {};
    }

    // https://fetch.spec.whatwg.org/#concept-http-fetch
    // 5. If either request’s response tainting or response’s type is "opaque", and the cross-origin resource policy
    //    check with request’s origin, request’s client, request’s destination, and internalResponse returns blocked,
    //    then return a network error.
    if (!is_same_origin) {
        auto response = Fetch::Infrastructure::Response::create();
        response->url_list().append(request.current_url());
        response->set_status(stored_response->status_code);
        response->set_header_list(stored_response->response_headers);
        auto const& client_embedder_policy = request.policy_container().get<NonnullRefPtr<HTML::PolicyContainer const>>()->embedder_policy;
        if (Fetch::Fetching::cross_origin_resource_policy_check(request.origin().get<URL::Origin>(), client_embedder_policy, response) == Blocking::Blocked)
            return {};
    }

    return stored_response;
}

bool SharedResourceRequest::may_have_image_of_stored_response(URL::URL const& url)
{
    return FrameOfStoredImage::keeps_frame_for(url);
}

void SharedResourceRequest::drop_image_of_stored_response_with_pixels_of(Gfx::DecodedImageFrame const& frame)
{
    FrameOfStoredImage::drop_frame_with_pixels_of(frame);
}

bool SharedResourceRequest::load_image_of_stored_response(Fetch::Infrastructure::Request& request)
{
    VERIFY(needs_fetching());
    if (!may_have_image_of_stored_response(request.current_url()))
        return false;

    auto stored_response = stored_response_that_a_fetch_would_give(document(), request);
    if (!stored_response.has_value())
        return false;
    RefPtr stored_image = as_if<FrameOfStoredImage>(stored_response->attachment.ptr());
    if (!stored_image || !stored_image->frame().has_value())
        return false;
    auto encoded_data = ByteBuffer::copy(stored_response->response_body.bytes());
    if (encoded_data.is_error())
        return false;
    // NB: The stored response is not looked at again, as the steps below can run code that changes the cache.
    auto status = stored_response->status_code;
    auto header_list = stored_response->response_headers;
    stored_response.clear();

    auto& settings_object = HTML::relevant_settings_object(document());

    // https://fetch.spec.whatwg.org/#concept-main-fetch
    // 4. Run report Content Security Policy violations for request.
    ContentSecurityPolicy::report_content_security_policy_violations_for_request(request, ContentSecurityPolicy::violation_reporter_for_request(settings_object, request));

    // NB: The response of a request with the mode "no-cors" for a URL of another origin is opaque.
    auto is_same_origin = is_same_origin_as_its_url(request);
    if (!is_same_origin)
        request.set_response_tainting(Fetch::Infrastructure::Request::ResponseTainting::Opaque);

    // https://fetch.spec.whatwg.org/#concept-http-fetch
    // 5. If the TAO check for request and response returns failure, then set request’s timing allow failed flag.
    auto response_for_tao_check = Fetch::Infrastructure::Response::create();
    response_for_tao_check->set_header_list(header_list);
    auto timing_allow_passed = Fetch::Fetching::tao_check(request, response_for_tao_check) ? Fetch::Fetching::TimingAllowPassed::Yes : Fetch::Fetching::TimingAllowPassed::No;
    Fetch::Fetching::mark_resource_timing_of_stored_response(settings_object, request, status, header_list, encoded_data.value().size(), timing_allow_passed, is_same_origin ? Fetch::Fetching::ResponseIsOpaque::No : Fetch::Fetching::ResponseIsOpaque::Yes);

    stored_image->did_use();
    facts().resource->image_mime_type = stored_image->image_mime_type();
    auto image_data = create_bitmap_decoded_image_data(document(), stored_image->frame()->with_new_id(), stored_image->frame_count(), encoded_data.release_value(), stored_image->natural_size(), stored_image->can_decode_at_reduced_sizes());
    image_data->set_is_cors_cross_origin(!is_same_origin);
    web_rust_shared_resource_request_did_load(this, image_data.ptr());
    return true;
}

bool SharedResourceRequest::can_be_pruned_from_memory_cache() const
{
    // NB: Pruning an image that still has clients (e.g. a live element displaying it) frees no memory, since the
    //     clients keep the decoded data alive, but it forces a refetch if script recreates an element with the
    //     same URL, e.g. when a framework re-renders the page.
    auto image_data = this->image_data();
    return image_data && !image_data->has_clients();
}

void SharedResourceRequest::touch_memory_cache_entry()
{
    web_rust_shared_resource_request_touch(this);
}

void SharedResourceRequest::fetch_resource(NonnullRefPtr<Fetch::Infrastructure::Request> request)
{
    auto& settings_object = HTML::relevant_settings_object(document());
    VERIFY(needs_fetching());

    if (!ResourceLoader::is_initialized()) {
        handle_failed_fetch();
        return;
    }

    if (load_image_of_stored_response(request))
        return;

    GC::Weak weak_this { *this };
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function<void(GC::Ref<Fetch::Infrastructure::ResponseView>)>(GC::Heap::the(), GC::captures(weak_this, settings_object, request), [](auto& weak_this, auto& settings_object, auto& request, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        auto self = weak_this.ptr();
        if (!self)
            return;

        auto image_data_is_cors_cross_origin = response->is_cors_cross_origin();

        // FIXME: If the response is CORS cross-origin, we must use its internal response to query any of its data. See:
        //        https://github.com/whatwg/html/issues/9355
        response = response->unsafe_response();

        auto process_body = GC::create_function(GC::Heap::the(), GC::captures(weak_this, request, response, image_data_is_cors_cross_origin), [](auto& weak_this, auto& request, auto& response, auto& image_data_is_cors_cross_origin, ByteBuffer data) {
            auto self = weak_this.ptr();
            if (!self)
                return;

            auto extracted_mime_type = Fetch::Infrastructure::extract_mime_type(response->header_list());
            auto const is_svg_image = extracted_mime_type.has_value()
                ? extracted_mime_type.value().essence() == "image/svg+xml"sv
                : request->url().basename().ends_with(".svg"sv);
            if (extracted_mime_type.has_value())
                self->facts().resource->image_mime_type = extracted_mime_type->essence();
            self->handle_successful_fetch(response->url().value_or(request->url()), is_svg_image ? IsSVGImage::Yes : IsSVGImage::No, move(data), image_data_is_cors_cross_origin, request);
        });
        auto process_body_error = GC::create_function(GC::Heap::the(), GC::captures(weak_this), [](auto& weak_this, Streams::StreamError) {
            auto self = weak_this.ptr();
            if (!self)
                return;

            self->handle_failed_fetch();
        });

        // Check for failed fetch response
        if (!response->body()) {
            self->handle_failed_fetch();
            return;
        }

        if (!Fetch::Infrastructure::is_ok_status(response->status())) {
            // NB: Fetch only reports the response's timing once its body has been fully read, so read it without
            //     holding back the failure.
            auto ignore_chunk = GC::create_function(GC::Heap::the(), [](ByteBuffer) { });
            auto ignore_end_of_body = GC::create_function(GC::Heap::the(), [] { });
            auto ignore_body_error = GC::create_function(GC::Heap::the(), [](Streams::StreamError) { });
            (void)response->body()->incrementally_read(settings_object, ignore_chunk, ignore_end_of_body, ignore_body_error, GC::Ref { settings_object });
            self->handle_failed_fetch();
            return;
        }

        response->body()->fully_read(settings_object, process_body, process_body_error, GC::Ref { settings_object });
    });

    web_rust_shared_resource_request_will_fetch(this);

    auto fetch_controller = Fetch::Fetching::fetch(
        settings_object,
        request,
        Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));

    fetch_controller->set_stop_steps(GC::create_function(GC::Heap::the(), GC::captures(weak_this), [](auto& weak_this) {
        if (auto self = weak_this.ptr())
            self->handle_stopped_fetch();
    }));
    web_rust_shared_resource_request_set_fetch_controller(this, fetch_controller.ptr());
}

void SharedResourceRequest::wait_without_callbacks()
{
    web_rust_shared_resource_request_wait_without_callbacks(this);
}

void SharedResourceRequest::add_callbacks(GC::Ptr<GC::Function<void()>> on_finish, GC::Ptr<GC::Function<void()>> on_fail, GC::Ptr<GC::Function<void()>> on_stop)
{
    (void)add_removable_callbacks(on_finish, on_fail, on_stop);
}

Optional<u64> SharedResourceRequest::add_removable_callbacks(GC::Ptr<GC::Function<void()>> on_finish, GC::Ptr<GC::Function<void()>> on_fail, GC::Ptr<GC::Function<void()>> on_stop, DelaysLoadEvent delays_load_event)
{
    if (auto id = web_rust_shared_resource_request_add_callbacks(this, on_finish.ptr(), on_fail.ptr(), on_stop.ptr(), delays_load_event == DelaysLoadEvent::Yes))
        return id;
    return {};
}

void SharedResourceRequest::remove_callbacks(u64 id)
{
    web_rust_shared_resource_request_remove_callbacks(this, id);
}

// The size an image is decoded at first: that of the viewport, which a raster image is seldom drawn larger than. Its draws
// have it decoded at a larger size where they need one.
static Optional<Gfx::IntSize> ideal_size_for_first_decode_in(DOM::Document const& document)
{
    auto navigable = document.navigable();
    auto const* local_navigable = navigable ? as_if<LocalNavigable>(*navigable) : nullptr;
    if (!local_navigable)
        return {};
    auto viewport_size = local_navigable->viewport_size_in_device_pixels();
    if (viewport_size.is_empty())
        return {};
    return viewport_size;
}

void SharedResourceRequest::handle_successful_fetch(URL::URL const& url_string, IsSVGImage is_svg_image, ByteBuffer data, bool image_data_is_cors_cross_origin, RefPtr<Fetch::Infrastructure::Request> request)
{
    begin_rendering_pending_operation(rendering_pending_operation_token(*this), document(), RenderingPendingReason::ImageDecodes);
    // AD-HOC: At this point, things gets very ad-hoc.
    // FIXME: Bring this closer to spec.

    if (is_svg_image == IsSVGImage::Yes) {
        facts().resource->image_mime_type = "image/svg+xml"_string;

        // NB: The decode waits for the image's document to load completely, which it may never do, and its promise keeps
        //     both handlers. So they hold this request weakly: its document keeps it alive for as long as it is needed.
        SVG::decode_svg_image(document().page(), url_string, data)
            ->when_resolved([weak_this = GC::Weak { *this }, image_data_is_cors_cross_origin](auto& image_data) {
                auto self = weak_this.ptr();
                if (!self)
                    return;
                image_data->set_is_cors_cross_origin(image_data_is_cors_cross_origin);
                web_rust_shared_resource_request_did_load(self.ptr(), image_data.ptr());
            })
            .when_rejected([weak_this = GC::Weak { *this }](Error&) {
                if (auto self = weak_this.ptr())
                    self->handle_failed_fetch();
            });
        return;
    }

    // NB: The image's own bytes are a better source than the server's claim, which is often missing or wrong. Formats
    //     that sniffing does not know keep the claimed type.
    if (auto sniffed_type = MimeSniff::Resource::sniff(data, { .sniffing_context = MimeSniff::SniffingContext::Image }); sniffed_type.is_image())
        facts().resource->image_mime_type = sniffed_type.essence();

    // NB: Nothing tells the document of an SVG image how large it draws its images, so they are decoded at full size.
    bool may_decode_at_reduced_sizes = !document().is_decoded_svg();
    auto ideal_size = may_decode_at_reduced_sizes ? ideal_size_for_first_decode_in(document()) : Optional<Gfx::IntSize> {};

    // NB: Keeping the encoded data lets the decoded image data discard its frame while it is not in use. The decode
    //     request copies the bytes before it returns, so the handler can own the buffer they are read from.
    auto encoded_data = make<ByteBuffer>(move(data));
    auto encoded_bytes = encoded_data->bytes();
    auto handle_successful_bitmap_decode = [strong_this = GC::Root(*this), image_data_is_cors_cross_origin, may_decode_at_reduced_sizes, encoded_data = move(encoded_data), request = move(request)](Web::Platform::DecodedImage& result) mutable -> ErrorOr<void> {
        GC::Ptr<DecodedImageData> image_data;
        if (result.session_id != 0) {
            // Streaming animated decode, which the compositor moves through.
            auto first_frame = Gfx::DecodedImageFrame::create(*result.frames.first().bitmap, result.color_space);
            if (first_frame.is_error()) {
                Web::Platform::ImageCodecPlugin::the().stop_animation_decode(result.session_id);
                return first_frame.release_error();
            }
            image_data = create_animated_bitmap_decoded_image_data(strong_this->document(), result, first_frame.release_value());
        } else {
            // Single-shot decode, which keeps only the first frame.
            VERIFY(!result.frames.is_empty());
            auto first_frame = TRY(Gfx::DecodedImageFrame::create(*result.frames.first().bitmap, result.color_space, move(result.gain_map)));

            // NB: The frame is kept with the response that the HTTP memory cache stores for the request, if the cache
            //     would give the next fetch of the request that response, with the bytes that the frame was decoded
            //     from. The kept frame has the same pixels, but an identity of its own, as an image writes facts about
            //     itself to the identity of its frame, and what is cached for an identity lives as long as it does.
            if (request && may_decode_at_reduced_sizes && FrameOfStoredImage::can_keep(first_frame)) {
                auto stored_response = stored_response_that_a_fetch_would_give(strong_this->document(), *request);
                // NB: A stored response that names the SVG type is one that a fetch has the SVG decoder decode.
                auto stored_mime_type = stored_response.has_value() ? Fetch::Infrastructure::extract_mime_type(stored_response->response_headers) : OptionalNone {};
                auto stored_response_is_svg = stored_mime_type.has_value() && stored_mime_type->essence() == "image/svg+xml"sv;
                if (stored_response.has_value() && !stored_response_is_svg && stored_response->response_body.bytes() == encoded_data->bytes())
                    stored_response->attachment = make_ref_counted<FrameOfStoredImage>(request->current_url(), first_frame.with_new_id(), result.frames.size(), result.natural_size, result.can_decode_at_reduced_sizes, strong_this->facts().resource->image_mime_type);
            }
            image_data = create_bitmap_decoded_image_data(strong_this->document(), first_frame, result.frames.size(), move(*encoded_data), result.natural_size, may_decode_at_reduced_sizes && result.can_decode_at_reduced_sizes);
        }
        image_data->set_is_cors_cross_origin(image_data_is_cors_cross_origin);
        web_rust_shared_resource_request_did_load(strong_this.ptr(), image_data.ptr());
        return {};
    };

    auto handle_failed_decode = [strong_this = GC::Root(*this)](Error&) -> void {
        strong_this->handle_failed_fetch();
    };

    (void)Web::Platform::ImageCodecPlugin::the().decode_image(encoded_bytes, ideal_size, move(handle_successful_bitmap_decode), move(handle_failed_decode));
}

void SharedResourceRequest::handle_failed_fetch()
{
    web_rust_shared_resource_request_did_fail(this);
}

void SharedResourceRequest::response_body_fetch_was_stopped()
{
    handle_stopped_fetch();
}

void SharedResourceRequest::handle_stopped_fetch()
{
    web_rust_shared_resource_request_did_stop(this);
}

DOM::DocumentLoadEventDelayer* web_html_shared_resource_request_create_load_event_delayer(DOM::Document& document)
{
    return new DOM::DocumentLoadEventDelayer(document);
}

void web_html_shared_resource_request_destroy_load_event_delayer(DOM::DocumentLoadEventDelayer* delayer)
{
    delete delayer;
}

void web_html_shared_resource_request_destroy_resource(SharedResourceRequest::Resource* resource)
{
    delete resource;
}

void web_html_shared_resource_request_end_rendering_pending_operation(GC::Cell const* token)
{
    end_rendering_pending_operation(token);
}

void web_html_shared_resource_request_remove_from_document(DOM::Document& document, SharedResourceRequest const* request)
{
    auto& shared_resource_requests = document.shared_resource_requests();
    if (auto it = shared_resource_requests.find(request->key()); it != shared_resource_requests.end() && it->value.ptr() == request)
        shared_resource_requests.remove(it);
}

void web_html_shared_resource_request_prune_image_resource_caches(DOM::Document& document)
{
    document.prune_image_resource_caches();
}

}
