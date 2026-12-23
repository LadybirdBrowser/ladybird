/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/StdLibExtras.h>
#include <AK/kmalloc.h>
#include <RequestServer/ThirdPartyAllocator.h>

#include <curl/curl.h>
#include <openssl/crypto.h>
#include <sqlite3.h>
#include <string.h>

namespace RequestServer {

#ifdef ENABLE_LADYBIRD_ALLOCATOR

static void* allocate(size_t size)
{
    return ak_kmalloc(HeapPartition::ThirdParty, size);
}

static void* allocate_zeroed(size_t count, size_t size)
{
    return ak_kcalloc(HeapPartition::ThirdParty, count, size);
}

static void* reallocate(void* pointer, size_t size)
{
    return ak_krealloc(HeapPartition::ThirdParty, pointer, size);
}

static char* duplicate_string(char const* string)
{
    auto size = strlen(string) + 1;
    auto* copy = static_cast<char*>(allocate(size));
    if (copy)
        memcpy(copy, string, size);
    return copy;
}

static ErrorOr<void> set_openssl_allocator()
{
    auto was_set = CRYPTO_set_mem_functions(
        [](size_t size, char const*, int) { return allocate(size); },
        [](void* pointer, size_t size, char const*, int) { return reallocate(pointer, size); },
        [](void* pointer, char const*, int) { ak_kfree(pointer); });
    if (!was_set)
        return Error::from_string_literal("OpenSSL allocated memory before its allocator was set");
    return {};
}

static ErrorOr<void> set_sqlite_allocator()
{
    static constexpr sqlite3_mem_methods methods {
        .xMalloc = [](int size) { return allocate(size); },
        .xFree = ak_kfree,
        .xRealloc = [](void* pointer, int size) { return reallocate(pointer, size); },
        .xSize = [](void* pointer) { return static_cast<int>(ak_kmalloc_usable_size(pointer, 0)); },
        .xRoundup = [](int size) { return static_cast<int>(align_up_to(static_cast<unsigned>(size), 8u)); },
        .xInit = [](void*) { return SQLITE_OK; },
        .xShutdown = [](void*) { },
        .pAppData = nullptr,
    };
    if (sqlite3_config(SQLITE_CONFIG_MALLOC, &methods) != SQLITE_OK)
        return Error::from_string_literal("SQLite was used before its allocator was set");
    return {};
}

static ErrorOr<void> set_curl_allocator()
{
    // NB: libcurl counts its initializations, and keeps this allocator when the service initializes it again.
    if (curl_global_init_mem(CURL_GLOBAL_DEFAULT, allocate, ak_kfree, reallocate, duplicate_string, allocate_zeroed) != CURLE_OK)
        return Error::from_string_literal("Could not initialize libcurl");
    return {};
}

ErrorOr<void> use_ladybird_allocator_in_third_party_libraries()
{
    if (!ak_kmalloc_uses_ladybird_allocator())
        return {};

    // NB: Initializing libcurl initializes OpenSSL, so OpenSSL comes first.
    TRY(set_openssl_allocator());
    TRY(set_sqlite_allocator());
    TRY(set_curl_allocator());
    return {};
}

#else

ErrorOr<void> use_ladybird_allocator_in_third_party_libraries()
{
    return {};
}

#endif

}
