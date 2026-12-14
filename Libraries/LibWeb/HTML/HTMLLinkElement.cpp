/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Debug.h>
#include <AK/ScopeGuard.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibHTTP/HeaderList.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/Parser.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/ImageCodecPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>

namespace Web::HTML {

#if defined(AK_OS_LINUX)
static_assert(sizeof(HTMLLinkElement) == 312);
#endif

extern "C" {
// Defined in Bindings/Rust/src/html/html_link_element.rs.
void web_html_link_element_default_fetch_and_process_the_linked_resource(HTMLLinkElement&);
void web_html_link_element_fetch_and_process_the_linked_dns_prefetch_resource(HTMLLinkElement&);
void web_html_link_element_fetch_and_process_the_linked_preconnect_resource(HTMLLinkElement&);
void web_html_link_element_fetch_and_process_the_linked_preload_resource(HTMLLinkElement&);
void web_html_link_element_fetch_and_process_the_linked_modulepreload_resource(HTMLLinkElement&, u8 destination);
void web_html_link_element_fetch_and_process_the_linked_prefetch_resource(HTMLLinkElement&);
void web_html_link_element_process_response_consume_body(GC::Cell& process_response_consume_body, Fetch::Infrastructure::ResponseView&, bool is_failure, Core::ImmutableBytes const* body_bytes);
void web_html_process_link_headers(DOM::Document&, HTTP::HeaderList* response_header_list, URL::FFI::RustUrl const& response_url, u8 phase);

// Called by Bindings/Rust/src/html/html_link_element.rs.
Fetch::Infrastructure::FetchController* web_html_link_element_fetch(EnvironmentSettingsObject&, Fetch::Infrastructure::Request&, GC::Cell& process_response_consume_body);
}

static GC::Ref<DOM::Event> create_event_for_element(HTMLElement& element, Utf16FlyString const& event_name)
{
    return DOM::Event::create(event_name, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(element)));
}

HTMLLinkElement::HTMLLinkElement(DOM::RustMadePrefix prefix)
    : HTMLElement(prefix)
{
    static_assert(offsetof(HTMLLinkElement, m_link_core) == sizeof(DOM::RustFFI::HTMLElementPrefix));
}

HTMLLinkElement::~HTMLLinkElement() = default;

void HTMLLinkElement::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_fetch_controller);
    if (m_loaded_icon)
        visitor.visit(m_loaded_icon->svg_image);
    visitor.visit(m_loaded_style_sheet);
    visitor.visit(m_style_sheet_kept_while_disabled);
}

void HTMLLinkElement::adopted_from(DOM::Document& old_document)
{
    Base::adopted_from(old_document);

    if (m_document_load_event_delayer.has_value())
        m_document_load_event_delayer.emplace(document(), DOM::DocumentLoadEventDelayerReason::StyleSheetRequest);
}

void HTMLLinkElement::inserted()
{
    HTMLElement::inserted();
    DOM::RustFFI::rust_dom_run_class_insertion_steps(this);
}

void HTMLLinkElement::removed_from(IsSubtreeRoot is_subtree_root, Node* old_ancestor, Node& old_root)
{
    Base::removed_from(is_subtree_root, old_ancestor, old_root);
    cancel_pending_stylesheet_processing();
    m_style_sheet_kept_while_disabled = nullptr;

    if (m_loaded_style_sheet) {
        // NB: We can't use `old_root` here. When this link element is nested
        //     inside a shadow tree within a larger removed subtree, `old_root`
        //     is the outer subtree's root, not the shadow root that actually
        //     contains our stylesheet. Use the sheet's own tracked owning
        //     root, which is the one whose style scope owns it.
        auto const& owning_roots = m_loaded_style_sheet->owning_documents_or_shadow_roots();
        VERIFY(owning_roots.size() == 1);
        auto& owning_root = **owning_roots.begin();
        auto& style_scope = [&owning_root] -> CSS::StyleScope& {
            if (auto* shadow_root = as_if<DOM::ShadowRoot>(owning_root))
                return shadow_root->style_scope();
            return as<DOM::Document>(owning_root).style_scope();
        }();

        style_scope.remove_a_css_style_sheet(*m_loaded_style_sheet);
        m_loaded_style_sheet = nullptr;
    }
}

void HTMLLinkElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);

    if (!m_loaded_style_sheet)
        return;

    auto const& owning_roots = m_loaded_style_sheet->owning_documents_or_shadow_roots();
    VERIFY(owning_roots.size() == 1);
    auto& owning_root = **owning_roots.begin();
    auto& source = [&owning_root] -> CSS::StyleScope& {
        if (auto* shadow_root = as_if<DOM::ShadowRoot>(owning_root))
            return shadow_root->style_scope();
        return as<DOM::Document>(owning_root).style_scope();
    }();
    source.move_sheet(*m_loaded_style_sheet, document_or_shadow_root_style_scope());
}

Utf16String HTMLLinkElement::media() const
{
    return get_attribute_value(HTML::AttributeNames::media);
}

