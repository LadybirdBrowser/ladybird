/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <AK/Vector.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>

namespace Web::WebLocks {

// https://w3c.github.io/web-locks/#enumdef-lockmode
enum class LockMode : u8 {
    Shared,
    Exclusive,
};

// The process of an agent gives every request an ID, which the lock that it turns into keeps.
using LockRequestId = u64;

struct RequestLock {
    LockRequestId id { 0 };
    Utf16String name;
    LockMode mode { LockMode::Exclusive };
    bool if_available { false };
    bool steal { false };
};

// Releases the lock, or aborts the request if it has not turned into one.
struct ReleaseLock {
    LockRequestId id { 0 };
};

struct QueryLocks {
    LockRequestId id { 0 };
};

struct TerminateRemainingLocksAndRequests {
};

// What the agent of an environment asks of the lock manager of that environment, which Hub has.
struct LockCommand {
    HTML::EnvironmentId environment_id;
    Variant<RequestLock, ReleaseLock, QueryLocks, TerminateRemainingLocksAndRequests> operation;
};

// https://w3c.github.io/web-locks/#dictdef-lockinfo
struct LockInfo {
    Utf16String name;
    LockMode mode { LockMode::Exclusive };
    HTML::EnvironmentId client_id;
};

enum class LockEvent : u8 {
    Granted,
    NotAvailable,
    Stolen,
    Released,
    // The environment has no lock manager.
    Refused,
};

// https://w3c.github.io/web-locks/#dictdef-lockmanagersnapshot
struct LockManagerSnapshot {
    Vector<LockInfo> held;
    Vector<LockInfo> pending;
};

// What Hub tells the agent that gave the ID.
struct LockNotice {
    LockRequestId id { 0 };
    Variant<LockEvent, LockManagerSnapshot> news;
};

}

#include <LibWebCommon/WebLocks/WebLockMessagesCodecs.h>
