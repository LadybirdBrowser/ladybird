/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/StdLibExtras.h>
#include <AK/Time.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/Platform/ProcessResourceUsage.h>
#include <LibCore/Platform/ProcessStatistics.h>
#include <LibCore/System.h>
#include <LibTest/TestCase.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <sys/mman.h>
#    include <unistd.h>
#endif

static constexpr size_t mapping_size = 32 * MiB;

static u64 own_memory_usage()
{
    Core::Platform::ProcessStatistics statistics;
    statistics.processes.append(make<Core::Platform::ProcessInfo>(Core::System::getpid()));
    MUST(Core::Platform::update_process_statistics(statistics));
    return statistics.processes[0]->memory_usage_bytes;
}

static Core::Platform::ProcessResourceUsage own_resource_usage()
{
    auto usage = Core::Platform::process_resource_usage(Core::Platform::ProcessInfo { Core::System::getpid() });
    VERIFY(usage.has_value());
    return *usage;
}

static u64 own_attributed_memory()
{
    return own_resource_usage().attributed_memory_bytes;
}

// NB: The task manager shows the memory usage of each process, and the per-tab performance monitor adds up the attributed
//     memory of a tab's processes, so the two have to agree on every process.
TEST_CASE(memory_usage_and_attributed_memory_agree)
{
    auto usage = own_memory_usage();
    auto attributed = own_attributed_memory();
    auto difference = usage > attributed ? usage - attributed : attributed - usage;
    EXPECT(difference < 4 * MiB);
}

TEST_CASE(anonymous_memory_counts)
{
    auto before_usage = own_memory_usage();
    auto before_attributed = own_attributed_memory();

#if defined(AK_OS_WINDOWS)
    auto* memory = static_cast<u8*>(VirtualAlloc(nullptr, mapping_size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE));
    VERIFY(memory);
#else
    auto* memory = static_cast<u8*>(mmap(nullptr, mapping_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0));
    VERIFY(memory != MAP_FAILED);
#endif
    __builtin_memset(memory, 1, mapping_size);

    EXPECT(own_memory_usage() >= before_usage + mapping_size / 2);
    EXPECT(own_attributed_memory() >= before_attributed + mapping_size / 2);

#if defined(AK_OS_WINDOWS)
    VERIFY(VirtualFree(memory, 0, MEM_RELEASE));
#else
    VERIFY(munmap(memory, mapping_size) == 0);
#endif
}

TEST_CASE(shared_memory_counts)
{
    auto before_usage = own_memory_usage();
    auto before_attributed = own_attributed_memory();

    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(mapping_size));
    __builtin_memset(buffer.data<u8>(), 1, mapping_size);

    EXPECT(own_memory_usage() >= before_usage + mapping_size / 2);
    EXPECT(own_attributed_memory() >= before_attributed + mapping_size / 2);
}

TEST_CASE(file_backed_memory_does_not_count)
{
    // NB: The page cache shares these pages with every other process that maps the file, so they are no one's own.
    //     The file goes next to the executable, as a temporary directory may be in memory and so count as shared memory.
    auto path = ByteString::formatted("{}/.TestLibCoreProcessStatistics.{}", LexicalPath::dirname(MUST(Core::System::current_executable_path())), Core::System::getpid());
#if defined(AK_OS_WINDOWS)
    auto* file = CreateFileA(path.characters(), GENERIC_READ | GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_DELETE_ON_CLOSE, nullptr);
    VERIFY(file != INVALID_HANDLE_VALUE);
    LARGE_INTEGER size {};
    size.QuadPart = mapping_size;
    VERIFY(SetFilePointerEx(file, size, nullptr, FILE_BEGIN));
    VERIFY(SetEndOfFile(file));
    auto* mapping = CreateFileMappingA(file, nullptr, PAGE_READWRITE, 0, 0, nullptr);
    VERIFY(mapping);
    auto* memory = static_cast<u8*>(MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, mapping_size));
    VERIFY(memory);
    VERIFY(CloseHandle(mapping));
    VERIFY(CloseHandle(file));
#else
    auto fd = MUST(Core::System::open(path, O_CREAT | O_TRUNC | O_RDWR | O_CLOEXEC, 0600));
    MUST(Core::System::unlink(path));
    VERIFY(ftruncate(fd, mapping_size) == 0);
    auto* memory = static_cast<u8*>(mmap(nullptr, mapping_size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0));
    VERIFY(memory != MAP_FAILED);
    MUST(Core::System::close(fd));
#endif

    auto before_usage = own_memory_usage();
    auto before_attributed = own_attributed_memory();
    __builtin_memset(memory, 1, mapping_size);

    EXPECT(own_memory_usage() < before_usage + mapping_size / 2);
    EXPECT(own_attributed_memory() < before_attributed + mapping_size / 2);

#if defined(AK_OS_WINDOWS)
    VERIFY(UnmapViewOfFile(memory));
#else
    VERIFY(munmap(memory, mapping_size) == 0);
#endif
}

TEST_CASE(cpu_time_counts)
{
    static constexpr u64 busy_time_in_microseconds = 50'000;

    Core::Platform::ProcessStatistics statistics;
    statistics.processes.append(make<Core::Platform::ProcessInfo>(Core::System::getpid()));
    MUST(Core::Platform::update_process_statistics(statistics));

    auto before = own_resource_usage().cpu_time_microseconds;
    auto deadline = MonotonicTime::now() + AK::Duration::from_seconds(10);
    while (own_resource_usage().cpu_time_microseconds < before + busy_time_in_microseconds && MonotonicTime::now() < deadline) {
        for (u64 i = 0; i < 1'000'000; ++i)
            AK::taint_for_optimizer(i);
    }
    EXPECT(own_resource_usage().cpu_time_microseconds >= before + busy_time_in_microseconds);

    MUST(Core::Platform::update_process_statistics(statistics));
    EXPECT(statistics.processes[0]->cpu_percent > 0.0f);
}

#if defined(AK_OS_LINUX)
TEST_CASE(memory_in_use_leaves_out_lazily_freed_memory)
{
    auto in_use = [] { return Core::Platform::attributed_memory_in_use_bytes(Core::System::getpid()).value(); };
    auto* mapping = static_cast<u8*>(mmap(nullptr, mapping_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0));
    VERIFY(mapping != MAP_FAILED);
    for (size_t offset = 0; offset < mapping_size; offset += 4096)
        mapping[offset] = 1;
    auto with_mapping = in_use();

    VERIFY(madvise(mapping, mapping_size, MADV_FREE) == 0);
    EXPECT(in_use() <= with_mapping - mapping_size / 2);

    // A page that is written again is in use again.
    for (size_t offset = 0; offset < mapping_size; offset += 4096)
        mapping[offset] = 2;
    EXPECT(in_use() > with_mapping - mapping_size / 2);
    VERIFY(munmap(mapping, mapping_size) == 0);
}
#endif
