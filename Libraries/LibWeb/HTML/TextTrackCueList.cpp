/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/HTML/TextTrack.h>
#include <LibWeb/HTML/TextTrackCueList.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/text_track_cue_list.rs.
void* web_rust_text_track_cue_list_create(JSVM*, GC::Cell* track, bool active_only);

// Declared in Bindings/Rust/src/html/text_track_cue_list.rs.
TextTrackCue const* const* web_html_text_track_list_of_cues(GC::Cell* track, size_t* count);
}

GC::Ref<TextTrackCueList> TextTrackCueList::create(GC::Ref<TextTrack> track, Subset subset)
{
    return GC::Ref { *static_cast<TextTrackCueList*>(web_rust_text_track_cue_list_create(JS::HostABI::vm_to_abi(JS::VM::the()), track.ptr(), subset == Subset::Active)) };
}

// The cues of the text track list of cues of the track, which a TextTrackCueList reads.
TextTrackCue const* const* web_html_text_track_list_of_cues(GC::Cell* track, size_t* count)
{
    auto cues = static_cast<TextTrack*>(track)->text_track_list_of_cues();
    *count = cues.size();
    static_assert(sizeof(GC::Ref<TextTrackCue>) == sizeof(TextTrackCue*));
    return reinterpret_cast<TextTrackCue const* const*>(cues.data());
}

}
