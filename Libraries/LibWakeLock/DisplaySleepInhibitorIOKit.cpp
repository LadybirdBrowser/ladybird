/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWakeLock/DisplaySleepInhibitor.h>

#include <AK/Format.h>
#include <AK/Optional.h>
#include <AK/StdLibExtras.h>
#include <CoreFoundation/CoreFoundation.h>
#include <IOKit/pwr_mgt/IOPMLib.h>

namespace WakeLock {

namespace Detail {

struct DisplaySleepInhibitorImpl {
    AK_ALLOC_WITH_KMALLOC;

    explicit DisplaySleepInhibitorImpl(Optional<IOPMAssertionID> assertion_id)
        : assertion_id(assertion_id)
    {
    }

    ~DisplaySleepInhibitorImpl()
    {
        if (assertion_id.has_value())
            IOPMAssertionRelease(*assertion_id);
    }

    Optional<IOPMAssertionID> assertion_id;
};

}

static Optional<IOPMAssertionID> create_assertion(StringView reason)
{
    // An assertion's name may be no longer than 128 characters.
    reason = reason.substring_view(0, min(reason.length(), 128uz));
    auto const* reason_string = CFStringCreateWithBytes(nullptr, reinterpret_cast<u8 const*>(reason.characters_without_null_termination()), reason.length(), kCFStringEncodingUTF8, false);
    if (!reason_string)
        return {};

    IOPMAssertionID assertion_id = 0;
    auto result = IOPMAssertionCreateWithName(kIOPMAssertPreventUserIdleDisplaySleep, kIOPMAssertionLevelOn, reason_string, &assertion_id);
    CFRelease(reason_string);
    if (result != kIOReturnSuccess)
        return {};
    return assertion_id;
}

DisplaySleepInhibitor DisplaySleepInhibitor::create(StringView reason)
{
    auto assertion_id = create_assertion(reason);
    if (!assertion_id.has_value())
        dbgln("WakeLock: Unable to inhibit display sleep for \"{}\"", reason);
    return DisplaySleepInhibitor { make<Detail::DisplaySleepInhibitorImpl>(assertion_id) };
}

DisplaySleepInhibitor::DisplaySleepInhibitor(NonnullOwnPtr<Detail::DisplaySleepInhibitorImpl> impl)
    : m_impl(move(impl))
{
}

DisplaySleepInhibitor::DisplaySleepInhibitor(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor& DisplaySleepInhibitor::operator=(DisplaySleepInhibitor&&) = default;

DisplaySleepInhibitor::~DisplaySleepInhibitor() = default;

}
