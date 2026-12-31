/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Platform.h>
#include <AK/ScopeGuard.h>
#include <AK/StdLibExtras.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>

#ifdef AK_OS_LINUX
#    include <errno.h>
#    include <sys/mman.h>
#    include <sys/sysinfo.h>
#endif

static constexpr size_t part_size = 64 * KiB;

TEST_CASE(committed_memory_starts_out_zeroed)
{
    auto* memory = static_cast<u8*>(MUST(Core::System::reserve_address_space(2 * part_size)));
    ScopeGuard release = [&] { MUST(Core::System::release_address_space(memory, 2 * part_size)); };

    for (size_t i = 0; i < 2; ++i) {
        MUST(Core::System::commit_memory(memory, part_size));
        EXPECT_EQ(memory[0], 0);
        EXPECT_EQ(memory[part_size - 1], 0);
        memory[0] = 1;
        memory[part_size - 1] = 1;

        MUST(Core::System::commit_memory(memory + part_size, part_size));
        EXPECT_EQ(memory[part_size], 0);
        memory[part_size] = 1;
        EXPECT_EQ(memory[0], 1);

        MUST(Core::System::decommit_memory(memory, 2 * part_size));
    }
}

#ifdef AK_OS_LINUX
TEST_CASE(failed_commit_keeps_the_reservation)
{
    struct sysinfo info {};
    VERIFY(sysinfo(&info) == 0);
    auto system_memory = (static_cast<size_t>(info.totalram) + info.totalswap) * info.mem_unit;
    auto size = align_up_to(system_memory + 1 * GiB, part_size);

    auto* memory = static_cast<u8*>(MUST(Core::System::reserve_address_space(size)));
    ScopeGuard release = [&] { MUST(Core::System::release_address_space(memory, size)); };

    auto overcommit_mode = MUST(MUST(Core::File::open("/proc/sys/vm/overcommit_memory"sv, Core::File::OpenMode::Read))->read_until_eof());
    auto always_overcommits = StringView { overcommit_mode }.trim_whitespace() == "1"sv;
    EXPECT_EQ(Core::System::commit_memory(memory, size).is_error(), !always_overcommits);
    if (always_overcommits)
        return;

    for (auto* address : { memory, memory + size - part_size }) {
        auto* mapping = mmap(address, part_size, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0);
        EXPECT_EQ(mapping, MAP_FAILED);
        EXPECT_EQ(errno, EEXIST);
    }

    MUST(Core::System::commit_memory(memory, part_size));
    memory[0] = 1;
    EXPECT_EQ(memory[0], 1);
}
#endif
