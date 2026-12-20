/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>

#ifdef ENABLE_ALLOCATION_TRACING
#    include <AK/Noncopyable.h>
#    include <errno.h>
#    include <fcntl.h>
#    include <limits.h>
#    include <pthread.h>
#    include <stdio.h>
#    include <time.h>
#    include <unistd.h>

namespace AK::AllocationTrace {

// This code runs inside the allocator. Do not allocate through AK here.
// The on-disk layout is specified in Documentation/AllocationTracing.md.
struct Event {
    u64 time_ns;
    u64 address;
    u64 size;
    u64 usable_size;
    u64 argument;
    u32 thread;
    Operation operation;
    u8 partition;
    u16 flags;
};
static_assert(sizeof(Event) == 48);

static pthread_mutex_t s_mutex = PTHREAD_MUTEX_INITIALIZER;
static int s_fd = -1;
static constexpr size_t buffer_capacity = 1024;
static Event s_buffer[buffer_capacity];
static size_t s_count;
static u32 s_next_thread;

static void write_all(void const* data, size_t size)
{
    auto* bytes = static_cast<u8 const*>(data);
    while (size) {
        auto written = write(s_fd, bytes, size);
        if (written < 0 && errno == EINTR)
            continue;
        if (written <= 0) {
            perror("Cannot write AK allocation trace");
            close(s_fd);
            s_fd = -1;
            return;
        }
        bytes += written;
        size -= written;
    }
}

static void append(Operation operation, HeapPartition partition, void* ptr, size_t size, size_t argument, Origin origin)
{
    if (s_fd < 0)
        return;

    static thread_local u32 const thread = ++s_next_thread;
    timespec now {};
    clock_gettime(CLOCK_MONOTONIC, &now);
    s_buffer[s_count++] = {
        static_cast<u64>(now.tv_sec) * 1'000'000'000 + static_cast<u64>(now.tv_nsec),
        reinterpret_cast<FlatPtr>(ptr),
        size,
        ptr && operation != Operation::Free ? ak_kmalloc_usable_size(ptr, operation == Operation::Calloc ? size * argument : size) : 0,
        argument,
        thread,
        operation,
        static_cast<u8>(partition),
        static_cast<u16>(origin)
    };
    if (s_count == buffer_capacity || operation == Operation::Collect || operation == Operation::End) {
        write_all(s_buffer, s_count * sizeof(Event));
        s_count = 0;
    }
}

bool is_requested()
{
    auto* directory = getenv("LADYBIRD_ALLOC_TRACE_DIR");
    return directory && *directory;
}

// Check on the stats timer, outside the allocator lock. Worker processes
// can outlive a page and lose their buffered records during browser exit.
void poll_stop_request()
{
    auto* path = getenv("LADYBIRD_ALLOC_TRACE_STOP_FILE");
    if (path && *path && access(path, F_OK) == 0)
        finish();
}

static pid_t initialize()
{
    auto* directory = getenv("LADYBIRD_ALLOC_TRACE_DIR");
    if (!directory || !*directory)
        return 0;

    char path[PATH_MAX];
    // The launcher can exec another Ladybird executable without changing its PID.
    timespec start {};
    clock_gettime(CLOCK_MONOTONIC, &start);
    auto length = snprintf(path, sizeof(path), "%s/%d-%lld-%09ld.aktrace", directory, getpid(), static_cast<long long>(start.tv_sec), start.tv_nsec);
    if (length < 0 || static_cast<size_t>(length) >= sizeof(path)) {
        fputs("Invalid AK allocation trace path\n", stderr);
        return 0;
    }
    s_fd = open(path, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
    if (s_fd < 0) {
        perror(path);
        return 0;
    }
    write_all("AKTRACE2", 8);
    if (s_fd < 0)
        return 0;
    if (atexit(finish) != 0) {
        close(s_fd);
        s_fd = -1;
        return 0;
    }
    return getpid();
}

// The stream order must put a free before any subsequent reuse of its address.
// Record frees before free(), allocations after malloc(), and hold the lock
// across realloc since it can both release an address and fail without doing so.
struct TraceLock {
    AK_MAKE_NONCOPYABLE(TraceLock);
    AK_MAKE_NONMOVABLE(TraceLock);

public:
    TraceLock()
        : saved_errno(errno)
    {
        // Do not lock an inherited mutex or append to the parent's file after fork().
        static auto const owner = initialize();
        active = owner && owner == getpid();
        if (active)
            pthread_mutex_lock(&s_mutex);
        errno = saved_errno;
    }

    ~TraceLock()
    {
        if (active)
            pthread_mutex_unlock(&s_mutex);
        errno = saved_errno;
    }

    int saved_errno;
    bool active;
};

void finish()
{
    TraceLock lock;
    if (!lock.active || s_fd < 0)
        return;
    append(Operation::End, HeapPartition::General, nullptr, 0, 0, Origin::AK);
    if (s_fd >= 0)
        close(s_fd);
    s_fd = -1;
}

void record(Operation operation, HeapPartition partition, void* ptr, size_t size, size_t argument, Origin origin)
{
    TraceLock lock;
    if (lock.active)
        append(operation, partition, ptr, size, argument, origin);
}

void* reallocate(HeapPartition partition, void* ptr, size_t size, void* (*resize)(HeapPartition, void*, size_t), Origin origin)
{
    TraceLock lock;
    auto old_address = reinterpret_cast<FlatPtr>(ptr);
    auto* result = resize(partition, ptr, size);
    lock.saved_errno = errno;
    if (lock.active)
        append(Operation::Reallocate, partition, result, size, old_address, origin);
    return result;
}

}
#else

bool AK::AllocationTrace::is_requested()
{
    return false;
}

void AK::AllocationTrace::poll_stop_request()
{
}

void AK::AllocationTrace::finish()
{
}

#endif