RefPtr<CSS::StyleSheetState> HTMLLinkElement::sheet() const
{
    return m_loaded_style_sheet;
}

void HTMLLinkElement::finished_loading_critical_style_subresources(AnyFailed any_failed)
{
    // NB: The style sheet of an older fetch stays associated until a newer fetch's response is processed. That newer
    //     fetch owns the document load event delayer, so the old sheet's imports must not release it.
    if (m_loaded_style_sheet_fetch_generation != m_link_core.current_fetch_generation)
        return;

    m_document_load_event_delayer.clear();

    auto fetch_generation = exchange(m_fetch_generation_waiting_for_critical_subresources, {});
    if (!fetch_generation.has_value())
        return;

    queue_an_element_task(Task::Source::Networking, GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *this }, *fetch_generation, any_failed), [](auto& link, auto& fetch_generation, auto& any_failed) {
        if (fetch_generation != link->m_link_core.current_fetch_generation || !link->m_stylesheet_processing_pending)
            return;

        // 2. Fire an event named load at el.
        // INTEROP: Other browsers fire error instead when an import failed.
        auto event_name = any_failed == AnyFailed::Yes ? HTML::EventNames::error : HTML::EventNames::load;
        link->dispatch_event(create_event_for_element(*link, event_name));
        link->finish_processing_stylesheet_resource(fetch_generation);
    }));
}

bool HTMLLinkElement::has_loaded_icon() const
{
    return has_link_type(DOM::RustFFI::LINK_TYPE_ICON) && m_loaded_icon;
}

bool HTMLLinkElement::has_icon_keyword() const
{
    return has_link_type(DOM::RustFFI::LINK_TYPE_ICON);
}

// https://html.spec.whatwg.org/multipage/semantics.html#contributes-a-script-blocking-style-sheet
bool HTMLLinkElement::contributes_a_script_blocking_style_sheet() const
{
    // An element el in the context of a Document of an HTML parser or XML parser
    // contributes a script-blocking style sheet if all of the following are true:

    // el was created by that Document's parser.
    if (m_parser_document != &document())
        return false;

    // FIXME: el is either a style element or a link element that was an external resource link that contributes to the styling processing model when the el was created by the parser.

    // el's media attribute's value matches the environment.
    if (!CSS::RustMediaList::parse(attribute(AttributeNames::media).value_or({})).evaluate(document()))
        return false;

    // el's style sheet was enabled when the element was created by the parser.
    if (!m_was_enabled_when_created_by_parser)
        return false;

    // FIXME: The last time the event loop reached step 1, el's root was that Document.

    // The user agent hasn't given up on loading that particular style sheet yet.
    // A user agent may give up on loading a style sheet at any time.
    if (m_fetch_controller && m_fetch_controller->state() == Fetch::Infrastructure::FetchController::State::Terminated)
        return false;
    if (m_fetch_controller && m_fetch_controller->state() == Fetch::Infrastructure::FetchController::State::Aborted)
        return false;

    return true;
}

// AD-HOC: Once the document has been rendered, a style sheet that loads no longer stops it from rendering.
bool HTMLLinkElement::holds_first_rendering() const
{
    return !document().has_been_rendered();
}

bool HTMLLinkElement::is_implicitly_potentially_render_blocking() const
{
    // A link element of this type is implicitly potentially render-blocking if the element was created by its node document's parser.
    return &document() == m_parser_document;
}

bool HTMLLinkElement::rust_link_step(DOM::Node* node, DOM::RustFFI::LinkStep step, size_t argument)
{
    using enum DOM::RustFFI::LinkStep;
    auto& link = as<HTMLLinkElement>(*node);
    switch (step) {
    case CancelPendingStyleSheetProcessing:
        link.cancel_pending_stylesheet_processing();
        return false;
    case RemoveStyleSheetOfDisabledLink:
        if (!link.m_loaded_style_sheet)
            return false;
        link.document_or_shadow_root_style_scope().remove_a_css_style_sheet(*link.m_loaded_style_sheet);
        // AD-HOC: The link keeps the sheet aside while it's disabled, so that enabling it again before anything
        //         else about it changes puts the sheet back at once, rather than leaving the link without a sheet
        //         until a new fetch completes. Only a sheet from the link's latest fetch is kept.
        if (link.m_loaded_style_sheet_fetch_generation == link.m_link_core.current_fetch_generation)
            link.m_style_sheet_kept_while_disabled = link.m_loaded_style_sheet;
        link.m_loaded_style_sheet = nullptr;
        return false;
    case SetStyleSheetMedia:
        if (link.m_loaded_style_sheet)
            link.m_loaded_style_sheet->set_media(Utf16String::from_raw(argument));
        return false;
    case RestoreStyleSheetKeptWhileDisabled: {
        if (!link.m_style_sheet_kept_while_disabled)
            return false;
        auto sheet = link.m_style_sheet_kept_while_disabled.release_nonnull();
        if (argument == 0 || link.m_style_sheet_kept_while_disabled_fetch_generation != link.m_link_core.current_fetch_generation)
            return false;
        link.associate_style_sheet(sheet, sheet->is_origin_clean() ? CSS::StyleScope::OriginClean::Yes : CSS::StyleScope::OriginClean::No);
        return true;
    }
    case KeepStyleSheetKeptWhileDisabledForCurrentFetch:
        if (link.m_style_sheet_kept_while_disabled)
            link.m_style_sheet_kept_while_disabled_fetch_generation = link.m_link_core.current_fetch_generation;
        return false;
    case FetchNothing:
    case RemoveAssociatedStyleSheet:
    case DefaultFetchAndProcess:
    case FetchAndProcessDnsPrefetch:
    case FetchAndProcessPreconnect:
    case FetchAndProcessPreload:
    case FetchAndProcessModulePreload:
    case QueueErrorEventTask:
    case FetchAndProcessPrefetch:
        link.finish_fetching_and_processing_linked_resource(step, argument);
        return false;
    }
    VERIFY_NOT_REACHED();
}

