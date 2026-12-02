/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/Vector.h>
#include <LibGC/Heap.h>
#include <LibTest/TestCase.h>

#if defined(TEST_RUNS_WEBASSEMBLY)
#    include <LibCore/Environment.h>
#    include <sys/wait.h>
#    include <unistd.h>
#endif

// The sizes of the stack frames that a dump of a heap's graph lists, from the innermost. The dump gives the frame of a
// function its size, and a function that was inlined into one no size.
static Vector<u64> sizes_of_stack_frames(JsonObject const& graph)
{
    Vector<u64> sizes;
    auto stack_frames = graph.get_array("stack_frames"sv);
    if (!stack_frames.has_value())
        return sizes;

    stack_frames->for_each([&](JsonValue const& frame) {
        auto size = frame.as_object().get_u64("size"sv).value_or(0);
        if (size > 0)
            sizes.append(size);
    });
    return sizes;
}

[[gnu::noinline]] static size_t stack_frames_in_graph_dump(GC::Heap& heap)
{
    return sizes_of_stack_frames(heap.dump_graph()).size();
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

#if defined(TEST_RUNS_WEBASSEMBLY)
// From Tests/LibWasm/Callback.
extern "C" void wasm_callback_test_run(void (*callback)());

// What a dump of the graph of the thread's heap from below WebAssembly code lists. The callback takes no captures.
static Vector<u64> s_frames_below_webassembly;

static void dump_graph_in_callback()
{
    s_frames_below_webassembly = sizes_of_stack_frames(GC::Heap::the().dump_graph());
}

// Whether a dump of a heap's graph from below WebAssembly code lists the frames of this function and of its callers,
// as a dump from this function does.
static bool graph_dump_below_webassembly_lists_the_frames_beyond_it(StringView jit_options)
{
    MUST(Core::Environment::set("LIBWASM_JIT"sv, jit_options, Core::Environment::Overwrite::Yes));

    GC::Heap heap([](auto&) { });

    auto frames = sizes_of_stack_frames(heap.dump_graph());
    wasm_callback_test_run(dump_graph_in_callback);
    auto const& frames_below_webassembly = s_frames_below_webassembly;

    // A dump lists the frames of the heap's own two functions first, and their sizes depend on what called them.
    static constexpr size_t FRAMES_OF_THE_HEAP = 2;
    auto lists_the_frames_beyond_it = frames.size() > FRAMES_OF_THE_HEAP && frames_below_webassembly.size() > frames.size();
    if (lists_the_frames_beyond_it) {
        auto frames_from_here = frames.span().slice(FRAMES_OF_THE_HEAP);
        lists_the_frames_beyond_it = frames_below_webassembly.span().slice_from_end(frames_from_here.size()) == frames_from_here;
    }
    if (!lists_the_frames_beyond_it)
        warnln("{} and {} below WebAssembly code", frames, frames_below_webassembly);
    return lists_the_frames_beyond_it;
}

// The engine reads how to run WebAssembly code once in a process, so each check has a process of its own.
template<typename Check>
static bool passes_in_child_process(Check check)
{
    auto pid = fork();
    VERIFY(pid >= 0);
    if (pid == 0)
        _exit(check() ? 0 : 1);
    int status;
    VERIFY(waitpid(pid, &status, 0) == pid);
    return WIFEXITED(status) && WEXITSTATUS(status) == 0;
}

TEST_CASE(graph_dump_below_the_webassembly_interpreter)
{
    EXPECT(passes_in_child_process([] { return graph_dump_below_webassembly_lists_the_frames_beyond_it("off"sv); }));
}

TEST_CASE(graph_dump_below_compiled_webassembly)
{
    EXPECT(passes_in_child_process([] { return graph_dump_below_webassembly_lists_the_frames_beyond_it("forced"sv); }));
}
#endif
