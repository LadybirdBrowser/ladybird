/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/TextTrackList.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track_list.rs.
void* web_rust_text_track_list_create(GC::Cell* media_element);
GC::Cell* web_rust_text_track_list_event_target(void* list);
}

static void* to_abi(TextTrackList const* list)
{
    return const_cast<TextTrackList*>(list);
}

GC::Ref<TextTrackList> TextTrackList::create(GC::Ptr<HTMLMediaElement> media_element)
{
    return *static_cast<TextTrackList*>(web_rust_text_track_list_create(media_element.ptr()));
}

GC::Ref<DOM::EventTarget> TextTrackList::event_target() const
{
    return static_cast<DOM::EventTarget&>(*web_rust_text_track_list_event_target(to_abi(this)));
}

}