// https://html.spec.whatwg.org/multipage/semantics.html#fetch-and-process-the-linked-resource
// NB: libweb_rust runs the steps up to the one that this takes, see Rust/src/html/link.rs.
void HTMLLinkElement::finish_fetching_and_processing_linked_resource(DOM::RustFFI::LinkStep step, size_t argument)
{
    // NB: Replacing a pending stylesheet must preserve its render-blocking entry even after the body was inserted.
    cancel_pending_stylesheet_processing(UnblockRendering::No);
    if (m_fetch_controller) {
        m_fetch_controller->stop_fetch();
        m_fetch_controller = nullptr;
        DOM::RustFFI::rust_html_script_blocking_style_sheet_set_remove(&document(), this);
    }

    using enum DOM::RustFFI::LinkStep;
    switch (step) {
    case FetchNothing:
        break;
    case RemoveAssociatedStyleSheet:
        remove_associated_css_style_sheet();
        break;
    case DefaultFetchAndProcess:
        web_html_link_element_default_fetch_and_process_the_linked_resource(*this);
        break;
    case FetchAndProcessDnsPrefetch:
        web_html_link_element_fetch_and_process_the_linked_dns_prefetch_resource(*this);
        break;
    case FetchAndProcessPreconnect:
        web_html_link_element_fetch_and_process_the_linked_preconnect_resource(*this);
        break;
    case FetchAndProcessPreload:
        web_html_link_element_fetch_and_process_the_linked_preload_resource(*this);
        break;
    case FetchAndProcessModulePreload:
        web_html_link_element_fetch_and_process_the_linked_modulepreload_resource(*this, static_cast<u8>(argument));
        break;
    case QueueErrorEventTask:
        queue_an_element_task(Task::Source::Networking, GC::create_function(GC::Heap::the(), GC::captures(*this, m_link_core.current_fetch_generation), [](auto& self, auto& fetch_generation) {
            // NB: The fetch can be superseded before this task runs.
            if (fetch_generation != self.m_link_core.current_fetch_generation)
                return;
            self.dispatch_event(create_event_for_element(self, HTML::EventNames::error));
        }));
        break;
    case FetchAndProcessPrefetch:
        // NB: A prefetch is a hint, which the user agent may ignore, as it does while speculative requests are off.
        if (ResourceLoader::may_make_speculative_request())
            web_html_link_element_fetch_and_process_the_linked_prefetch_resource(*this);
        break;
    default:
        VERIFY_NOT_REACHED();
    }

    if (document().is_render_blocking_element(*this)
        && (has_link_type(DOM::RustFFI::LINK_TYPE_ICON) || !has_link_type(DOM::RustFFI::LINK_TYPE_STYLESHEET) || !m_fetch_controller || !(is_potentially_render_blocking() || holds_first_rendering())
            || !CSS::RustMediaList::parse(media()).evaluate(document())))
        unblock_rendering();
}

// https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:linked-resource-fetch-setup-steps
bool HTMLLinkElement::stylesheet_linked_resource_fetch_setup_steps(Fetch::Infrastructure::Request& request)
{
    // NB: Rust checks the type attribute before the default fetch and process the linked resource steps.

    // 1. If el's disabled attribute is set, then return false.
    if (has_attribute(AttributeNames::disabled))
        return false;

    // 2. If el contributes a script-blocking style sheet, append el to its node document's script-blocking style sheet set.
    if (contributes_a_script_blocking_style_sheet())
        DOM::RustFFI::rust_html_script_blocking_style_sheet_set_append(&document(), this);

    // 3. If el's media attribute's value matches the environment and el is potentially render-blocking, then block rendering on el.
    auto media_matches_environment = CSS::RustMediaList::parse(media()).evaluate(document());
    if (media_matches_environment && is_potentially_render_blocking())
        block_rendering();

    // AD-HOC: A style sheet whose load starts before the first rendering of the document holds that rendering,
    //         whichever way the link was created and whether the body element exists or not. A page whose script
    //         links its style sheet would otherwise be rendered without it first, however fast the sheet loads.
    if (media_matches_environment && holds_first_rendering())
        document().add_render_blocking_element(*this);

    m_document_load_event_delayer.emplace(document(), DOM::DocumentLoadEventDelayerReason::StyleSheetRequest);

    // 4. If el is currently render-blocking, then set request's render-blocking to true.
    if (document().is_render_blocking_element(*this))
        request.set_render_blocking(true);

    // FIXME: We currently don't set the destination for stylesheets, so we do it here.
    //        File a spec issue that the destination for stylesheets is not actually set if the `as` attribute is missing.
    request.set_destination(Fetch::Infrastructure::Request::Destination::Style);

    // 5. Return true.
    return true;
}

