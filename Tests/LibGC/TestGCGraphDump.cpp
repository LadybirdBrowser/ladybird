/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <LibGC/Heap.h>
#include <LibTest/TestCase.h>

// The dump gives the frame of a function its size, and a function that was inlined into one no size.
[[gnu::noinline]] static size_t stack_frames_in_graph_dump(GC::Heap& heap)
{
    auto graph = heap.dump_graph();
    auto stack_frames = graph.get_array("stack_frames"sv);
    if (!stack_frames.has_value())
        return 0;

    size_t count = 0;
    stack_frames->for_each([&](AK::JsonValue const& frame) {
        if (frame.as_object().get_u64("size"sv).value_or(0) > 0)
            ++count;
    });
    return count;
}

// Each caller takes its own frame off the count, which also keeps its call from being a tail call.
[[gnu::noinline]] static size_t stack_frames_outside_inner_caller(GC::Heap& heap)
{
    return stack_frames_in_graph_dump(heap) - 1;
}

[[gnu::noinline]] static size_t stack_frames_outside_outer_caller(GC::Heap& heap)
{
    return stack_frames_outside_inner_caller(heap) - 1;
}

TEST_CASE(graph_dump_lists_each_frame_of_the_stack)
{
    GC::Heap heap([](auto&) { }, GC::Heap::BecomeThreadDefault::No);

    auto stack_frames = stack_frames_in_graph_dump(heap);
    EXPECT(stack_frames > 0);
    EXPECT_EQ(stack_frames_outside_outer_caller(heap), stack_frames);
}
