/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "CrashingChild.h"
#include <LibCore/Environment.h>
#include <LibJS/Runtime/GlobalObject.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Script.h>
#include <LibTest/TestCase.h>
#include <signal.h>

enum class Failure {
    Signal,
    Assertion,
};

// The functions that script and WebAssembly code call take no captures, so they read how to fail from here.
static Failure s_failure;

// A report names a frame of this executable from its dynamic symbol table, which only has functions that other images
// can link to. So the functions that a report is searched for are not static. Each of them ends with a call of
// `_exit`, which keeps the call before it from being a tail call that would leave no frame.
void fail_below_generated_code(Failure);
void enter_javascript(Failure, StringView jit_options);
void enter_webassembly(Failure, StringView jit_options);
void enter_suspendable_call(Failure);

[[gnu::noinline]] void fail_below_generated_code(Failure failure)
{
    if (failure == Failure::Assertion)
        VERIFY_NOT_REACHED();
    raise(SIGSEGV);
    _exit(0);
}

static JS::ThrowCompletionOr<JS::Value> fail_on_the_last_call(JS::VM& vm)
{
    if (vm.argument(0).is_boolean() && vm.argument(0).as_bool())
        fail_below_generated_code(s_failure);
    return JS::js_undefined();
}

[[gnu::noinline]] void enter_javascript(Failure failure, StringView jit_options)
{
    MUST(Core::Environment::set("LIBJS_JIT"sv, jit_options, Core::Environment::Overwrite::Yes));
    s_failure = failure;

    auto vm = JS::VM::create();
    auto root_execution_context = JS::create_simple_execution_context<JS::GlobalObject>(*vm);
    auto& realm = *root_execution_context->realm();

    auto fail = JS::NativeFunction::create(realm, fail_on_the_last_call, 1, JS::PropertyKey { "fail"_utf16_fly_string });
    realm.global_object().define_direct_property(JS::PropertyKey { "fail"_utf16_fly_string }, fail, JS::default_attributes);

    // The functions run often enough for the JIT to compile them, where it is on, before the call that fails.
    auto source = R"(
        function inner(last) { fail(last); }
        function outer(last) { inner(last); }
        for (let i = 0; i < 2000; ++i)
            outer(i == 1999);
    )"_utf16;
    auto script = JS::Script::parse(source.utf16_view(), realm);
    VERIFY(!script.is_error());
    (void)vm->run(script.value());
    _exit(0);
}

// Once the script's two functions are compiled, and neither is inlined into the other, each has a frame, and so does
// the entry trampoline that calls the outer one.
static constexpr size_t FRAMES_OF_COMPILED_JAVASCRIPT = 3;

// From Tests/LibWasm/Callback.
extern "C" void wasm_callback_test_run(void (*callback)());
extern "C" void wasm_callback_test_run_on_a_stack_of_its_own(void (*callback)());

// Once the module is compiled, each of its two functions has a frame between those of the entry trampoline that calls
// it and of the runtime adapter that it calls.
static constexpr size_t FRAMES_OF_COMPILED_WEBASSEMBLY = 6;

// The function that the module calls back. Its name is a frame of the report, so it is not the name of the function the
// report is searched for.
static void fail_in_callback()
{
    fail_below_generated_code(s_failure);
}

[[gnu::noinline]] void enter_webassembly(Failure failure, StringView jit_options)
{
    MUST(Core::Environment::set("LIBWASM_JIT"sv, jit_options, Core::Environment::Overwrite::Yes));
    s_failure = failure;

    wasm_callback_test_run(fail_in_callback);
    _exit(0);
}

[[gnu::noinline]] void enter_suspendable_call(Failure failure)
{
    MUST(Core::Environment::set("LIBWASM_JIT"sv, "off"sv, Core::Environment::Overwrite::Yes));
    s_failure = failure;

    wasm_callback_test_run_on_a_stack_of_its_own(fail_in_callback);
    _exit(0);
}

