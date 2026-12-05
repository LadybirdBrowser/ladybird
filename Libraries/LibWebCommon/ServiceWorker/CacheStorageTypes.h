/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibHTTP/Header.h>
#include <LibURL/URL.h>

namespace Web::ServiceWorker {

// What the Hub names a request response list of the Cache API by.
using CacheId = u64;

// A request of a request response list. The description is what a client's process creates the request from again.
struct CachedRequest {
    ByteString method;
    Vector<URL::URL> url_list;
    Vector<HTTP::Header> header_list;
    ByteBuffer description;
};

// A response of a request response list, with its body's bytes.
struct CachedResponse {
    Vector<HTTP::Header> filtered_header_list;
    ByteBuffer description;
    Optional<ByteBuffer> body;
};

// https://w3c.github.io/ServiceWorker/#dictdef-cachequeryoptions
struct CacheQueryParameters {
    bool ignore_search { false };
    bool ignore_method { false };
    bool ignore_vary { false };
};

struct CachedRequestResponse {
    CachedRequest request;
    CachedResponse response;
};

// https://w3c.github.io/ServiceWorker/#dfn-cache-batch-operation
enum class CacheBatchOperationType : u8 {
    Delete,
    Put,
};

struct CacheBatchOperationDescriptor {
    CacheBatchOperationType type { CacheBatchOperationType::Delete };
    CachedRequest request;
    Optional<CachedResponse> response;
    CacheQueryParameters options;
};

enum class CacheStorageNameOperation : u8 {
    Has,
    Open,
    Delete,
    Keys,
};

struct CacheStorageNameRequest {
    CacheStorageNameOperation operation { CacheStorageNameOperation::Has };
    Utf16String cache_name;
};

// https://w3c.github.io/ServiceWorker/#cache-storage-match
struct CacheStorageMatchRequest {
    CachedRequest request;
    CacheQueryParameters options;
    Optional<Utf16String> cache_name;
};

enum class CacheQueryKind : u8 {
    MatchAll,
    Keys,
    FirstMatch,
};

struct CacheQueryRequest {
    CacheId cache { 0 };
    CacheQueryKind kind { CacheQueryKind::MatchAll };
    Optional<CachedRequest> request;
    CacheQueryParameters options;
};

// https://w3c.github.io/ServiceWorker/#batch-cache-operations-algorithm
struct CacheBatchRequest {
    CacheId cache { 0 };
    Vector<CacheBatchOperationDescriptor> operations;
};

struct CacheStorageRequest {
    Variant<CacheStorageNameRequest, CacheStorageMatchRequest, CacheQueryRequest, CacheBatchRequest> operation;
};

enum class CacheStorageError : u8 {
    TypeError,
    InvalidStateError,
    SecurityError,
};

struct CacheStorageItems {
    Vector<CachedRequestResponse> items;
};
struct CacheStorageNames {
    Vector<Utf16String> names;
};
struct CacheStorageOpenedCache {
    CacheId cache { 0 };
};
// The bool is whether a cache existed, or whether a batch removed an item.
using CacheStorageResult = Variant<CacheStorageItems, bool, CacheStorageOpenedCache, CacheStorageNames, CacheStorageError>;

}

#include <LibWebCommon/ServiceWorker/CacheStorageTypesCodecs.h>