Fetch::Infrastructure::FetchController* web_html_link_element_fetch(EnvironmentSettingsObject& settings_object, Fetch::Infrastructure::Request& request, GC::Cell& process_response_consume_body)
{
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { process_response_consume_body }), [](GC::Ref<GC::Cell>& steps, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto is_failure = body_bytes.has<Fetch::Infrastructure::FetchAlgorithms::ConsumeBodyFailureTag>();
        web_html_link_element_process_response_consume_body(steps, response, is_failure, body_bytes.get_pointer<Core::ImmutableBytes>());
    });
    return Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input))).ptr();
}

void web_html_link_element_set_fetch_controller(HTMLLinkElement& link, Fetch::Infrastructure::FetchController* controller)
{
    link.m_fetch_controller = controller;
}

bool web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(HTMLLinkElement& link, Fetch::Infrastructure::Request& request)
{
    return link.stylesheet_linked_resource_fetch_setup_steps(request);
}

void web_html_link_element_remove_associated_css_style_sheet(HTMLLinkElement& link)
{
    link.remove_associated_css_style_sheet();
}

void web_html_link_element_stop_blocking_on_style_sheet(HTMLLinkElement& link)
{
    link.stop_blocking_on_style_sheet();
}

void web_html_link_element_process_linked_resource(HTMLLinkElement& link, bool success, URL::FFI::RustUrl const* rust_request_url, Fetch::Infrastructure::ResponseView const& response, bool origin_clean, Core::ImmutableBytes const* body_bytes)
{
    URL::URL request_url;
    request_url.set_from_rust(*rust_request_url);
    link.process_linked_resource(success, request_url, response, origin_clean ? CSS::StyleScope::OriginClean::Yes : CSS::StyleScope::OriginClean::No, body_bytes);
}

// https://html.spec.whatwg.org/multipage/semantics.html#process-link-headers
void HTMLLinkElement::process_link_headers(DOM::Document& document, NonnullRefPtr<HTTP::HeaderList> response_header_list, URL::URL const& response_url, LinkHeaderPhase phase)
{
    web_html_process_link_headers(document, &response_header_list.leak_ref(), response_url.to_rust(), to_underlying(phase));
}

// https://html.spec.whatwg.org/multipage/semantics.html#process-the-linked-resource
void HTMLLinkElement::process_linked_resource(bool success, URL::URL const& request_url, Fetch::Infrastructure::ResponseView const& response, CSS::StyleScope::OriginClean origin_clean, Core::ImmutableBytes const* body_bytes)
{
    if (success)
        VERIFY(body_bytes);

    if (has_link_type(DOM::RustFFI::LINK_TYPE_ICON)) {
        ByteBuffer icon_bytes;
        if (success)
            icon_bytes = body_bytes->copy_to_byte_buffer().release_value_but_fixme_should_propagate_errors();
        process_icon_resource(success, request_url, response, move(icon_bytes));
    } else if (has_link_type(DOM::RustFFI::LINK_TYPE_STYLESHEET)) {
        process_stylesheet_resource(success, response, origin_clean, success ? body_bytes->bytes() : ReadonlyBytes {});
    }
}

// FIXME: Calculate size based on device pixel ratio
static constexpr Gfx::IntSize favicon_size { 32, 32 };

RefPtr<Gfx::Bitmap const> HTMLLinkElement::rasterize_svg_favicon(DecodedImageData const& image, CSS::PreferredColorScheme color_scheme)
{
    auto frame = image.vector_frame(favicon_size, color_scheme);
    if (!frame.has_value())
        return {};
    return frame->bitmap_sharing_pixels();
}

struct DecodedFavicon {
    NonnullRefPtr<Gfx::Bitmap const> bitmap;
    GC::Root<HTML::DecodedImageData> svg_image;
    CSS::PreferredColorScheme color_scheme { CSS::PreferredColorScheme::Auto };
};

