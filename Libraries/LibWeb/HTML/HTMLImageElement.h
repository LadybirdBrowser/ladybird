/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/OwnPtr.h>
#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibGC/Function.h>
#include <LibGfx/Forward.h>
#include <LibWeb/CSS/ElementBoxKind.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/DOM/ViewportClient.h>
#include <LibWeb/HTML/CORSSettingAttribute.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/LazyLoadingElement.h>
#include <LibWeb/HTML/SharedResourceRequest.h>
#include <LibWeb/Layout/ImageProvider.h>

namespace Web::HTML {

class HTMLImageElement;
// What decode() in Rust reads of an img element and its current request.
struct ImageDecodeFacts {
    GC::Ptr<SharedResourceRequest> shared_resource_request;
    bool node_document_is_fully_active;
    bool has_lazy_load_resumption_steps;
    u8 state;
    u32 serial;
};
extern "C" void web_html_image_element_decode_facts(HTMLImageElement const&, ImageDecodeFacts*);
extern "C" void web_html_image_element_wait_for_lazy_load(HTMLImageElement&, GC::Cell*);
// Defined in Bindings/Rust/src/html/html_image_element.rs.
extern "C" u64 web_rust_html_image_queue_continuation(DOM::Node*, DOM::RustFFI::ImageCore const*, DOM::RustFFI::ImageContinuation, DOM::RustFFI::ImageContinuationState const*);
extern "C" void web_html_image_element_when_fully_active(HTMLImageElement&, GC::Cell*, void (*steps)(void*));
extern "C" void web_html_image_element_fetch(HTMLImageElement&, SharedResourceRequest&, FlatPtr selected_source, u8 flags, bool for_environment);
extern "C" void web_html_image_element_defer_fetch(HTMLImageElement&, DOM::Document&, SharedResourceRequest&, FlatPtr selected_source, u8 flags, GC::Cell*, bool (*resume)(void*));

class HTMLImageElement final
    : public HTMLElement
    , public LazyLoadingElement<HTMLImageElement>
    , public Layout::ImageProvider
    , public DOM::ViewportClient {
    WEB_WRAPPABLE(HTMLImageElement, HTMLElement);
    LAZY_LOADING_ELEMENT(HTMLImageElement);

public:
    static double rust_image_step(DOM::Node*, DOM::RustFFI::ImageStep, size_t string, DOM::Node* other);
    static size_t rust_image_request_step(DOM::Node*, DOM::RustFFI::ImageRequestStep, void* request, size_t string, double number, DOM::Node* document);

    virtual ~HTMLImageElement() override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    // NB: The local names that attribute_changed() acts on beyond those of HTMLElement. libweb_rust leaves out the call
    //     for a name that neither it nor a base class acts on, see GC::CellConstructionHook in DOM/Node.h, so a name
    //     the override starts to act on must be added here.
    static constexpr auto own_attribute_change_step_names = to_array<StringView>({
        "alt"sv,
        "crossorigin"sv,
        "decoding"sv,
        "loading"sv,
        "referrerpolicy"sv,
        "sizes"sv,
        "src"sv,
        "srcset"sv,
        "usemap"sv,
    });

    Optional<Utf16String> alternative_text() const override
    {
        if (auto alt = get_attribute(HTML::AttributeNames::alt); alt.has_value())
            return alt.release_value();
        return {};
    }

    Utf16String alt() const { return get_attribute_value(HTML::AttributeNames::alt); }
    void set_alt(Utf16View alt) { set_attribute_value(HTML::AttributeNames::alt, alt); }

    WebIDL::UnsignedLong width() const;
    void set_width(WebIDL::UnsignedLong);

    WebIDL::UnsignedLong height() const;
    void set_height(WebIDL::UnsignedLong);

    unsigned natural_width() const;
    unsigned natural_height() const;

    int x() const;
    int y() const;

    // https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-complete
    bool complete() const;

    // https://html.spec.whatwg.org/multipage/embedded-content.html#dom-img-currentsrc
    Utf16String current_src() const;

    GC::Ptr<HTMLMapElement> associated_map_element();

    // The first img element in tree order that uses the image map the area element `area` belongs to, and matches the
    // predicate.
    static GC::Ptr<HTMLImageElement> first_associated_with_area(HTMLElement const& area, Function<bool(HTMLImageElement&)> const& predicate);
    static void repaint_images_associated_with_area(HTMLElement const& area);

    // https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
    void update_the_image_data(bool restart_the_animations = false, bool maybe_omit_events = false);

    // NB: The next update of the image data presents this resource instead of fetching the image.
    void set_resource_from_navigation_response(GC::Ref<SharedResourceRequest>);

    // https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attribute-source
    DOM::Element const& dimension_attribute_source() const;
    void set_dimension_attribute_source(DOM::Element const*);

    // https://html.spec.whatwg.org/multipage/images.html#img-req-state
    // The state of the current request, an IMAGE_REQUEST_STATE_*.
    u8 current_request_state() const { return current_request().state; }
    GC::Ptr<SharedResourceRequest> current_shared_resource_request() const;

    // https://html.spec.whatwg.org/multipage/embedded-content.html#allows-auto-sizes
    bool allows_auto_sizes() const;

    Optional<CSSPixels> concrete_object_size_width_if_rendered() const;

    // https://html.spec.whatwg.org/multipage/images.html#last-auto-sizes-width
    Optional<CSSPixels> last_auto_sizes_width() const { return m_last_auto_sizes_width; }
    void set_last_auto_sizes_width(CSSPixels width) const { m_last_auto_sizes_width = width; }

    // ^Layout::ImageProvider
    virtual bool is_image_pending() const override;

    virtual GC::Ptr<DecodedImageData> decoded_image_data() const override;
    virtual Optional<CSSPixels> intrinsic_width() const override;
    virtual Optional<CSSPixels> intrinsic_height() const override;
    virtual Optional<CSSPixelFraction> intrinsic_aspect_ratio() const override;

    virtual void visit_edges(Cell::Visitor&) override;

private:
    friend void web_html_image_element_decode_facts(HTMLImageElement const&, ImageDecodeFacts*);
    friend void web_html_image_element_wait_for_lazy_load(HTMLImageElement&, GC::Cell*);
    friend void web_html_image_element_when_fully_active(HTMLImageElement&, GC::Cell*, void (*steps)(void*));
    friend void web_html_image_element_fetch(HTMLImageElement&, SharedResourceRequest&, FlatPtr selected_source, u8 flags, bool for_environment);
    friend void web_html_image_element_defer_fetch(HTMLImageElement&, DOM::Document&, SharedResourceRequest&, FlatPtr selected_source, u8 flags, GC::Cell*, bool (*resume)(void*));

    // What libweb_rust keeps of the current request, an initial one before the img element has its current request.
    DOM::RustFFI::ImageRequestFacts const& current_request() const;
    bool current_request_is_available() const;

    CSSPixelSize density_corrected_natural_width_and_height() const;
    struct Dimensions {
        double width { 0 };
        double height { 0 };
    };
    Dimensions dimensions(DOM::UpdateLayoutReason) const;
    Dimensions determine_the_dimensions(Optional<CSSPixelSize> natural_dimensions, DOM::UpdateLayoutReason) const;

    explicit HTMLImageElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;

    virtual void adopted_from(DOM::Document&) override;
    virtual void inserted() override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<DOM::Node> old_ancestor) override;
    virtual void removed_from(IsSubtreeRoot, DOM::Node* old_ancestor, DOM::Node& old_root) override;
    virtual bool needs_preparation_for_style_computation() const override;
    virtual void prepare_for_style_computation() override;

