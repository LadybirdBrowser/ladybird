/*
 * Copyright (c) 2021, Spencer Dixon <spencercdixon@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <AK/StackInfo.h>
#include <AK/Time.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

#if defined(AK_OS_LINUX)
#    include <sys/resource.h>
#endif

#if defined(AK_OS_MACOS)
#    include <sys/qos.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#endif

using namespace AK::TimeLiterals;

static void sleep_until_thread_exits(Threading::Thread const& thread)
{
    static constexpr auto delay = 20_ms;

    for (auto i = 0; i < 100; ++i) {
        if (thread.has_exited())
            return;

        (void)Core::System::sleep_ms(delay.to_milliseconds());
    }

    FAIL("Timed out waiting for thread to exit");
}

TEST_CASE(threads_can_detach)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<int> should_be_42 = 0;

    auto thread = Threading::Thread::construct("DetachTest"sv, [&should_be_42]() {
        (void)Core::System::sleep_ms(10);
        should_be_42 = 42;
        return 0;
    });
    thread->start();
    thread->detach();

    sleep_until_thread_exits(*thread);
    EXPECT(should_be_42 == 42);
}

TEST_CASE(detached_threads_do_not_need_to_be_joined)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<bool> should_exit { false };
    auto thread = Threading::Thread::construct("DetachTest"sv, [&]() {
        while (!should_exit.load())
            (void)Core::System::sleep_ms(10);
        return 0;
    });
    thread->start();
    thread->detach();

    // Because of how the crash test forks and removes the thread, we can't use that to verify that join() crashes. Instead, we check the join crash condition ourselves.
    EXPECT(!thread->needs_to_be_joined());

    // FIXME: Dropping a running thread crashes because of the Function destructor. For now, force the detached thread to exit.
    should_exit.store(true);
    sleep_until_thread_exits(*thread);
}

TEST_CASE(join_dead_thread)
{
    auto thread = Threading::Thread::construct("JoinTest"sv, [&]() { return 0 /*nullptr*/; });
    thread->start();

    // The thread should have exited by then.
    sleep_until_thread_exits(*thread);

    auto join_result = TRY_OR_FAIL(thread->join<int*>());
    EXPECT_EQ(join_result, static_cast<int*>(0));
}

#if defined(AK_OS_MACOS)
TEST_CASE(threads_start_with_the_requested_qos_class)
{
    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<int> default_thread_qos_class { QOS_CLASS_UNSPECIFIED };
    auto default_thread = Threading::Thread::construct("QoSDefault"sv, [&default_thread_qos_class] {
        default_thread_qos_class = qos_class_self();
        return 0;
    });
    default_thread->start();
    TRY_OR_FAIL(default_thread->join());
    EXPECT_EQ(default_thread_qos_class.load(), static_cast<int>(QOS_CLASS_USER_INITIATED));

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<int> utility_thread_qos_class { QOS_CLASS_UNSPECIFIED };
    auto utility_thread = Threading::Thread::construct("QoSUtility"sv, [&utility_thread_qos_class] {
        utility_thread_qos_class = qos_class_self();
        return 0;
    });
    utility_thread->set_qos(Core::Platform::ThreadQoS::Utility);
    utility_thread->start();
    TRY_OR_FAIL(utility_thread->join());
    EXPECT_EQ(utility_thread_qos_class.load(), static_cast<int>(QOS_CLASS_UTILITY));
}
#endif

#if defined(AK_OS_WINDOWS)
TEST_CASE(explicit_stack_size_is_reserved_without_committing_it_all)
{
    static constexpr size_t stack_size = 16 * MiB;
    auto thread = Threading::Thread::construct("StackSizeTest"sv, [] {
        ULONG_PTR low = 0;
        ULONG_PTR high = 0;
        GetCurrentThreadStackLimits(&low, &high);
        MEMORY_BASIC_INFORMATION info {};
        VERIFY(VirtualQuery(reinterpret_cast<void*>(low), &info, sizeof(info)));
        return high - low >= stack_size && info.State == MEM_RESERVE;
    });
    thread->set_stack_size(stack_size);
    thread->start();
    auto stack_is_reserved = TRY_OR_FAIL(thread->join<bool>());
    EXPECT(stack_is_reserved);
}
#endif

#if defined(AK_OS_LINUX) && !defined(AK_OS_ANDROID)
TEST_CASE(threads_get_as_much_stack_as_glibc_gives_them)
{
    // glibc gives a thread as much stack as the main thread's size limit, and musl gets 8 MiB from LibThreading.
    rlimit limit {};
    VERIFY(getrlimit(RLIMIT_STACK, &limit) == 0);
    if (limit.rlim_cur == RLIM_INFINITY || limit.rlim_cur < 8 * MiB)
        return;

    IGNORE_USE_IN_ESCAPING_LAMBDA Atomic<size_t> stack_size = 0;
    auto thread = Threading::Thread::construct("StackSizeTest"sv, [&stack_size]() {
        stack_size = StackInfo().size();
        return 0;
    });
    thread->start();
    TRY_OR_FAIL(thread->join());
    EXPECT(stack_size >= 8 * MiB - 64 * KiB);
}
#endif