static NonnullRefPtr<Core::Promise<DecodedFavicon>> decode_favicon(ReadonlyBytes favicon_data, URL::URL const& favicon_url, Optional<MimeSniff::MimeType> mime_type, GC::Ref<DOM::Document> document)
{
    auto promise = Core::Promise<DecodedFavicon>::construct();

    auto is_svg_icon = (mime_type.has_value() && mime_type.value().essence() == "image/svg+xml"sv) || favicon_url.basename().ends_with(".svg"sv);

    if (is_svg_icon) {
        SVG::decode_svg_image(document->page(), favicon_url, favicon_data)
            ->when_resolved([promise, document = GC::Root(document)](auto& image_data) {
                auto color_scheme = document->page().preferred_color_scheme();
                auto bitmap = HTMLLinkElement::rasterize_svg_favicon(*image_data, color_scheme);
                if (!bitmap) {
                    promise->reject(Error::from_string_view("Failed to get bitmap from SVG favicon"sv));
                    return;
                }
                promise->resolve({ bitmap.release_nonnull(), image_data, color_scheme });
            })
            .when_rejected([promise](Error& error) {
                promise->reject(move(error));
            });
        return promise;
    }

    auto on_failed_decode = [favicon_url, promise]([[maybe_unused]] Error& error) {
        dbgln_if(IMAGE_DECODER_DEBUG, "Failed to decode favicon {}: {}", favicon_url, error);
        promise->reject(move(error));
    };

    auto on_successful_decode = [document = GC::Root(document), promise](Web::Platform::DecodedImage& decoded_image) -> ErrorOr<void> {
        // NB: Only the first frame is used, so an animation the decoder opened is stopped right away.
        if (decoded_image.session_id != 0)
            Platform::ImageCodecPlugin::the().stop_animation_decode(decoded_image.session_id);
        auto favicon_bitmap = decoded_image.frames[0].bitmap;
        dbgln_if(IMAGE_DECODER_DEBUG, "Decoded favicon, {}", favicon_bitmap->size());

        promise->resolve({ favicon_bitmap.release_nonnull(), {} });
        return {};
    };

    (void)Platform::ImageCodecPlugin::the().decode_image(favicon_data, {}, move(on_successful_decode), move(on_failed_decode));

    return promise;
}

// AD-HOC: The spec is underspecified for fetching and processing rel="icon" See:
//         https://github.com/whatwg/html/issues/1769
void HTMLLinkElement::process_icon_resource(bool success, URL::URL const& request_url, Fetch::Infrastructure::ResponseView const& response, ByteBuffer body_bytes)
{
    if (!success)
        return;

    auto generation = m_link_core.current_fetch_generation;
    decode_favicon(body_bytes.span(), response.url().value_or(request_url), Fetch::Infrastructure::extract_mime_type(response.header_list()), document())
        ->when_resolved(GC::weak_callback(*this, [generation, request_url](HTMLLinkElement& element, DecodedFavicon& favicon) {
            if (element.m_link_core.current_fetch_generation != generation || !element.document().is_fully_active())
                return;

            element.m_loaded_icon = make<LoadedFavicon>(favicon.bitmap, request_url, favicon.svg_image.ptr(), favicon.color_scheme);
            element.document().check_favicon_after_loading_link_resource();
        }))
        .when_rejected(GC::weak_callback(*this, [generation](HTMLLinkElement& element, Error&) {
            if (element.m_link_core.current_fetch_generation != generation || !element.document().is_fully_active())
                return;

            element.m_loaded_icon.clear();
            element.document().check_favicon_after_loading_link_resource();
        }));
}

// An SVG favicon is rasterized in the page's preferred color scheme.
bool HTMLLinkElement::update_svg_icon_for_color_scheme()
{
    auto color_scheme = document().page().preferred_color_scheme();
    if (!m_loaded_icon || !m_loaded_icon->svg_image || m_loaded_icon->svg_color_scheme == color_scheme)
        return false;

    auto bitmap = rasterize_svg_favicon(*m_loaded_icon->svg_image, color_scheme);
    if (!bitmap)
        return false;
    m_loaded_icon->bitmap = bitmap.release_nonnull();
    m_loaded_icon->svg_color_scheme = color_scheme;
    return true;
}

