/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Forward.h>
#include <LibWeb/HTML/HTMLElement.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/media.html#the-track-element
// NB: The text track of the element keeps the state of its track processing model, which runs in
//     Bindings/Rust/src/html/text_track.rs. The element keeps the fetch of its track URL.
class HTMLTrackElement final : public HTMLElement {
    WEB_WRAPPABLE(HTMLTrackElement, HTMLElement);

public:
    GC::Ref<TextTrack> track() const { return *m_track; }
    virtual ~HTMLTrackElement() override;

    WebIDL::UnsignedShort ready_state();

    void fetch_the_track_url(Utf16String const& url, u64 src_generation);
    bool has_fetch_controller() const { return m_fetch_controller != nullptr; }
    void abort_the_fetch();

private:
    explicit HTMLTrackElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void visit_edges(Cell::Visitor&) override;

    // ^DOM::Element
    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void inserted() override;
    virtual void removed_from(IsSubtreeRoot, Node* old_ancestor, Node& old_root) override;
    virtual void moved_from(IsSubtreeRoot, GC::Ptr<Node> old_ancestor) override;

    void parent_changed(GC::Ptr<Node> old_parent);

    GC::Ptr<TextTrack> m_track;

    GC::Ptr<Fetch::Infrastructure::FetchAlgorithms> m_fetch_algorithms;
    GC::Ptr<Fetch::Infrastructure::FetchController> m_fetch_controller;
};

}
