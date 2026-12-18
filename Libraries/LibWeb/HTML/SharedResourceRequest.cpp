/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Heap.h>
#include <LibGC/Weak.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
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
            self->handle_successful_fetch(response->url().value_or(request->url()), is_svg_image ? IsSVGImage::Yes : IsSVGImage::No, move(data), image_data_is_cors_cross_origin);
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

void SharedResourceRequest::handle_successful_fetch(URL::URL const& url_string, IsSVGImage is_svg_image, ByteBuffer data, bool image_data_is_cors_cross_origin)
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
    auto handle_successful_bitmap_decode = [strong_this = GC::Root(*this), image_data_is_cors_cross_origin, may_decode_at_reduced_sizes, encoded_data = move(encoded_data)](Web::Platform::DecodedImage& result) mutable -> ErrorOr<void> {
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

namespace Web::DOM::RustFFI {

// NB: The SVG elements in Rust/src/svg that show an image fetch it with these.
void* web_html_shared_resource_request_for_url(Node* document, void const* raw_url)
{
    URL::URL url;
    url.set_from_rust(*static_cast<URL::FFI::RustUrl const*>(raw_url));
    return HTML::SharedResourceRequest::get_or_create(as<Document>(*document), url, HTML::CORSSettingAttribute::NoCORS).ptr();
}

static void fetch_image_if_needed(HTML::SharedResourceRequest& resource_request, Document& document)
{
    if (!resource_request.needs_fetching())
        return;
    auto request = HTML::create_potential_CORS_request(resource_request.url(), Fetch::Infrastructure::Request::Destination::Image, HTML::CORSSettingAttribute::NoCORS);
    request->set_client(document.relevant_settings_object().address());
    resource_request.fetch_resource(request);
}

void web_svg_fe_image_element_fetch(Node* fe_image, void* raw_resource_request)
{
    auto& resource_request = *static_cast<HTML::SharedResourceRequest*>(raw_resource_request);
    resource_request.add_callbacks(
        GC::create_function(GC::Heap::the(), GC::captures(*fe_image), [](Node& fe_image) {
            auto& document = fe_image.document();
            document.note_svg_paint_resources_changed();
            document.schedule_full_accumulated_visual_context_rebuild(Layout::RustFFI::VisualContextUpdateScope::EveryBox);
            Painting::request_document_repaint(document, InvalidateDisplayList::PaintCommands);
        }),
        nullptr);
    fetch_image_if_needed(resource_request, fe_image->document());
}

void web_svg_image_element_fetch(Node* image, void* raw_resource_request, u64 fetch_id)
{
    CSS::record_element_replaced_content_input(as<Element>(*image));

    auto& resource_request = *static_cast<HTML::SharedResourceRequest*>(raw_resource_request);
    auto steps_for = [&](ImageElementFetchEnd fetch_end) {
        return GC::create_function<void()>(GC::Heap::the(), GC::captures(*image, fetch_id, fetch_end), [](Node& image, auto& fetch_id, auto& fetch_end) {
            rust_svg_image_element_fetch_ended(&image, fetch_id, fetch_end);
        });
    };
    resource_request.add_callbacks(steps_for(ImageElementFetchEnd::Loaded), steps_for(ImageElementFetchEnd::Failed), steps_for(ImageElementFetchEnd::Stopped));
    fetch_image_if_needed(resource_request, image->document());
}

void web_svg_image_element_queue_event_task(Node* node, u64 task_id)
{
    auto& image = as<Element>(*node);
    image.queue_an_element_task(HTML::Task::Source::DOMManipulation, GC::create_function<void()>(GC::Heap::the(), GC::captures(image, task_id), [](Element& image, auto& task_id) {
        rust_svg_image_element_event_task(&image, task_id);
    }));
}

void web_svg_image_element_image_changed(Node* image)
{
    CSS::record_element_replaced_content_input(as<Element>(*image));
    web_svg_image_element_push_paint_facts(image);
    image->set_needs_layout_update(SetNeedsLayoutReason::SVGImageElementFetchTheDocument);
}

void web_svg_image_element_push_paint_facts(Node* image)
{
    Painting::push_replaced_image_paint_facts(as<Element>(*image));
}

void web_svg_image_element_register_image_client(Node* image, size_t* registered, void* image_data)
{
    HTML::web_rust_image_client_register(as<Element>(image), registered, static_cast<HTML::DecodedImageData*>(image_data));
}

void web_svg_image_element_unregister_image_client(Node* image, size_t* registered)
{
    HTML::web_rust_image_client_unregister(as<Element>(image), registered);
}

}
