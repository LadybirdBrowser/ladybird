/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Noncopyable.h>
#include <AK/Platform.h>
#include <LibCore/Environment.h>
#include <LibJS/Runtime/GlobalObject.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Script.h>
#include <LibTest/TestCase.h>
#include <libunwind.h>

#if ARCH(AARCH64)
static constexpr unw_regnum_t frame_pointer_register = UNW_AARCH64_FP;
#elif ARCH(X86_64)
static constexpr unw_regnum_t frame_pointer_register = UNW_X86_64_RBP;
#endif

extern "C" {
// The interpreter and its variant that collects feedback are assembly. Only their addresses are used here.
void js_interpreter();
void js_interpreter_profiling();
}

// The unwinder's cursor at the frame that has `frame_pointer` and runs the code at `program_counter`, beside the context
// that the cursor was made from, which has to stay for as long as the cursor is used.
struct FrameCursor {
    AK_MAKE_NONCOPYABLE(FrameCursor);
    AK_MAKE_NONMOVABLE(FrameCursor);

public:
    FrameCursor(FlatPtr program_counter, FlatPtr frame_pointer)
    {
        unw_getcontext(&context);
        unw_init_local(&cursor, &context);
        unw_set_reg(&cursor, frame_pointer_register, frame_pointer);
        unw_set_reg(&cursor, UNW_REG_IP, program_counter);
    }

    unw_context_t context;
    unw_cursor_t cursor;
};

static bool is_in_function_at(void (*entry)(), FlatPtr program_counter)
{
    // Some unwinders treat the instruction pointer as a return address and look up the preceding byte.
    // Probe one byte into the interpreter so either lookup lands in the same function.
    FrameCursor entry_frame { bit_cast<FlatPtr>(entry) + 1, 0 };
    unw_proc_info_t function;
    if (unw_get_proc_info(&entry_frame.cursor, &function) != UNW_ESUCCESS)
        return false;
    return program_counter >= function.start_ip && program_counter < function.end_ip;
}

// The function that script calls takes no captures, so it finds where to stop and leaves what it counted here.
static FlatPtr s_frame_pointer_of_script_runner;
static size_t s_interpreter_frame_count;
static size_t s_profiling_interpreter_frame_count;

static JS::ThrowCompletionOr<JS::Value> unwind_interpreter_frames(JS::VM&)
{
    // Every frame from this one up to the one that runs the script keeps a frame record at its frame pointer, which
    // has the frame pointer of its caller and then the address it returns to.
    auto const* frame_record = static_cast<FlatPtr const*>(__builtin_frame_address(0));
    while (frame_record[0] < s_frame_pointer_of_script_runner) {
        auto frame_pointer = frame_record[0];
        // The address before the one that a function returns to is in the call that its caller made.
        auto program_counter = frame_record[1] - 1;
        frame_record = reinterpret_cast<FlatPtr const*>(frame_pointer);

        auto is_in_profiling_interpreter = is_in_function_at(js_interpreter_profiling, program_counter);
        if (!is_in_profiling_interpreter && !is_in_function_at(js_interpreter, program_counter))
            continue;
        ++s_interpreter_frame_count;
        if (is_in_profiling_interpreter)
            ++s_profiling_interpreter_frame_count;

        FrameCursor frame { program_counter, frame_pointer };
        EXPECT(unw_step(&frame.cursor) >= 0);

        unw_word_t caller_program_counter = 0;
        unw_word_t caller_frame_pointer = 0;
        unw_get_reg(&frame.cursor, UNW_REG_IP, &caller_program_counter);
        unw_get_reg(&frame.cursor, frame_pointer_register, &caller_frame_pointer);
        EXPECT_EQ(caller_frame_pointer, frame_record[0]);
        EXPECT_EQ(caller_program_counter, frame_record[1]);
    }
    return JS::js_undefined();
}

static void expect_unwinder_to_find_the_callers_of_the_interpreter(StringView jit_options)
{
    MUST(Core::Environment::set("LIBJS_JIT"sv, jit_options, Core::Environment::Overwrite::Yes));

    auto vm = JS::VM::create();
    auto root_execution_context = JS::create_simple_execution_context<JS::GlobalObject>(*vm);
    auto& realm = *root_execution_context->realm();

    auto name = JS::PropertyKey { "unwindInterpreterFrames"_utf16_fly_string };
    auto function = JS::NativeFunction::create(realm, unwind_interpreter_frames, 0, name);
    realm.global_object().define_direct_property(name, function, JS::default_attributes);

    // The interpreter's frames are in different calls: of a function in C++, and of the code that calls a script's
    // function.
    auto source = R"(
        function inner() { unwindInterpreterFrames(); }
        function outer() { inner(); }
        outer();
    )"_utf16;
    auto script = JS::Script::parse(source.utf16_view(), realm);
    VERIFY(!script.is_error());

    s_frame_pointer_of_script_runner = bit_cast<FlatPtr>(__builtin_frame_address(0));
    s_interpreter_frame_count = 0;
    s_profiling_interpreter_frame_count = 0;
    MUST(vm->run(script.value()));
    EXPECT(s_interpreter_frame_count > 0);
}

TEST_CASE(unwinder_finds_the_callers_of_the_interpreter)
{
    expect_unwinder_to_find_the_callers_of_the_interpreter("off"sv);
    EXPECT_EQ(s_profiling_interpreter_frame_count, 0u);
}

TEST_CASE(unwinder_finds_the_callers_of_the_interpreter_that_collects_feedback)
{
    // Without a warm-up, the interpreter collects feedback for a function from its first call on.
    expect_unwinder_to_find_the_callers_of_the_interpreter("warmup=0"sv);
    EXPECT(s_profiling_interpreter_frame_count > 0);
}
