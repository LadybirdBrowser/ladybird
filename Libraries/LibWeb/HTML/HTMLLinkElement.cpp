/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/ScopeGuard.h>
#include <LibCore/ImmutableBytes.h>
#include <LibCore/Promise.h>
#include <LibFetch/ReferrerPolicy/AbstractOperations.h>
#include <LibGC/Heap.h>
#include <LibHTTP/HeaderList.h>
#include <LibTextCodec/Decoder.h>
#include <LibURL/URL.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Fetch/RustFFI.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/Favicon.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/StyleEngineRustFFI.h>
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
void web_html_process_link_headers(DOM::Document&, ReadonlySpan<Fetch::FFI::FfiHeader> response_header_list, URL::FFI::RustUrl const& response_url, u8 phase);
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
    visitor.visit(m_favicon);
    DOM::RustFFI::rust_html_trace_link_core(&m_link_core, reinterpret_cast<GCVisitor*>(&visitor));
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
    DOM::RustFFI::rust_dom_run_class_removing_steps(this, is_subtree_root, old_ancestor, &old_root);
}

void HTMLLinkElement::moved_from(IsSubtreeRoot is_subtree_root, GC::Ptr<Node> old_ancestor)
{
    Base::moved_from(is_subtree_root, old_ancestor);
    DOM::RustFFI::rust_dom_run_class_moving_steps(this, is_subtree_root, old_ancestor.ptr());
}

Utf16String HTMLLinkElement::media() const
{
    return get_attribute_value(HTML::AttributeNames::media);
}

void HTMLLinkElement::finished_loading_critical_style_subresources(AnyFailed any_failed)
{
    // NB: The style sheet of an older fetch stays associated until a newer fetch's response is processed. That newer
    //     fetch owns the document load event delayer, so the old sheet's imports must not release it.
    if (m_link_core.loaded_style_sheet_fetch_generation != m_link_core.current_fetch_generation)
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

GC::Ptr<Favicon> HTMLLinkElement::favicon() const
{
    return has_icon_keyword() ? m_favicon : nullptr;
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

void HTMLLinkElement::rust_link_step(DOM::Node* node, DOM::RustFFI::LinkStep step, size_t argument)
{
    using enum DOM::RustFFI::LinkStep;
    auto& link = as<HTMLLinkElement>(*node);
    switch (step) {
    case CancelPendingStyleSheetProcessing:
        link.cancel_pending_stylesheet_processing();
        return;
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
        return;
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
        DOM::RustFFI::rust_link_remove_associated_css_style_sheet(this);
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

    // NB: Processing the internal resource link of an expect link that is no style sheet link blocks and unblocks
    //     rendering on it, see Rust/src/html/link.rs.
    auto blocks_as_expect_link = (m_link_core.flags & DOM::RustFFI::LINK_EXPECT) && !has_link_type(DOM::RustFFI::LINK_TYPE_STYLESHEET);
    if (document().is_render_blocking_element(*this) && !blocks_as_expect_link
        && (has_link_type(DOM::RustFFI::LINK_TYPE_ICON) || !has_link_type(DOM::RustFFI::LINK_TYPE_STYLESHEET) || !m_fetch_controller || !(is_potentially_render_blocking() || holds_first_rendering())
            || !CSS::RustMediaList::parse(media()).evaluate(document())))
        unblock_rendering();
}

// https://html.spec.whatwg.org/multipage/links.html#link-type-stylesheet:linked-resource-fetch-setup-steps
bool HTMLLinkElement::stylesheet_linked_resource_fetch_setup_steps(bool& render_blocking)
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
    // NB: Rust sets the render-blocking of the request it builds.
    render_blocking = document().is_render_blocking_element(*this);

    // 5. Return true.
    return true;
}

void web_html_link_element_set_fetch_controller(HTMLLinkElement& link, Fetch::Infrastructure::FetchController* controller)
{
    link.m_fetch_controller = controller;
}

bool web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(HTMLLinkElement& link, bool* render_blocking)
{
    return link.stylesheet_linked_resource_fetch_setup_steps(*render_blocking);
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
    Vector<Fetch::FFI::FfiHeader> headers;
    headers.ensure_capacity(response_header_list->headers().size());
    for (auto const& header : *response_header_list)
        headers.unchecked_append({ header.name.bytes(), header.value.bytes() });
    web_html_process_link_headers(document, headers.span(), response_url.to_rust(), to_underlying(phase));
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

// AD-HOC: The spec is underspecified for fetching and processing rel="icon" See:
//         https://github.com/whatwg/html/issues/1769
void HTMLLinkElement::process_icon_resource(bool success, URL::URL const& request_url, Fetch::Infrastructure::ResponseView const& response, ByteBuffer body_bytes)
{
    if (!success)
        return;

    auto generation = m_link_core.current_fetch_generation;
    Favicon::decode(body_bytes.span(), request_url, response.url().value_or(request_url), Fetch::Infrastructure::extract_mime_type(response.header_list()), document())
        ->when_resolved(GC::weak_callback(*this, [generation](HTMLLinkElement& element, GC::Root<Favicon>& favicon) {
            if (element.m_link_core.current_fetch_generation != generation || !element.document().is_fully_active())
                return;

            element.m_favicon = favicon.ptr();
            element.document().update_favicon(FaviconChangeCause::Page);
        }))
        .when_rejected(GC::weak_callback(*this, [generation](HTMLLinkElement& element, Error&) {
            if (element.m_link_core.current_fetch_generation != generation || !element.document().is_fully_active())
                return;

            element.m_favicon = nullptr;
            element.document().update_favicon(FaviconChangeCause::Page);
        }));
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
    DOM::RustFFI::rust_link_remove_associated_css_style_sheet(this);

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
                            CSS::StyleEngineFFI::rust_link_associate_style_sheet(link.ptr(), sheet->native_sheet().handle(), origin_clean == CSS::StyleScope::OriginClean::Yes);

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

// AD-HOC: The spec creates no style sheet for a link whose resource failed to load, but all major engines associate an
//         empty one with it. Its origin-clean flag is still set only if the response was CORS-same-origin, which a
//         network error never is.
void HTMLLinkElement::associate_empty_style_sheet(Fetch::Infrastructure::ResponseView const& response, CSS::StyleScope::OriginClean origin_clean)
{
    // NB: A link that was removed while its resource was being fetched no longer contributes a style sheet.
    if (!is_browsing_context_connected())
        return;

    auto location = response.url_list().is_empty() ? document().encoding_parse_url(href()) : response.url_list().first();
    auto sheet = parse_css_stylesheet(CSS::Parser::ParsingParams { document() }, u""sv, move(location));
    CSS::StyleEngineFFI::rust_link_associate_style_sheet(this, sheet->native_sheet().handle(), origin_clean == CSS::StyleScope::OriginClean::Yes);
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

    if (auto const* sheet = static_cast<CSS::StyleSheetState const*>(DOM::RustFFI::rust_link_associated_css_style_sheet(this))) {
        auto style_sheet_loading_state = sheet->loading_state();
        if (style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Loaded || style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Error) {
            finished_loading_critical_style_subresources(style_sheet_loading_state == CSS::StyleSheetState::LoadingState::Error ? AnyFailed::Yes : AnyFailed::No);
        }
    } else {
        m_document_load_event_delayer.clear();
    }
}

}
