/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <LibCore/Process.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <sched.h>
#endif

extern "C" int __llvm_profile_write_file();
extern "C" void __llvm_profile_set_dumped();

namespace Core {

enum class ProfileCounterWrite : u8 {
    Pending,
    InProgress,
    Finished,
};
static Atomic<ProfileCounterWrite> s_profile_counter_write { ProfileCounterWrite::Pending };

void Process::write_profile_counters()
{
    // A second write would add the same counts to the file again.
    auto expected = ProfileCounterWrite::Pending;
    if (s_profile_counter_write.compare_exchange_strong(expected, ProfileCounterWrite::InProgress)) {
        __llvm_profile_write_file();
        s_profile_counter_write.store(ProfileCounterWrite::Finished);
        return;
    }
    // Ending the process now would cut short the write of another thread.
    while (s_profile_counter_write.load() == ProfileCounterWrite::InProgress) {
#if defined(AK_OS_WINDOWS)
        Sleep(0);
#else
        sched_yield();
#endif
    }
}

void Process::stop_writing_profile_counters()
{
    s_profile_counter_write.store(ProfileCounterWrite::Finished);
    __llvm_profile_set_dumped();
}

}

extern "C" void ladybird_core_process_write_profile_counters()
{
    Core::Process::write_profile_counters();
}
