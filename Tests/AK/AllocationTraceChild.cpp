/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>
#include <AK/Assertions.h>
#include <AK/FFIHelpers.h>
#include <AK/kmalloc.h>
#include <pthread.h>
#include <signal.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

int main(int argc, char** argv)
{
    if (argc > 1) {
        VERIFY(argc == 2 && !strcmp(argv[1], "--limit-file-size"));
        // Allow the header and part of the first batch through, then fail writes.
        VERIFY(signal(SIGXFSZ, SIG_IGN) != SIG_ERR);
        rlimit limit { 64, 64 };
        VERIFY(setrlimit(RLIMIT_FSIZE, &limit) == 0);
    }

    auto* bytes = kmalloc(HeapPartition::Buffer, 57);
    VERIFY(bytes);
    auto pid = fork();
    VERIFY(pid >= 0);
    if (!pid) {
        AK::AllocationTrace::finish();
        _exit(0);
    }
    int status;
    VERIFY(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);

    bytes = krealloc(HeapPartition::Buffer, bytes, 4097);
    VERIFY(bytes);
    pthread_t thread;
    auto free_bytes = [](void* data) -> void* {
        kfree(data);
        return nullptr;
    };
    VERIFY(pthread_create(&thread, nullptr, free_bytes, bytes) == 0);
    VERIFY(pthread_join(thread, nullptr) == 0);

    kfree(kcalloc(13, 37));
    auto* table = static_cast<u8*>(kcalloc(HeapPartition::HashTable, 3, 87));
    VERIFY(table);
    for (size_t i = 0; i < 3 * 87; ++i)
        VERIFY(table[i] == 0);
    kfree(table);
    VERIFY(!kcalloc(HeapPartition::HashTable, SIZE_MAX, 2));
    kfree(kmalloc_aligned(HeapPartition::String, 71, 64));
    kfree(nullptr);

    constexpr auto opaque_bytes = to_underlying(HeapPartition::RustUnaligned);
    auto* rust = ladybird_heap_alloc(opaque_bytes, 31, 1);
    VERIFY(rust);
    rust = ladybird_heap_realloc(opaque_bytes, rust, 43);
    VERIFY(rust);
    ladybird_heap_free(rust);
    ladybird_heap_free(ladybird_heap_alloc(to_underlying(HeapPartition::Rust), 15, 64));
    ak_kmalloc_collect();
    ak_kmalloc_collect(HeapCollection::Force);
    AK::AllocationTrace::poll_stop_request();
    AK::AllocationTrace::poll_stop_request();

    // Cross a buffer boundary unless the test requested an early stop.
    for (size_t i = 0; i < 600; ++i)
        kfree(kmalloc(83));
    return 0;
}
