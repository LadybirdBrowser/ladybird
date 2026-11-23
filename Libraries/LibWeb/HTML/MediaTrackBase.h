/*
 * Copyright (c) 2025, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <AK/Utf16View.h>
#include <LibMedia/Track.h>
#include <LibWeb/Bindings/Wrappable.h>

namespace Web::HTML {

class MediaTrackBase : public Bindings::GCAllocatedWrappable {
    WEB_NON_IDL_WRAPPABLE(MediaTrackBase, Bindings::GCAllocatedWrappable);

public:
    virtual ~MediaTrackBase() override;

    HTMLMediaElement& media_element() const { return *m_media_element; }

    Media::Track const& track_in_playback_manager() const { return m_track_in_playback_manager; }

    Utf16String const& id() const { return m_id; }
    void set_id(Utf16View id) { m_id = Utf16String::from_utf16(id); }
    Utf16View kind() const { return Media::track_kind_to_string(m_kind); }
    void set_kind(Media::Track::Kind kind) { m_kind = kind; }
    Utf16String const& label() const { return m_label; }
    Utf16String const& language() const { return m_language; }

    GC::Ptr<MediaSourceExtensions::SourceBuffer> source_buffer() const { return m_source_buffer; }
    GC::Ptr<MediaSourceExtensions::SourceBuffer> source_buffer_in_attached_media_source() const;
    void set_source_buffer(Badge<MediaSourceExtensions::SourceBuffer>, MediaSourceExtensions::SourceBuffer& source_buffer) { m_source_buffer = source_buffer; }
    void clear_source_buffer(Badge<MediaSourceExtensions::MediaSource>) { m_source_buffer = nullptr; }

protected:
    MediaTrackBase(GC::Ref<HTMLMediaElement>, Media::Track const&);

    virtual void visit_edges(GC::Cell::Visitor&) override;

private:
    GC::Ref<HTMLMediaElement> m_media_element;

    Media::Track m_track_in_playback_manager;

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-id
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-id
    Utf16String m_id;

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-kind
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-kind
    Media::Track::Kind m_kind;

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-label
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-label
    Utf16String m_label;

    // https://html.spec.whatwg.org/multipage/media.html#dom-audiotrack-language
    // https://html.spec.whatwg.org/multipage/media.html#dom-videotrack-language
    Utf16String m_language;

    // https://w3c.github.io/media-source/#active-source-buffer-changes
    GC::Ptr<MediaSourceExtensions::SourceBuffer> m_source_buffer;
};

}