// https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:process-the-linked-resource
void HTMLLinkElement::process_stylesheet_resource(bool success, Fetch::Infrastructure::ResponseView const& response, CSS::StyleScope::OriginClean origin_clean, ReadonlyBytes body_bytes)
{
    if (!document().is_fully_active())
        return;
    auto fetch_generation = m_link_core.current_fetch_generation;

    // 1. If the resource's Content-Type metadata is not text/css, then set success to false.
    Optional<StringView> mime_type_charset;
    auto extracted_mime_type = Fetch::Infrastructure::extract_mime_type(response.header_list());
    if (extracted_mime_type.has_value()) {
        if (auto charset = extracted_mime_type->parameters().get("charset"sv); charset.has_value())
            mime_type_charset = charset->bytes_as_string_view();
    }

    // Quirk: If the document has been set to quirks mode, has the same origin as the URL of the external resource,
    // and the Content-Type metadata of the external resource is not a supported style sheet type, the user agent
    // must instead assume it to be text/css.
    auto resource_url = response.url();
    auto assume_css_in_quirks_mode = document().in_quirks_mode() && resource_url.has_value()
        && document().origin().is_same_origin(resource_url->origin());
    // AD-HOC: A response without a valid Content-Type is used as CSS, matching other engines.
    if (extracted_mime_type.has_value() && extracted_mime_type->essence() != "text/css"sv && !assume_css_in_quirks_mode)
        success = false;

    // 2. If el no longer creates an external resource link that contributes to the styling processing model, or
    //    if, since the resource in question was fetched, it has become appropriate to fetch it again, then return.
    // NB: The "fetch it again" case is handled by the fetch generation check in
    //     default_fetch_and_process_linked_resource().

    // 3. If el has an associated CSS style sheet, remove the CSS style sheet.
    remove_associated_css_style_sheet();

    // 4. If success is true, then:
    if (success) {
        // 1. Create a CSS style sheet with the following properties:
        //        type
        //            text/css
        //        location
        //            response's URL list[0]
        //        owner node
        //            element
        //        media
        //            The media attribute of element.
        //        title
        //            The title attribute of element, if element is in a document tree, or the empty string otherwise.
        //        alternate flag
        //            Set if the link is an alternative style sheet and element's explicitly enabled is false; unset otherwise.
        //        origin-clean flag
        //            Set if the resource is CORS-same-origin; unset otherwise.
        //        parent CSS style sheet
        //        owner CSS rule
        //            null
        //        disabled flag
        //            Left at its default value.
        //        CSS rules
        //          Left uninitialized.
        //
        // The CSS environment encoding is the result of running the following steps: [CSSSYNTAX]
        //     1. If the element has a charset attribute, get an encoding from that attribute's value. If that succeeds, return the resulting encoding. [ENCODING]
        //     2. Otherwise, return the document's character encoding. [DOM]
        Optional<StringView> environment_encoding;
        if (auto charset = attribute(HTML::AttributeNames::charset); charset.has_value())
            environment_encoding = TextCodec::get_standardized_encoding(*charset);

        if (!environment_encoding.has_value() && document().encoding().has_value())
            environment_encoding = TextCodec::get_standardized_encoding(document().encoding().value());

        auto maybe_decoded_string = css_decode_bytes(environment_encoding, mime_type_charset, body_bytes);
        if (maybe_decoded_string.is_error()) {
            dbgln("Failed to decode CSS file: {}", response.url().value_or(URL::URL()));
            associate_empty_style_sheet(response, origin_clean);
            dispatch_event(create_event_for_element(*this, HTML::EventNames::error));
        } else {
            VERIFY(!response.url_list().is_empty());
            m_stylesheet_processing_pending = true;
            // The sheet's relative URLs resolve against the URL the sheet was fetched from, after any redirect; its
            // location stays the URL it was linked at.
            CSS::Parser::Parser::parse_stylesheet_off_thread(
                CSS::Parser::ParsingParams { document() }, maybe_decoded_string.release_value(),
                [link = GC::make_root(*this), loaded_document = GC::make_root(document()), fetch_generation = m_link_core.current_fetch_generation, location = response.url_list().first(), base_url = response.url_list().last(), origin_clean, referrer_policy = ReferrerPolicy::parse_a_referrer_policy_from_a_referrer_policy_header(*response.record())](CSS::Parser::RustStyleSheetParse parsed) mutable {
                    if (fetch_generation != link->m_link_core.current_fetch_generation || !link->m_stylesheet_processing_pending)
                        return;
                    // NB: An inactive document's element tasks cannot run. Release its result here.
                    if (&link->document() != loaded_document.ptr() || !loaded_document->is_fully_active()) {
                        DOM::RustFFI::rust_html_script_blocking_style_sheet_set_remove(loaded_document.ptr(), link.ptr());
                        link->cancel_pending_stylesheet_processing();
                        return;
                    }
                    // NB: The task's function keeps the element and the document alive as cells it holds, not as GC
                    //     roots: the roots of a function that died would keep them alive through the collection that
                    //     finds it dead.
                    link->queue_an_element_task(Task::Source::Networking,
                        GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { *link }, GC::Ref { *loaded_document }, fetch_generation, move(location), move(base_url), move(parsed), origin_clean, referrer_policy), [](auto& link, auto& loaded_document, auto& fetch_generation, auto& location, auto& base_url, auto& parsed, auto& origin_clean, auto& referrer_policy) {
                            if (fetch_generation != link->m_link_core.current_fetch_generation || !link->m_stylesheet_processing_pending)
                                return;
                            if (&link->document() != loaded_document.ptr() || !loaded_document->is_fully_active()
                                || !link->is_browsing_context_connected() || !link->has_link_type(DOM::RustFFI::LINK_TYPE_STYLESHEET)) {
                                DOM::RustFFI::rust_html_script_blocking_style_sheet_set_remove(loaded_document.ptr(), link.ptr());
                                link->finish_processing_stylesheet_resource(fetch_generation);
                                return;
                            }

                            // NB: The sheet records its referrer policy as it is created, before its imports start to load.
                            auto sheet = CSS::StyleSheetState::create(parsed.native_rules(), loaded_document.ptr(), {}, location, referrer_policy);
                            if (base_url != location)
                                sheet->set_base_url(move(base_url));
                            link->associate_style_sheet(*sheet, origin_clean);

                            // NB: The sheet has to be associated before its critical subresources (@import rules)
                            //     get fetched. Wait for them before firing load and unblocking scripts.
                            if (sheet->loading_state() == CSS::StyleSheetState::LoadingState::Loading) {
                                link->m_fetch_generation_waiting_for_critical_subresources = fetch_generation;
                                return;
                            }

                            // 2. Fire an event named load at el.
                            // INTEROP: Other browsers fire error instead when an import failed, including before the
                            //          sheet was associated with the link.
                            auto event_name = sheet->loading_state() == CSS::StyleSheetState::LoadingState::Error ? HTML::EventNames::error : HTML::EventNames::load;
                            link->dispatch_event(create_event_for_element(*link, event_name));
                            link->finish_processing_stylesheet_resource(fetch_generation);
                        }));
                });
            return;
        }
    }
    // 5. Otherwise, fire an event named error at el.
    else {
        associate_empty_style_sheet(response, origin_clean);
        dispatch_event(create_event_for_element(*this, HTML::EventNames::error));
    }

    finish_processing_stylesheet_resource(fetch_generation);
}

