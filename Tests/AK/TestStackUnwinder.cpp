/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibTest/TestCase.h>

#include <AK/HashMap.h>
#include <AK/StackUnwinder.h>

// A stack that holds the words a test put on it at their addresses, and nothing that can be read anywhere else.
using Stack = HashMap<FlatPtr, FlatPtr>;

static bool read_stack(void* context, FlatPtr address, FlatPtr* words)
{
    auto const& stack = *static_cast<Stack const*>(context);
    auto first = stack.get(address);
    auto second = stack.get(address + sizeof(FlatPtr));
    if (!first.has_value() || !second.has_value())
        return false;
    words[0] = first.value();
    words[1] = second.value();
    return true;
}

// Puts the frame record of a frame of the platform's code on the stack.
static void put_frame_record(Stack& stack, FlatPtr frame_pointer, FlatPtr caller_frame_pointer, FlatPtr return_address)
{
    auto address = ARCH(RISCV64) ? frame_pointer - 2 * sizeof(FlatPtr) : frame_pointer;
    stack.set(address, caller_frame_pointer);
    stack.set(address + sizeof(FlatPtr), return_address);
}

// The code at the addresses from 0x1000 up to 0x2000 keeps its frame record four words below the frame pointer, where
// the platform's code keeps none.
static constexpr FlatPtr generated_code = 0x1000;
static constexpr FlatPtr native_code = 0x2000;

#if ARCH(AARCH64)
TEST_CASE(strip_pointer_authentication_from_return_addresses)
{
    register FlatPtr link_register asm("x30") = native_code;
    asm("paciasp" : "+r"(link_register));
    auto signed_address = link_register;
    EXPECT_EQ(AK::strip_pointer_authentication(signed_address), native_code);
    EXPECT_EQ(AK::strip_pointer_authentication(native_code), native_code);

    Stack stack;
    put_frame_record(stack, 0x8000, 0, signed_address);
    AK::StackFrameWalk walk { native_code, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), native_code - 1);
}
#endif

static void put_frame_record_of_generated_code(Stack& stack, FlatPtr frame_pointer, FlatPtr caller_frame_pointer, FlatPtr return_address)
{
    stack.set(frame_pointer - 4 * sizeof(FlatPtr), caller_frame_pointer);
    stack.set(frame_pointer - 3 * sizeof(FlatPtr), return_address);
}

static bool walk_frame_of_generated_code(FlatPtr program_counter, FlatPtr frame_pointer, AK::StackWordsReader read_words, void* reader_context, AK::StackFrame* caller)
{
    if (program_counter < generated_code || program_counter >= native_code)
        return false;
    FlatPtr record[2] { 0, 0 };
    (void)read_words(reader_context, frame_pointer - 4 * sizeof(FlatPtr), record);
    *caller = { record[0], record[1] };
    return true;
}

// The frames of the code at the addresses from 0x4000 up to 0x5000 are all 64 bytes, and return to 0x4444.
static bool walk_frame_of_other_generated_code(FlatPtr program_counter, FlatPtr frame_pointer, AK::StackWordsReader, void*, AK::StackFrame* caller)
{
    if (program_counter < 0x4000 || program_counter >= 0x5000)
        return false;
    *caller = { frame_pointer + 64, 0x4444 };
    return true;
}

// The walkers stay for as long as the process runs, so every test adds the ones it needs.
static void add_walkers()
{
    ladybird_add_stack_frame_walker(walk_frame_of_generated_code);
    ladybird_add_stack_frame_walker(walk_frame_of_other_generated_code);
}

#if !defined(AK_OS_WINDOWS)
struct NativeFrame {
    FlatPtr frame_pointer { 0 };
    FlatPtr return_address { 0 };
};

static bool read_own_stack(void*, FlatPtr address, FlatPtr* words)
{
    __builtin_memcpy(words, reinterpret_cast<void const*>(address), 2 * sizeof(FlatPtr));
    return true;
}

// Each function notes its own frame, and adds to what its callee returns so that the call is no tail call.
[[gnu::noinline]] static size_t innermost_function(Array<NativeFrame, 3>& frames, Array<NativeFrame, 3>& callers)
{
    frames[0] = { bit_cast<FlatPtr>(__builtin_frame_address(0)), bit_cast<FlatPtr>(__builtin_return_address(0)) };

    AK::StackFrameWalk walk { 0, frames[0].frame_pointer, read_own_stack, nullptr };
    size_t caller_count = 0;
    for (auto& caller : callers) {
        if (!walk.move_to_caller())
            break;
        caller = { walk.frame_pointer(), walk.program_counter() + 1 };
        ++caller_count;
    }
    return caller_count;
}

