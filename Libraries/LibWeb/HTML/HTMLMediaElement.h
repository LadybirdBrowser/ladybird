/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2023-2026, Tim Flynn <trflynn89@ladybird.org>
 * Copyright (c) 2025-2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLMediaElementInlines.h>

namespace Web::HTML {

class HTMLMediaElement : public HTMLElement {
    WEB_WRAPPABLE(HTMLMediaElement, HTMLElement);

    // NB: This is the first member, so that it starts right after the HTMLElement base, where libweb_rust finds it, see
    //     Rust/src/html/media.rs.
    DOM::RustFFI::MediaCore m_media_core {
        .current_src = {},
        .official_playback_position = 0,
        .official_playback_position_task_generation = 0,
        .last_known_current_playback_position = NAN,
        .last_time_update_event_time_ns = -1,
        .last_progress_event_time_ns = -1,
        .default_playback_start_position = 0,
        .duration = NAN,
        .default_playback_rate = 1.0,
        .playback_rate = 1.0,
        .volume = 1.0,
        .timeline_offset = NAN,
        .playback_manager = {},
        .flags = DOM::RustFFI::MEDIA_INITIAL_FLAGS,
        .source_selection_wait_count = 0,
        .source_candidate = {},
        .node_before_pointer = {},
        .source_selection = 0,
        .network_state = DOM::RustFFI::NETWORK_EMPTY,
        .ready_state = DOM::RustFFI::HAVE_NOTHING,
        .error_code = DOM::RustFFI::MEDIA_ERROR_NONE,
        .error = {},
        .audio_tracks = {},
        .video_tracks = {},
        .text_tracks = {},
        .assigned_media_provider_object = {},
        .attached_media_source = {},
        .assigned_media_provider_object_kind = DOM::RustFFI::MediaProviderKind::None,
        .state = nullptr,
        .document_observer = {},
        .presentation = nullptr,
    };

public:
    virtual ~HTMLMediaElement() override;

    virtual bool is_focusable() const override
    {
        return meets_focusable_area_rendering_requirements();
    }

protected:
    explicit HTMLMediaElement(DOM::RustMadePrefix);

    virtual void initialize_element() override;
    virtual void finalize() override;
    virtual void visit_edges(Cell::Visitor&) override;

    virtual void attribute_changed(Utf16FlyString const& name, Optional<Utf16String> const& old_value, Optional<Utf16String> const& value, Optional<Utf16FlyString> const& namespace_) override;
    virtual void removed_from(IsSubtreeRoot, DOM::Node* old_ancestor, DOM::Node& old_root) override;
    virtual void adopted_from(DOM::Document&) override;
    virtual void children_changed(ChildrenChangedMetadata const& metadata) override;
};

}
