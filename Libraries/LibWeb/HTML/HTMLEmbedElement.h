/*
 * Copyright (c) 2020, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/CSS/Sizing.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/NavigableContainer.h>

namespace Web::HTML {

class HTMLEmbedElement final
    : public NavigableContainer {
    WEB_WRAPPABLE(HTMLEmbedElement, NavigableContainer);

public:
    virtual ~HTMLEmbedElement() override;

    CSS::SizeWithAspectRatio const& natural_size_of_content_document() const { return m_natural_size; }
    void set_natural_size_of_content_document(CSS::SizeWithAspectRatio const&);
    void rendering_changed();
    void ancestor_object_started_showing_fallback_content();

private:
    explicit HTMLEmbedElement(DOM::RustMadePrefix);

    virtual void visit_edges(Cell::Visitor&) override;
    virtual void initialize_element() override;
    virtual void adopted_from(DOM::Document&) override;
    virtual void post_connection() override;
    virtual void removed_from(IsSubtreeRoot, DOM::Node* old_ancestor, DOM::Node& old_root) override;
    virtual void attribute_changed(Utf16FlyString const&, Optional<Utf16String> const&, Optional<Utf16String> const&, Optional<Utf16FlyString> const&) override;
    virtual CSS::ElementBoxKind box_kind() const override;
    virtual void finalize() override;

    GC::Ptr<SharedResourceRequest> image_request() const { return static_cast<SharedResourceRequest*>(const_cast<void*>(m_image_provider_core.resource_request)); }
    GC::Ptr<DecodedImageData> image_data() const;

    void queue_setup_steps();
    bool is_potentially_active();
    void run_setup_steps(u64 generation);
    void handle_response(Fetch::Infrastructure::ResponseView&, u64 generation);
    void stop_loading();
    void update_representation();

    // NB: libweb_rust reads the image the element shows from this, see Rust/src/html/image_provider.rs.
    DOM::RustFFI::ImageProviderCore m_image_provider_core {};

    u64 m_setup_generation { 0 };
    bool m_was_rendered { false };
    CSS::SizeWithAspectRatio m_natural_size;
    GC::Ptr<DOM::DocumentObserver> m_document_observer;
    GC::Ptr<Fetch::Infrastructure::FetchController> m_fetch_controller;
    Optional<DOM::DocumentLoadEventDelayer> m_load_event_delayer;
};

}
