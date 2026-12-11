/*
 * Copyright (c) 2024, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Ptr.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/SVG/AttributeParsing.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>

namespace Web::SVG {

class SVGImageElement final
    : public SVGGraphicsElement {
    WEB_WRAPPABLE(SVGImageElement, SVGGraphicsElement);

public:
    virtual ~SVGImageElement() override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;

    // AD-HOC: The spec states that the x, y, width and height IDL attributes reflect the respective computed values and their
    //         corresponding presentation attributes but other browsers reflect the attribute values instead - see
    //         https://github.com/w3c/svgwg/issues/1153

    GC::Ptr<HTML::DecodedImageData> decoded_image_data() const;
    // How the image is fitted into the rectangle it's drawn in.
    SVG::PreserveAspectRatio preserve_aspect_ratio() const;

protected:
    explicit SVGImageElement(DOM::RustMadePrefix);
    virtual void visit_edges(Cell::Visitor&) override;
    virtual void adopted_from(DOM::Document&) override;

    void process_the_url(Optional<Utf16String> const& href);
    void fetch_the_document(URL::URL const& url);
    void fire_event_for_fetch(u64 fetch_id, Utf16FlyString const& event_name);
    void abandon_the_current_fetch();

private:
    virtual void finalize() override;

    GC::Ptr<HTML::SharedResourceRequest> resource_request() const { return static_cast<HTML::SharedResourceRequest*>(const_cast<void*>(m_image_provider_core.resource_request)); }
    void set_resource_request(GC::Ptr<HTML::SharedResourceRequest> request) { m_image_provider_core.resource_request = request.ptr(); }

    // NB: libweb_rust reads the image the element shows from this, see Rust/src/html/image_provider.rs.
    DOM::RustFFI::ImageProviderCore m_image_provider_core {};

    Optional<URL::URL> m_href;
    Optional<DOM::DocumentLoadEventDelayer> m_load_event_delayer;
    u64 m_current_fetch_id { 0 };

    struct PendingEvent {
        u64 fetch_id { 0 };
        Utf16FlyString event_name;
    };
    Optional<PendingEvent> m_pending_event;
    u64 m_current_event_task_id { 0 };
};

}
