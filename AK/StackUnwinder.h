/*
 * Copyright (c) 2024, Sönke Holz <sholz8530@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>

namespace AK {

inline FlatPtr strip_pointer_authentication(FlatPtr address)
{
#if ARCH(AARCH64)
    register FlatPtr link_register asm("x30") = address;
    asm("xpaclri" : "+r"(link_register));
    return link_register;
#else
    return address;
#endif
}

// A frame record, in the order that the platform's code keeps one. Rust walkers fill this in, so update the layout
// assertions in AK/Rust/src/stack.rs when changing it.
struct StackFrame {
    FlatPtr previous_frame_pointer;
    FlatPtr return_address;
};

static_assert(sizeof(StackFrame) == 2 * sizeof(FlatPtr));
static_assert(alignof(StackFrame) == alignof(FlatPtr));
static_assert(offsetof(StackFrame, previous_frame_pointer) == 0);
static_assert(offsetof(StackFrame, return_address) == sizeof(FlatPtr));

// Reads the two words at `address` into `words`, and returns false where it cannot. `context` is the reader's own.
using StackWordsReader = bool (*)(void* context, FlatPtr address, FlatPtr* words);

// Finds the caller of a frame whose code keeps the frame record somewhere else than the platform's code does, as code
// that is generated at run time may. Returns false for a frame of code it does not know. It may run in the signal
// handler of a crashed process, with any program counter and frame pointer, so it neither allocates nor takes a lock,
// and it reads memory only with `read_words`.
using StackFrameWalker = bool (*)(FlatPtr program_counter, FlatPtr frame_pointer, StackWordsReader read_words, void* reader_context, StackFrame* caller);

// A walk up a stack, from a frame to the frame that called it. It may run in the signal handler of a crashed process,
// so it only reads memory, and only with its reader.
class StackFrameWalk {
public:
    StackFrameWalk(FlatPtr program_counter, FlatPtr frame_pointer, StackWordsReader read_words, void* reader_context)
        : m_program_counter(program_counter)
        , m_frame_pointer(frame_pointer)
        , m_read_words(read_words)
        , m_reader_context(reader_context)
    {
    }

    // Where the frame runs: where it stopped, for the frame that the walk starts at, and in its call for a caller.
    FlatPtr program_counter() const { return m_program_counter; }
    FlatPtr frame_pointer() const { return m_frame_pointer; }

    // Whether a stack frame walker knew the frame that the walk last left.
    bool left_frame_of_walker() const { return m_left_frame_of_walker; }

    // Whether the walk last moved to a caller on another stack, which may be at any address.
    bool moved_to_another_stack() const { return m_moved_to_another_stack; }

    // Moves to the caller of the frame. The outermost caller has no frame pointer. Returns false where the caller
    // cannot be told.
    bool move_to_caller();

private:
    bool ask_walkers_for_caller(StackFrame& caller) const;
    bool read_frame_record(StackFrame& caller) const;

    FlatPtr m_program_counter { 0 };
    FlatPtr m_frame_pointer { 0 };
    StackWordsReader m_read_words { nullptr };
    void* m_reader_context { nullptr };
    bool m_left_frame_of_walker { false };
    bool m_moved_to_another_stack { false };
    bool m_shares_frame_pointer_with_callee { false };
};

}

// Adding a walker a second time does nothing.
extern "C" void ladybird_add_stack_frame_walker(AK::StackFrameWalker);

// Marks the frames that are in a call that returns to `return_address` as frames whose frame record leads to a caller on
// another stack, which may be at any address. Adding an address a second time does nothing.
extern "C" void ladybird_add_stack_crossing(FlatPtr return_address);
