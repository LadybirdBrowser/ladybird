/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackList.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track_list.rs.
void* web_rust_text_track_list_create(JSVM*, GC::Cell* media_element);
GC::Cell* web_rust_text_track_list_event_target(void* list);
void web_rust_text_track_list_add_track(JSVM*, void* list, void* track);
void web_rust_text_track_list_remove_track(JSVM*, void* list, void* track);
size_t web_rust_text_track_list_length(void* list);
void* web_rust_text_track_list_item(void* list, size_t index);
}

static void* to_abi(TextTrackList const* list)
{
    return const_cast<TextTrackList*>(list);
}

static JSVM* vm_abi()
{
    return JS::HostABI::vm_to_abi(JS::VM::the());
}

GC::Ref<TextTrackList> TextTrackList::create(GC::Ptr<HTMLMediaElement> media_element)
{
    return *static_cast<TextTrackList*>(web_rust_text_track_list_create(vm_abi(), media_element.ptr()));
}

GC::Ref<DOM::EventTarget> TextTrackList::event_target() const
{
    return static_cast<DOM::EventTarget&>(*web_rust_text_track_list_event_target(to_abi(this)));
}

void TextTrackList::add_track(GC::Ref<TextTrack> track)
{
    web_rust_text_track_list_add_track(vm_abi(), to_abi(this), track.ptr());
}

void TextTrackList::remove_track(GC::Ref<TextTrack> track)
{
    web_rust_text_track_list_remove_track(vm_abi(), to_abi(this), track.ptr());
}

size_t TextTrackList::length() const
{
    return web_rust_text_track_list_length(to_abi(this));
}

GC::Ref<TextTrack> TextTrackList::item(size_t index) const
{
    return *static_cast<TextTrack*>(web_rust_text_track_list_item(to_abi(this), index));
}

}
