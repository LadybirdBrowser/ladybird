/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/DisplaySleepInhibitor.h>

#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/StdLibExtras.h>

#include <AK/Windows.h>

namespace WakeLock {

namespace Detail {

struct DisplaySleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;

    explicit DisplaySleepInhibitorImpl(Optional<HANDLE> request)
        : request(request)
    {
    }

    ~DisplaySleepInhibitorImpl()
    {
        if (!request.has_value())
            return;
        PowerClearRequest(*request, PowerRequestDisplayRequired);
        CloseHandle(*request);
    }

    Optional<HANDLE> request;
};

}

static Optional<HANDLE> create_power_request(StringView reason)
{
    auto wide_reason = to_wide_string(reason);
    if (wide_reason.is_error())
        return {};

    REASON_CONTEXT context {};
    context.Version = POWER_REQUEST_CONTEXT_VERSION;
    context.Flags = POWER_REQUEST_CONTEXT_SIMPLE_STRING;
    context.Reason.SimpleReasonString = wide_reason.value().data();

    auto request = PowerCreateRequest(&context);
    if (request == INVALID_HANDLE_VALUE)
        return {};
    if (!PowerSetRequest(request, PowerRequestDisplayRequired)) {
        CloseHandle(request);
        return {};
    }
    return request;
}

DisplaySleepInhibitor DisplaySleepInhibitor::create(StringView reason)
{
    auto request = create_power_request(reason);
    if (!request.has_value())
        dbgln("WakeLock: Unable to inhibit display sleep for \"{}\"", reason);
    return DisplaySleepInhibitor { make<Detail::DisplaySleepInhibitorImpl>(request) };
}

DisplaySleepInhibitor::DisplaySleepInhibitor(NonnullOwnPtr<Detail::DisplaySleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

DisplaySleepInhibitor::DisplaySleepInhibitor(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor& DisplaySleepInhibitor::operator=(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor::~DisplaySleepInhibitor() = default;

}
