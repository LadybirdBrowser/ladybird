/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/OwnPtr.h>
#include <AK/Span.h>
#include <AK/Types.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebView/Forward.h>

namespace WebView {

// Listens for the adverts that Bluetooth Low Energy devices near the machine send. A phone that scanned the QR code of
// a passkey ceremony answers with such an advert. This is the part of a ceremony with a phone that each platform does
// in its own way: the rest of it is the same everywhere (HybridSession).
class WEBVIEW_API BluetoothAdvertScanner {
public:
    AK_ALLOC_WITH_KMALLOC;

    // Whether this platform has a scanner, and the browser may use Bluetooth. The scanner can still find later that
    // Bluetooth is off.
    static bool is_supported();
    // The scanner of this platform, or nothing where is_supported() says no.
    static OwnPtr<BluetoothAdvertScanner> create();

    virtual ~BluetoothAdvertScanner() = default;

    // The service data of an advert, for one of the services that the scan is for.
    using OnAdvert = Function<void(ReadonlyBytes service_data)>;
    // Whether the scan can find adverts at the moment, and why not.
    enum class Availability : u8 {
        Available,
        // The user can turn Bluetooth on.
        PoweredOff,
        // The user or the system does not let the browser use Bluetooth.
        NotAllowed,
        // The machine has no Bluetooth adapter that can scan.
        NotSupported,
    };
    using OnAvailabilityChange = Function<void(Availability)>;

    // Starts to listen for adverts with service data of one of the services, which have 16-bit UUIDs. The scan goes on
    // until stop(), also while Bluetooth is off for a time. The callbacks come on the event loop of the caller, and
    // none comes after stop().
    // NB: One advert can come many times.
    virtual void start(Vector<u16> service_uuids, OnAdvert, OnAvailabilityChange) = 0;
    virtual void stop() = 0;
};

}