// The stack of the report of a child process that ran `enter`, which is not expected to return.
template<typename Enter>
static ByteString stack_of_crash(Enter enter)
{
    auto report = MUST(WebView::CrashReport::create(WebView::ProcessType::WebContent));
    auto status = crash_child_running(*report, enter);
    EXPECT(WIFSIGNALED(status));

    auto text = saved_report_text(*report, status).release_value();
    return text.substring_view(text.find("Native stack"sv).value());
}

static void expect_frames_beyond_generated_code(StringView stack, StringView entry, size_t minimum_frames_of_compiled_code)
{
    auto failing_frame = stack.find("fail_below_generated_code"sv);
    auto entry_frame = stack.find(entry);

    auto found = failing_frame.has_value() && entry_frame.has_value() && *failing_frame < *entry_frame;
    if (found) {
        // Code made at run time is in no image, so its frames have no address in a report.
        auto frames_between = stack.substring_view(*failing_frame, *entry_frame - *failing_frame);
        found = frames_between.count(" unavailable\n"sv) >= minimum_frames_of_compiled_code;
    }
    if (!found)
        warnln("{}", stack);
    EXPECT(found);
}

TEST_CASE(signal_below_the_javascript_interpreter)
{
    auto stack = stack_of_crash([] { enter_javascript(Failure::Signal, "off"sv); });
    expect_frames_beyond_generated_code(stack, "enter_javascript"sv, 0);
}

TEST_CASE(signal_below_compiled_javascript)
{
    auto stack = stack_of_crash([] { enter_javascript(Failure::Signal, "sync,inline-depth=0"sv); });
    expect_frames_beyond_generated_code(stack, "enter_javascript"sv, FRAMES_OF_COMPILED_JAVASCRIPT);
}

TEST_CASE(signal_below_the_webassembly_interpreter)
{
    auto stack = stack_of_crash([] { enter_webassembly(Failure::Signal, "off"sv); });
    expect_frames_beyond_generated_code(stack, "enter_webassembly"sv, 0);
}

TEST_CASE(signal_below_compiled_webassembly)
{
    auto stack = stack_of_crash([] { enter_webassembly(Failure::Signal, "forced"sv); });
    expect_frames_beyond_generated_code(stack, "enter_webassembly"sv, FRAMES_OF_COMPILED_WEBASSEMBLY);
}

TEST_CASE(signal_in_a_callback_of_a_call_on_a_stack_of_its_own)
{
    auto stack = stack_of_crash([] { enter_suspendable_call(Failure::Signal); });
    expect_frames_beyond_generated_code(stack, "enter_suspendable_call"sv, 0);
}

#if defined(TEST_HAS_CPPTRACE)
// Without cpptrace, a failed assertion has no backtrace for a report to continue.
TEST_CASE(assertion_below_the_javascript_interpreter)
{
    auto stack = stack_of_crash([] { enter_javascript(Failure::Assertion, "off"sv); });
    expect_frames_beyond_generated_code(stack, "enter_javascript"sv, 0);
}

TEST_CASE(assertion_below_compiled_javascript)
{
    auto stack = stack_of_crash([] { enter_javascript(Failure::Assertion, "sync,inline-depth=0"sv); });
    expect_frames_beyond_generated_code(stack, "enter_javascript"sv, FRAMES_OF_COMPILED_JAVASCRIPT);
}

TEST_CASE(assertion_below_the_webassembly_interpreter)
{
    auto stack = stack_of_crash([] { enter_webassembly(Failure::Assertion, "off"sv); });
    expect_frames_beyond_generated_code(stack, "enter_webassembly"sv, 0);
}

TEST_CASE(assertion_below_compiled_webassembly)
{
    auto stack = stack_of_crash([] { enter_webassembly(Failure::Assertion, "forced"sv); });
    expect_frames_beyond_generated_code(stack, "enter_webassembly"sv, FRAMES_OF_COMPILED_WEBASSEMBLY);
}

TEST_CASE(assertion_in_a_callback_of_a_call_on_a_stack_of_its_own)
{
    auto stack = stack_of_crash([] { enter_suspendable_call(Failure::Assertion); });
    expect_frames_beyond_generated_code(stack, "enter_suspendable_call"sv, 0);
}
#endif