[[gnu::noinline]] static size_t middle_function(Array<NativeFrame, 3>& frames, Array<NativeFrame, 3>& callers)
{
    frames[1] = { bit_cast<FlatPtr>(__builtin_frame_address(0)), bit_cast<FlatPtr>(__builtin_return_address(0)) };
    return innermost_function(frames, callers) + 1;
}

[[gnu::noinline]] static size_t outermost_function(Array<NativeFrame, 3>& frames, Array<NativeFrame, 3>& callers)
{
    frames[2] = { bit_cast<FlatPtr>(__builtin_frame_address(0)), bit_cast<FlatPtr>(__builtin_return_address(0)) };
    return middle_function(frames, callers) + 1;
}

TEST_CASE(walk_follows_the_frame_records_of_the_platforms_code)
{
    Array<NativeFrame, 3> frames;
    Array<NativeFrame, 3> callers;
    EXPECT_EQ(outermost_function(frames, callers), 5u);

    EXPECT_EQ(callers[0].return_address, frames[0].return_address);
    EXPECT_EQ(callers[0].frame_pointer, frames[1].frame_pointer);
    EXPECT_EQ(callers[1].return_address, frames[1].return_address);
    EXPECT_EQ(callers[1].frame_pointer, frames[2].frame_pointer);
    EXPECT_EQ(callers[2].return_address, frames[2].return_address);
    EXPECT(callers[2].frame_pointer > frames[2].frame_pointer);
}
#endif

TEST_CASE(walk_asks_the_walkers_before_it_reads_a_frame_record)
{
    add_walkers();

    Stack stack;
    put_frame_record_of_generated_code(stack, 0x8000, 0x9000, native_code + 4);
    // What the frame of generated code has where the platform's code keeps a frame record.
    put_frame_record(stack, 0x8000, 0xdead0, 0xbad);
    put_frame_record(stack, 0x9000, 0xa000, 0x3004);

    AK::StackFrameWalk walk { generated_code + 4, 0x8000, read_stack, &stack };
    EXPECT(!walk.left_frame_of_walker());
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), native_code + 3);
    EXPECT_EQ(walk.frame_pointer(), 0x9000u);
    EXPECT(walk.left_frame_of_walker());
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x3003u);
    EXPECT_EQ(walk.frame_pointer(), 0xa000u);
    EXPECT(!walk.left_frame_of_walker());

    // No frame record can be read at the last frame.
    EXPECT(!walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x3003u);
    EXPECT_EQ(walk.frame_pointer(), 0xa000u);
}

TEST_CASE(walk_asks_every_walker)
{
    add_walkers();

    Stack stack;
    AK::StackFrameWalk walk { 0x4004, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x4443u);
    EXPECT_EQ(walk.frame_pointer(), 0x8040u);
}

TEST_CASE(frame_that_a_walker_knows_may_share_the_frame_pointer_of_its_caller)
{
    add_walkers();

    Stack stack;
    put_frame_record_of_generated_code(stack, 0x8000, 0x8000, native_code + 4);
    put_frame_record(stack, 0x8000, 0x9000, 0x3004);

    AK::StackFrameWalk walk { generated_code + 4, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), native_code + 3);
    EXPECT_EQ(walk.frame_pointer(), 0x8000u);
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x3003u);
    EXPECT_EQ(walk.frame_pointer(), 0x9000u);
}

TEST_CASE(walk_ends_where_two_frames_in_a_row_share_the_frame_pointer_of_their_callers)
{
    add_walkers();

    // A frame of generated code that names itself as its caller.
    Stack stack;
    put_frame_record_of_generated_code(stack, 0x8000, 0x8000, generated_code + 4);

    AK::StackFrameWalk walk { generated_code + 4, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), generated_code + 3);
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_where_a_frame_of_the_platforms_code_shares_the_frame_pointer_of_its_caller)
{
    Stack stack;
    put_frame_record(stack, 0x8000, 0x8000, 0x3004);

    AK::StackFrameWalk walk { native_code + 4, 0x8000, read_stack, &stack };
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_where_a_caller_is_below_its_callee)
{
    add_walkers();

    Stack stack;
    put_frame_record_of_generated_code(stack, 0x8000, 0x7000, native_code + 4);
    put_frame_record(stack, 0x8000, 0x7000, 0x3004);

    AK::StackFrameWalk walk_from_generated_code { generated_code + 4, 0x8000, read_stack, &stack };
    EXPECT(!walk_from_generated_code.move_to_caller());
    AK::StackFrameWalk walk_from_native_code { native_code + 4, 0x8000, read_stack, &stack };
    EXPECT(!walk_from_native_code.move_to_caller());
}