void HTMLLinkElement::remove_associated_css_style_sheet()
{
    if (!m_loaded_style_sheet)
        return;
    document_or_shadow_root_style_scope().remove_a_css_style_sheet(*m_loaded_style_sheet);
    m_loaded_style_sheet = nullptr;
}

void HTMLLinkElement::associate_style_sheet(CSS::StyleSheetState& sheet, CSS::StyleScope::OriginClean origin_clean)
{
    auto media = attribute(HTML::AttributeNames::media);
    auto title = in_a_document_tree() ? attribute(HTML::AttributeNames::title) : Optional<Utf16String> {};
    document_or_shadow_root_style_scope().initialize_a_css_style_sheet(
        sheet, this, media.has_value() ? media->utf16_view() : u""sv,
        title.has_value() ? title.release_value() : Utf16String {},
        (has_link_type(DOM::RustFFI::LINK_TYPE_ALTERNATE) && !(m_link_core.flags & DOM::RustFFI::LINK_EXPLICITLY_ENABLED)) ? CSS::StyleScope::Alternate::Yes : CSS::StyleScope::Alternate::No,
        origin_clean, nullptr, nullptr);
    m_loaded_style_sheet = sheet;
    m_loaded_style_sheet_fetch_generation = m_link_core.current_fetch_generation;

    // NB: Removing disabled explicitly enables the sheet, even if its title would disable it.
    if (m_link_core.flags & DOM::RustFFI::LINK_EXPLICITLY_ENABLED)
        sheet.set_disabled(false);
}

// AD-HOC: The spec creates no style sheet for a link whose resource failed to load, but all major engines associate an
//         empty one with it. Its origin-clean flag is still set only if the response was CORS-same-origin, which a
//         network error never is.
void HTMLLinkElement::associate_empty_style_sheet(Fetch::Infrastructure::ResponseView const& response, CSS::StyleScope::OriginClean origin_clean)
{
    // NB: A link that was removed while its resource was being fetched no longer contributes a style sheet.
    if (!is_browsing_context_connected())
        return;

    auto location = response.url_list().is_empty() ? document().encoding_parse_url(href()) : response.url_list().first();
    associate_style_sheet(*parse_css_stylesheet(CSS::Parser::ParsingParams { document() }, u""sv, move(location)), origin_clean);
}

void HTMLLinkElement::cancel_pending_stylesheet_processing(UnblockRendering unblock_rendering)
{
    m_fetch_generation_waiting_for_critical_subresources = {};
    if (!m_stylesheet_processing_pending && !m_document_load_event_delayer.has_value())
        return;
    m_stylesheet_processing_pending = false;
    stop_blocking_on_style_sheet(unblock_rendering);
}

void HTMLLinkElement::stop_blocking_on_style_sheet(UnblockRendering unblock_rendering)
{
    DOM::RustFFI::rust_html_script_blocking_style_sheet_set_remove(&document(), this);
    if (unblock_rendering == UnblockRendering::Yes)
        this->unblock_rendering();
    m_document_load_event_delayer.clear();
}

