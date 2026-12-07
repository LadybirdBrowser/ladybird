/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AddOnlyAtomicSet.h>
#include <AK/StackUnwinder.h>

// Each library that links a Rust crate whose code has frames of its own has a copy of that crate, and each copy adds
// its own walker.
static AddOnlyAtomicSet<AK::StackFrameWalker, 8> s_stack_frame_walkers;

extern "C" void ladybird_add_stack_frame_walker(AK::StackFrameWalker walker)
{
    s_stack_frame_walkers.add(walker);
}

// Each copy of a Rust crate that switches stacks adds the addresses of its own code.
static AddOnlyAtomicSet<FlatPtr, 8> s_stack_crossings;

extern "C" void ladybird_add_stack_crossing(FlatPtr return_address)
{
    s_stack_crossings.add(return_address);
}

namespace AK {

// A frame is no larger than the stack of a thread, which is usually 8 MiB.
static constexpr FlatPtr maximum_frame_size = 8 * MiB;

#if defined(AK_OS_MACOS) && ARCH(AARCH64)
static FlatPtr strip_pointer_authentication(FlatPtr address)
{
    register FlatPtr link_register asm("x30") = address;
    asm("xpaclri" : "+r"(link_register));
    return link_register;
}
#endif

bool StackFrameWalk::ask_walkers_for_caller(StackFrame& caller) const
{
    auto found = false;
    s_stack_frame_walkers.for_each([&](StackFrameWalker walker) {
        found = walker(m_program_counter, m_frame_pointer, m_read_words, m_reader_context, &caller);
        return found ? IterationDecision::Break : IterationDecision::Continue;
    });
    return found;
}

bool StackFrameWalk::read_frame_record(StackFrame& caller) const
{
    // The platform's code keeps its frame record at the frame pointer on AArch64 and x86-64, and ending at the frame
    // pointer on RISC-V.
#if ARCH(AARCH64) || ARCH(X86_64) || ARCH(RISCV64)
    constexpr FlatPtr size_of_record_below_frame_pointer = ARCH(RISCV64) ? 2 * sizeof(FlatPtr) : 0;
    FlatPtr record[2];
    if (!m_read_words(m_reader_context, m_frame_pointer - size_of_record_below_frame_pointer, record))
        return false;
    caller = { record[0], record[1] };
    return true;
#else
    (void)caller;
    return false;
#endif
}

bool StackFrameWalk::move_to_caller()
{
    if (!m_frame_pointer || m_frame_pointer % alignof(FlatPtr))
        return false;

    StackFrame caller;
    auto walker_knows_frame = ask_walkers_for_caller(caller);
    if (!walker_knows_frame && !read_frame_record(caller))
        return false;

    auto return_address = caller.return_address;
#if defined(AK_OS_MACOS) && ARCH(AARCH64)
    // Return addresses in system libraries may be pointer-authenticated.
    return_address = strip_pointer_authentication(return_address);
#endif
    if (!return_address)
        return false;

    // A frame that keeps its frame record below its frame pointer has the frame pointer of a caller that has nothing
    // below its own frame record. Only a frame that a walker knows does that, and never its caller as well.
    auto shares_frame_pointer_with_caller = walker_knows_frame && !m_shares_frame_pointer_with_callee && caller.previous_frame_pointer == m_frame_pointer;

    // The frame's call returns to the address after its program counter. The frame record of a frame in a call to another
    // stack that leads back to its own frame was overwritten.
    auto caller_is_on_another_stack = s_stack_crossings.contains(m_program_counter + 1) && caller.previous_frame_pointer != m_frame_pointer;

    // Stacks grow downwards on the supported architectures, so the frame pointer of any other caller on the same stack
    // is above the one of its callee, which also keeps a walk of overwritten frame records from going in circles. A
    // caller further above than a frame can be large is an overwritten frame record too.
    auto caller_is_outermost = caller.previous_frame_pointer == 0;
    auto step = caller.previous_frame_pointer - m_frame_pointer;
    if (!shares_frame_pointer_with_caller && !caller_is_outermost && !caller_is_on_another_stack && (caller.previous_frame_pointer <= m_frame_pointer || step > maximum_frame_size))
        return false;

    m_left_frame_of_walker = walker_knows_frame;
    m_moved_to_another_stack = caller_is_on_another_stack;
    m_shares_frame_pointer_with_callee = shares_frame_pointer_with_caller;
    m_frame_pointer = caller.previous_frame_pointer;
    // The caller is in the call that it made, just before the address that the call returns to, which is past the end
    // of the caller's function when the call is its last instruction.
    m_program_counter = return_address - 1;
    return true;
}

}
