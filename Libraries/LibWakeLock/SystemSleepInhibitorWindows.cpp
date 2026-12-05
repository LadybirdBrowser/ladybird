/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/SystemSleepInhibitor.h>

#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/StdLibExtras.h>

#include <AK/Windows.h>

namespace WakeLock {

namespace Detail {

struct SystemSleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;

    explicit SystemSleepInhibitorImpl(Optional<HANDLE> request)
        : request(request)
    {
    }

    ~SystemSleepInhibitorImpl()
    {
        if (!request.has_value())
            return;
        PowerClearRequest(*request, PowerRequestSystemRequired);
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
    if (!PowerSetRequest(request, PowerRequestSystemRequired)) {
        CloseHandle(request);
        return {};
    }
    return request;
}

SystemSleepInhibitor SystemSleepInhibitor::create(StringView reason)
{
    auto request = create_power_request(reason);
    if (!request.has_value())
        dbgln("WakeLock: Unable to inhibit system sleep for \"{}\"", reason);
    return SystemSleepInhibitor { make<Detail::SystemSleepInhibitorImpl>(request) };
}

SystemSleepInhibitor::SystemSleepInhibitor(NonnullOwnPtr<Detail::SystemSleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

SystemSleepInhibitor::SystemSleepInhibitor(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor& SystemSleepInhibitor::operator=(SystemSleepInhibitor&&) = default;

SystemSleepInhibitor::~SystemSleepInhibitor() = default;

}