    // https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attributes
    virtual bool supports_dimension_attributes() const override { return true; }

    virtual CSS::ElementBoxKind box_kind() const override;

    virtual void did_set_viewport_rect(CSSPixelRect const&) override;
    virtual void did_evaluate_media_queries() override;

    enum class LazyLoadOutcome {
        Resumed,
        Superseded,
    };
    void settle_decodes_waiting_for_lazy_load(LazyLoadOutcome);
    NonnullRefPtr<Fetch::Infrastructure::Request> create_image_fetch_request(Utf16String const& selected_source, u8 flags, bool for_environment);
    CORSSettingAttribute cors_setting() const { return static_cast<CORSSettingAttribute>(m_image_core.cors_setting); }
    void update_image_document_zoom();

    void create_alt_text_shadow_tree();
    void remove_alt_text_shadow_tree();
    void update_alt_text_shadow_tree();
    void set_needs_layout_update_or_repaint_after_image_data_change();
    void record_box_kind();

    // ^Layout::ImageProvider
    virtual DOM::Element const* element_showing_image() const override { return this; }

    Optional<DOM::DocumentLoadEventDelayer> m_load_event_delayer;

    GC::Ptr<DOM::DocumentObserver> m_document_observer;

    DOM::RustFFI::ImageCore m_image_core {};

    // https://html.spec.whatwg.org/multipage/images.html#last-auto-sizes-width
    // NB: Parsing a sizes attribute records this through a const img, so it is mutable.
    mutable Optional<CSSPixels> m_last_auto_sizes_width;

    GC::Ptr<SharedResourceRequest> m_resource_from_navigation_response;

    GC::Ptr<DOM::Text> m_alt_text_node;
    // The box kind last published for the image, which its box was built with unless it is marked to be built again.
    CSS::ElementBoxKind m_recorded_box_kind { CSS::ElementBoxKind::Image };

    CSSPixelSize m_last_seen_viewport_size;
    Optional<double> m_image_document_zoom_level;

    bool m_is_child_of_picture { false };

    // https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:dimension-attribute-source
    // Each img element has a dimension attribute source, which must initially be the img element itself.
    GC::Ptr<DOM::Element const> m_dimension_attribute_source;

    // NB: decode() calls on a deferred lazy image, which wait until its lazy load resumption steps run. Each is a cell
    //     of the Rust bindings, see Bindings/Rust/src/html/html_image_element.rs.
    Vector<GC::Ref<GC::Cell>> m_decodes_waiting_for_lazy_load;

    GC::Ptr<HTMLMapElement> m_cached_associated_map_element;
    Optional<u64> m_cached_associated_map_element_dom_tree_version;
};

}