void HTMLLinkElement::finish_processing_stylesheet_resource(u64 fetch_generation)
{
    // NB: A load or error handler can start another fetch, which owns its own blocking state.
    if (fetch_generation != m_link_core.current_fetch_generation)
        return;

    // 6. If el contributes a script-blocking style sheet, then:
    if (DOM::RustFFI::rust_html_script_blocking_style_sheet_set_contains(&document(), this)) {
        // 1. Assert: el's node document's script-blocking style sheet set contains el.
        VERIFY(DOM::RustFFI::rust_html_script_blocking_style_sheet_set_contains(&document(), this));

        // 2. Remove el from its node document's script-blocking style sheet set.
        DOM::RustFFI::rust_html_script_blocking_style_sheet_set_remove(&document(), this);
    }

    // 7. Unblock rendering on el.
    unblock_rendering();

    m_stylesheet_processing_pending = false;

    if (m_loaded_style_sheet) {
        auto style_sheet_loading_state = m_loaded_style_sheet->loading_state();
        if (style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Loaded || style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Error) {
            finished_loading_critical_style_subresources(style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Error ? AnyFailed::Yes : AnyFailed::No);
        }
    } else {
        m_document_load_event_delayer.clear();
    }
}

// https://html.spec.whatwg.org/multipage/links.html#rel-icon:the-link-element-3
void HTMLLinkElement::load_fallback_favicon_if_needed(GC::Ref<DOM::Document> document)
{
    // NB: A headless page shows no favicon.
    if (document->page().client().is_headless())
        return;

    // In the absence of a link with the icon keyword, for Document objects whose URL's scheme is an HTTP(S) scheme,
    // user agents may instead run these steps in parallel:
    if (document->has_active_favicon())
        return;
    if (!document->url().scheme().is_one_of("http"sv, "https"sv))
        return;
    auto icon_link_elements = DOM::HTMLCollection::create(*document, DOM::HTMLCollection::Scope::Descendants, GC::create_function(GC::Heap::the(), [](DOM::Element const& element) {
        if (!is<HTMLLinkElement>(element))
            return false;

        return static_cast<HTMLLinkElement const&>(element).has_icon_keyword(); }), DOM::HTMLCollection::AttributeInvalidationType::None);
    if (icon_link_elements->length() != 0)
        return;

    // AD-HOC: Don't load fallback favicon for auxiliary browsing contexts (popup windows).
    // This matches the behavior observed in Chrome and Firefox, and avoids unnecessary network requests
    // that can interfere with Content Security Policy violation reporting.
    // See: https://github.com/whatwg/html/issues/12082
    if (auto browsing_context = document->browsing_context(); browsing_context->is_auxiliary())
        return;

    // 1. Let request be a new request whose URL is the URL record obtained by resolving the URL "/favicon.ico" against
    //    the Document object's URL, client is the Document object's relevant settings object, destination is "image",
    //    credentials mode is "include", and whose use-URL-credentials flag is set.
    auto favicon_url = URL::Parser::basic_parse("/favicon.ico"sv, document->url());
    if (!favicon_url.has_value())
        return;

    auto request = Fetch::Infrastructure::Request::create();
    request->set_url(favicon_url.release_value());
    request->set_client(document->relevant_settings_object().address());
    request->set_destination(Fetch::Infrastructure::Request::Destination::Image);
    request->set_credentials_mode(Fetch::Infrastructure::Request::CredentialsMode::Include);
    request->set_use_url_credentials(true);

    // 2. Fetch request, with processResponse set to the following steps given response response:
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::DeliverStreamToConsumerAgent };
    fetch_algorithms_input.process_response = GC::create_function(GC::Heap::the(), GC::captures(document, request), [](auto& document, auto& request, GC::Ref<Fetch::Infrastructure::ResponseView> response) {
        auto mime_type = Fetch::Infrastructure::extract_mime_type(response->header_list());
        auto icon_url = request->url();
        auto response_url = response->url().value_or(icon_url);

        auto process_body = GC::create_function(GC::Heap::the(), GC::captures(document, move(icon_url), move(response_url), move(mime_type)), [](auto& document, auto& icon_url, auto& response_url, auto& mime_type, ByteBuffer body) {
            decode_favicon(body, response_url, mime_type, document)
                ->when_resolved(GC::weak_callback(*document, [icon_url](DOM::Document& document, DecodedFavicon& favicon) {
                    auto navigable = document.navigable();
                    if (!navigable || !navigable->is_traversable() || !document.is_fully_active())
                        return;
                    if (document.has_active_favicon())
                        return;
                    if (favicon.svg_image)
                        document.set_fallback_svg_favicon(*favicon.svg_image, icon_url, favicon.color_scheme);
                    else
                        document.clear_fallback_svg_favicon();
                    navigable->page().client().page_did_change_favicon(document.id(), icon_url, *favicon.bitmap, FaviconChangeCause::Page);
                }));
        });
        auto process_body_error = GC::create_function(GC::Heap::the(), [](Streams::StreamError) {
        });

        // Check for failed favicon response
        if (!Fetch::Infrastructure::is_ok_status(response->status()) || !response->body()) {
            return;
        }

        // 1. Use response's unsafe response as an icon as if it had been declared using the icon keyword.
        if (auto body = response->unsafe_response()->body())
            body->fully_read(document->relevant_settings_object(), process_body, process_body_error, GC::Ref { document->relevant_settings_object() });
    });

    Fetch::Fetching::fetch(document->relevant_settings_object(), request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

}
