/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/HTMLTrackElement.h>
#include <LibWeb/HTML/TextTrack.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track.rs.
void* web_rust_text_track_create(JSVM*, GC::Cell* track_element);
GC::Cell* web_rust_text_track_event_target(void* track);
TextTrackMode web_rust_text_track_mode(void* track);
TextTrack::ReadinessState web_rust_text_track_readiness_state(void* track);
void web_rust_text_track_set_id_kind_label_and_language(void* track, FlatPtr id, TextTrackKind, FlatPtr label, FlatPtr language);
}

static void* to_abi(TextTrack const* track)
{
    return const_cast<TextTrack*>(track);
}

GC::Ref<TextTrack> TextTrack::create(GC::Ptr<HTMLTrackElement> track_element)
{
    return *static_cast<TextTrack*>(web_rust_text_track_create(JS::HostABI::vm_to_abi(JS::VM::the()), track_element.ptr()));
}

GC::Ref<DOM::EventTarget> TextTrack::event_target() const
{
    return static_cast<DOM::EventTarget&>(*web_rust_text_track_event_target(to_abi(this)));
}

TextTrackMode TextTrack::mode() const
{
    return web_rust_text_track_mode(to_abi(this));
}

TextTrack::ReadinessState TextTrack::readiness_state() const
{
    return web_rust_text_track_readiness_state(to_abi(this));
}

void TextTrack::set_id_kind_label_and_language(Utf16String const& id, TextTrackKind kind, Utf16String const& label, Utf16String const& language)
{
    web_rust_text_track_set_id_kind_label_and_language(to_abi(this), id.raw_identity(), kind, label.raw_identity(), language.raw_identity());
}

}
