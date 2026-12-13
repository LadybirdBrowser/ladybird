/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2023, Srikavin Ramkumar <me@srikavin.me>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/OwnPtr.h>
#include <AK/Utf16View.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibHTTP/Forward.h>
#include <LibWeb/CSS/StyleScope.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/MimeSniff/MimeType.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/html_link_element.rs.
void web_html_link_element_set_fetch_controller(HTMLLinkElement&, Fetch::Infrastructure::FetchController*);
bool web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(HTMLLinkElement&, Fetch::Infrastructure::Request&);
void web_html_link_element_remove_associated_css_style_sheet(HTMLLinkElement&);
void web_html_link_element_stop_blocking_on_style_sheet(HTMLLinkElement&);
void web_html_link_element_process_linked_resource(HTMLLinkElement&, bool success, URL::FFI::RustUrl const* request_url, Fetch::Infrastructure::ResponseView const&, bool origin_clean, Core::ImmutableBytes const*);
}

class WEB_API HTMLLinkElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLLinkElement, HTMLElement);

public:
    virtual ~HTMLLinkElement() override;

    static bool rust_link_step(DOM::Node*, DOM::RustFFI::LinkStep, size_t argument);

    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<Node> old_ancestor) override;

    Utf16String rel() const { return get_attribute_value(HTML::AttributeNames::rel); }
    void set_rel(Utf16View value) { set_attribute_value(HTML::AttributeNames::rel, value); }
    Utf16String type() const { return get_attribute_value(HTML::AttributeNames::type); }
    void set_type(Utf16View value) { set_attribute_value(HTML::AttributeNames::type, value); }
    Utf16String href() const { return get_attribute_value(HTML::AttributeNames::href); }
    void set_href(Utf16View value) { set_attribute_value(HTML::AttributeNames::href, value); }

    bool has_loaded_icon() const;
    bool has_icon_keyword() const;

    struct LoadedFavicon {
        AK_ALLOC_WITH_KMALLOC;

        NonnullRefPtr<Gfx::Bitmap const> bitmap;
        Optional<URL::URL> url;
        GC::Ptr<DecodedImageData> svg_image;
        CSS::PreferredColorScheme svg_color_scheme { CSS::PreferredColorScheme::Auto };
    };
    Optional<LoadedFavicon const&> associated_favicon() const
    {
        if (m_loaded_icon)
            return *m_loaded_icon;
        return {};
    }
    bool update_svg_icon_for_color_scheme();
    static RefPtr<Gfx::Bitmap const> rasterize_svg_favicon(DecodedImageData const&, CSS::PreferredColorScheme);

    static void load_fallback_favicon_if_needed(GC::Ref<DOM::Document>);

    enum class LinkHeaderPhase : u8 {
        PreMedia,
        Media,
    };
    static void process_link_headers(DOM::Document&, NonnullRefPtr<HTTP::HeaderList> response_header_list, URL::URL const& response_url, LinkHeaderPhase);

    void set_parser_document(Badge<HTMLParser>, GC::Ref<DOM::Document> document) { m_parser_document = document; }
    void set_was_enabled_when_created_by_parser(Badge<HTMLParser>, bool was_enabled_when_created_by_parser) { m_was_enabled_when_created_by_parser = was_enabled_when_created_by_parser; }
    void set_parser_document(Badge<XMLParser>, GC::Ref<DOM::Document> document) { m_parser_document = document; }
    void set_was_enabled_when_created_by_parser(Badge<XMLParser>, bool was_enabled_when_created_by_parser) { m_was_enabled_when_created_by_parser = was_enabled_when_created_by_parser; }

    Utf16String media() const;

    RefPtr<CSS::StyleSheetState> sheet() const;

    enum class AnyFailed : u8 {
        No,
        Yes,
    };
    void finished_loading_critical_style_subresources(AnyFailed);

private:
    friend void web_html_link_element_set_fetch_controller(HTMLLinkElement&, Fetch::Infrastructure::FetchController*);
    friend bool web_html_link_element_stylesheet_linked_resource_fetch_setup_steps(HTMLLinkElement&, Fetch::Infrastructure::Request&);
    friend void web_html_link_element_remove_associated_css_style_sheet(HTMLLinkElement&);
    friend void web_html_link_element_stop_blocking_on_style_sheet(HTMLLinkElement&);
    friend void web_html_link_element_process_linked_resource(HTMLLinkElement&, bool success, URL::FFI::RustUrl const* request_url, Fetch::Infrastructure::ResponseView const&, bool origin_clean, Core::ImmutableBytes const*);

    explicit HTMLLinkElement(DOM::RustMadePrefix);

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void adopted_from(DOM::Document&) override;

    // ^HTMLElement
    virtual bool contributes_a_script_blocking_style_sheet() const final;
    virtual bool is_implicitly_potentially_render_blocking() const override;
    bool holds_first_rendering() const;

    void finish_fetching_and_processing_linked_resource(DOM::RustFFI::LinkStep, size_t argument);

    bool stylesheet_linked_resource_fetch_setup_steps(Fetch::Infrastructure::Request&);

    void process_linked_resource(bool success, URL::URL const& request_url, Fetch::Infrastructure::ResponseView const&, CSS::StyleScope::OriginClean, Core::ImmutableBytes const*);
    void process_icon_resource(bool success, URL::URL const& request_url, Fetch::Infrastructure::ResponseView const&, ByteBuffer);
    void process_stylesheet_resource(bool success, Fetch::Infrastructure::ResponseView const&, CSS::StyleScope::OriginClean, ReadonlyBytes);
    void remove_associated_css_style_sheet();
    void associate_style_sheet(CSS::StyleSheetState&, CSS::StyleScope::OriginClean);
    void associate_empty_style_sheet(Fetch::Infrastructure::ResponseView const&, CSS::StyleScope::OriginClean);
    void finish_processing_stylesheet_resource(u64 fetch_generation);
    enum class UnblockRendering : u8 {
        No,
        Yes,
    };
    void cancel_pending_stylesheet_processing(UnblockRendering = UnblockRendering::Yes);
    void stop_blocking_on_style_sheet(UnblockRendering = UnblockRendering::Yes);

    bool has_link_type(u8 link_type) const { return m_link_core.relationship & link_type; }

    DOM::RustFFI::LinkCore m_link_core {};

    GC::Ptr<Fetch::Infrastructure::FetchController> m_fetch_controller;
    Optional<DOM::DocumentLoadEventDelayer> m_document_load_event_delayer;

    OwnPtr<LoadedFavicon> m_loaded_icon;
    RefPtr<CSS::StyleSheetState> m_loaded_style_sheet;
    // The style sheet the link had when it was disabled, and the fetch generation then: enabling the link again before
    // it starts another fetch puts the sheet back.
    RefPtr<CSS::StyleSheetState> m_style_sheet_kept_while_disabled;
    u64 m_style_sheet_kept_while_disabled_fetch_generation { 0 };

    bool m_stylesheet_processing_pending { false };
    Optional<u64> m_fetch_generation_waiting_for_critical_subresources;
    u64 m_loaded_style_sheet_fetch_generation { 0 };

    bool m_was_enabled_when_created_by_parser { false };

    GC::Weak<DOM::Document> m_parser_document;
};

}