TEST_CASE(walk_ends_where_a_caller_is_further_above_than_a_frame_can_be_large)
{
    Stack stack;
    put_frame_record(stack, 0x8000, 0x8000 + 8 * MiB, 0x3004);
    put_frame_record(stack, 0x8000 + 8 * MiB, 0x8000 + 16 * MiB + 16, 0x3008);

    AK::StackFrameWalk walk { native_code + 4, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.frame_pointer(), 0x8000 + 8 * MiB);
    EXPECT(!walk.move_to_caller());
}

// The code at 0x6000 calls functions on another stack than its own, and those calls return to 0x6004.
static constexpr FlatPtr stack_crossing = 0x6004;

TEST_CASE(walk_follows_a_stack_crossing_to_a_caller_at_any_address)
{
    ladybird_add_stack_crossing(stack_crossing);

    // A function that the code at 0x6000 called, which has a caller below it.
    Stack stack;
    put_frame_record(stack, 0x6800, 0x8000, stack_crossing);
    put_frame_record(stack, 0x8000, 0x7000, 0x3004);
    put_frame_record(stack, 0x7000, 0x7800, 0x3008);

    AK::StackFrameWalk walk { native_code + 4, 0x6800, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), stack_crossing - 1);
    EXPECT(!walk.moved_to_another_stack());
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x3003u);
    EXPECT_EQ(walk.frame_pointer(), 0x7000u);
    EXPECT(walk.moved_to_another_stack());
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.frame_pointer(), 0x7800u);
    EXPECT(!walk.moved_to_another_stack());

    // One whose caller is further above than a frame can be large.
    Stack stack_with_caller_far_above;
    put_frame_record(stack_with_caller_far_above, 0x6800, 0x8000, stack_crossing);
    put_frame_record(stack_with_caller_far_above, 0x8000, 0x8000 + 16 * MiB, 0x3004);

    AK::StackFrameWalk walk_up { native_code + 4, 0x6800, read_stack, &stack_with_caller_far_above };
    EXPECT(walk_up.move_to_caller());
    EXPECT(walk_up.move_to_caller());
    EXPECT_EQ(walk_up.frame_pointer(), 0x8000 + 16 * MiB);
    EXPECT(walk_up.moved_to_another_stack());
}

TEST_CASE(walk_ends_where_a_stack_crossing_leads_back_to_its_own_frame)
{
    ladybird_add_stack_crossing(stack_crossing);

    Stack stack;
    put_frame_record(stack, 0x6800, 0x8000, stack_crossing);
    put_frame_record(stack, 0x8000, 0x8000, stack_crossing);

    AK::StackFrameWalk walk { native_code + 4, 0x6800, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_where_other_code_of_a_stack_crossing_has_a_caller_below_it)
{
    ladybird_add_stack_crossing(stack_crossing);

    // A function that returns to the code at 0x6000 after its call of a function on another stack.
    Stack stack;
    put_frame_record(stack, 0x6800, 0x8000, stack_crossing + 4);
    put_frame_record(stack, 0x8000, 0x7000, 0x3004);

    AK::StackFrameWalk walk { native_code + 4, 0x6800, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_after_the_outermost_caller)
{
    Stack stack;
    put_frame_record(stack, 0x8000, 0, 0x3004);

    AK::StackFrameWalk walk { native_code + 4, 0x8000, read_stack, &stack };
    EXPECT(walk.move_to_caller());
    EXPECT_EQ(walk.program_counter(), 0x3003u);
    EXPECT_EQ(walk.frame_pointer(), 0u);
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_at_a_frame_pointer_that_is_not_aligned)
{
    Stack stack;
    put_frame_record(stack, 0x8001, 0x9000, 0x3004);

    AK::StackFrameWalk walk { native_code + 4, 0x8001, read_stack, &stack };
    EXPECT(!walk.move_to_caller());
}

TEST_CASE(walk_ends_at_a_frame_that_returns_nowhere)
{
    Stack stack;
    put_frame_record(stack, 0x8000, 0x9000, 0);

    AK::StackFrameWalk walk { native_code + 4, 0x8000, read_stack, &stack };
    EXPECT(!walk.move_to_caller());
}
