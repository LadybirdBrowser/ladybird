/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Time.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibCompositing/DisplayList/DisplayListResources.h>
#include <LibGfx/DecodedImageFrame.h>
#include <LibGfx/Forward.h>
#include <LibGfx/Size.h>

namespace Compositor {

// A multi-frame image that advances by the clock, whatever the page's main thread is doing. The frames come straight
// from the image decoder of the page's process, a few at a time.
class AnimatedImage {
public:
    AK_ALLOC_WITH_KMALLOC;

    // How many frames the decoder is asked for at a time.
    static constexpr u32 FRAMES_PER_REQUEST = 4;

    AnimatedImage(Gfx::DecodedImageFrame first_frame, Compositing::ImageAnimation);

    // Has the image move through its frames from the time on, or stay on the frame it shows if there is none.
    void set_start_time(Optional<MonotonicTime>);

    // Whether the image still has frames to move through.
    bool is_animating(MonotonicTime now) const;
    u32 frame_index_at(MonotonicTime now) const;
    u32 loops_completed_at(MonotonicTime now) const;
    MonotonicTime next_frame_time_after(MonotonicTime now) const;
    // When the image is to be updated next, unless frames arrive before.
    Optional<MonotonicTime> next_update_time(MonotonicTime now) const;

    // Moves to the frame for the time, or as near it as the frames that have arrived allow. Returns whether the image
    // now shows another frame.
    bool advance_to(MonotonicTime now);
    Gfx::DecodedImageFrame const& shown_frame() const { return m_shown_frame; }
    u32 shown_frame_index() const { return m_shown_frame_index; }

    // The reduction of the image's size, see Gfx::reduced_size(), at which its frames have a pixel for each that it is
    // drawn on. An image that is drawn larger than before shows the frames it has until it gets those with more detail.
    void set_wanted_reduction_denominator(u8 denominator) { m_wanted_reduction_denominator = denominator; }

    // Whether the image stays on the frame it shows.
    bool has_nothing_more_to_show(MonotonicTime now) const;
    // The first of the frames to ask the decoder for next, if any.
    Optional<u32> next_frames_to_request(MonotonicTime now) const;
    // The frames come at the reduction that was wanted then.
    void did_request_frames(u32 start_frame_index);
    // Whether the image has every frame in the detail it wants, and so no more use for the decoder.
    bool has_all_frames() const;
    // Lets go of all frames but the one the image shows, and of what the decoder was asked for.
    void let_go_of_frames();

    // An image out of view pauses, and keeps its frames until the time, in case it comes into view again soon.
    MonotonicTime time_to_let_go_while_out_of_view(MonotonicTime now);
    void came_into_view(MonotonicTime now);

    // Takes the frames that the decoder was asked for, of which there are none if it could not decode them. Returns
    // whether any of them is one the image did not have.
    bool receive_frames(Vector<NonnullRefPtr<Gfx::Bitmap>>);
    // The decoder is gone, and with it the frames it was asked for, which another one may give.
    void lose_decoder(MonotonicTime now);

private:
    static constexpr u32 BUFFER_POOL_SIZE = 8;
    // An image whose frames a decoder was lost over this many times may be what it cannot take, so no other is asked.
    static constexpr u32 MAX_LOST_REQUESTS = 5;

    struct BufferSlot {
        Optional<u32> frame_index;
        Optional<Gfx::DecodedImageFrame> frame;
        u8 reduction_denominator { 1 };
        u64 generation { 0 };
    };

    struct TimelinePosition {
        u64 loops_completed { 0 };
        u32 frame_index { 0 };
        // When the frame ends, in milliseconds since the start of its loop.
        u64 frame_end_in_milliseconds { 0 };
        bool has_finished { false };
    };

    u32 frame_count() const { return m_frame_durations_in_milliseconds.size(); }
    TimelinePosition position_at(MonotonicTime now) const;
    BufferSlot* find_slot(u32 frame_index);
    bool has_frame(u32 frame_index, u8 coarsest_reduction_denominator) const;
    BufferSlot& oldest_slot();
    u32 frames_behind(u32 frame_index, u32 target_frame_index) const;

    Vector<u32> m_frame_durations_in_milliseconds;
    u64 m_loop_duration_in_milliseconds { 0 };
    u32 m_loop_count { 0 };

    Optional<MonotonicTime> m_start_time;

    Array<BufferSlot, BUFFER_POOL_SIZE> m_buffer_slots;
    u64 m_write_generation { 0 };
    Optional<u32> m_requested_start_frame_index;
    u8 m_requested_reduction_denominator { 1 };
    u8 m_wanted_reduction_denominator { 1 };
    u32 m_lost_requests { 0 };
    Optional<MonotonicTime> m_out_of_view_since;
    Optional<MonotonicTime> m_earliest_next_request_time;

    Gfx::IntSize m_size;
    Gfx::DecodedImageFrame m_shown_frame;
    u32 m_shown_frame_index { 0 };
    u8 m_shown_reduction_denominator { 1 };
};

}
