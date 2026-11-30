/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/ByteBuffer.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/BluetoothAdvertScanner.h>

#import <CoreBluetooth/CoreBluetooth.h>
#import <Foundation/Foundation.h>

namespace WebView {

// What the scanner and the delegate of the central manager share. The delegate lives on a queue of its own, and all
// else here is touched on the thread of the scanner only.
struct ScanState : public AtomicRefCounted<ScanState> {
    BluetoothAdvertScanner::OnAdvert on_advert;
    BluetoothAdvertScanner::OnAvailabilityChange on_availability_change;
    bool is_stopped { false };
};

}

@interface LadybirdAdvertScannerDelegate : NSObject <CBCentralManagerDelegate>
- (instancetype)initWithState:(NonnullRefPtr<WebView::ScanState>)state
                 serviceUUIDs:(NSArray<CBUUID*>*)service_uuids
                    eventLoop:(NonnullRefPtr<Core::WeakEventLoopReference>)event_loop;
@end

@implementation LadybirdAdvertScannerDelegate
{
    RefPtr<WebView::ScanState> m_state;
    NSArray<CBUUID*>* m_service_uuids;
    RefPtr<Core::WeakEventLoopReference> m_event_loop;
}

- (instancetype)initWithState:(NonnullRefPtr<WebView::ScanState>)state
                 serviceUUIDs:(NSArray<CBUUID*>*)service_uuids
                    eventLoop:(NonnullRefPtr<Core::WeakEventLoopReference>)event_loop
{
    if ((self = [super init])) {
        m_state = move(state);
        m_service_uuids = service_uuids;
        m_event_loop = move(event_loop);
    }
    return self;
}

- (void)centralManagerDidUpdateState:(CBCentralManager*)central
{
    auto availability = WebView::BluetoothAdvertScanner::Availability::PoweredOff;
    switch (central.state) {
    case CBManagerStateUnknown:
    case CBManagerStateResetting:
        // NB: The manager says what the state is in a moment.
        return;
    case CBManagerStatePoweredOn:
        availability = WebView::BluetoothAdvertScanner::Availability::Available;
        // NB: A phone advertises with service data, and without the service in its list of services, so the scan is
        //     for all devices. A phone sends the same advert again and again, and the first can come before the user
        //     is done with the QR code of another ceremony, so the manager must give every one of them.
        [central scanForPeripheralsWithServices:nil
                                        options:@{ CBCentralManagerScanOptionAllowDuplicatesKey : @YES }];
        break;
    case CBManagerStateUnsupported:
        availability = WebView::BluetoothAdvertScanner::Availability::NotSupported;
        break;
    case CBManagerStateUnauthorized:
        availability = WebView::BluetoothAdvertScanner::Availability::NotAllowed;
        break;
    case CBManagerStatePoweredOff:
        break;
    }
    m_event_loop->deferred_invoke([state = m_state, availability] {
        if (!state->is_stopped && state->on_availability_change)
            state->on_availability_change(availability);
    });
}

- (void)centralManager:(CBCentralManager*)central
    didDiscoverPeripheral:(CBPeripheral*)peripheral
        advertisementData:(NSDictionary<NSString*, id>*)advertisement_data
                     RSSI:(NSNumber*)rssi
{
    NSDictionary<CBUUID*, NSData*>* all_service_data = advertisement_data[CBAdvertisementDataServiceDataKey];
    if (![all_service_data isKindOfClass:[NSDictionary class]])
        return;
    for (CBUUID* service_uuid in m_service_uuids) {
        NSData* service_data = all_service_data[service_uuid];
        // NB: The device is not trusted. An advert has 31 bytes at most, and an extended one has 255.
        if (![service_data isKindOfClass:[NSData class]] || service_data.length == 0 || service_data.length > 255)
            continue;
        auto bytes = ByteBuffer::copy(service_data.bytes, service_data.length);
        if (bytes.is_error())
            continue;
        m_event_loop->deferred_invoke([state = m_state, bytes = bytes.release_value()] {
            if (!state->is_stopped && state->on_advert)
                state->on_advert(bytes);
        });
    }
}

@end

namespace WebView {

class BluetoothAdvertScannerMacOS final : public BluetoothAdvertScanner {
public:
    virtual ~BluetoothAdvertScannerMacOS() override { stop(); }

    virtual void start(Vector<u16> service_uuids, OnAdvert on_advert, OnAvailabilityChange on_availability_change) override
    {
        stop();

        m_state = adopt_ref(*new ScanState);
        m_state->on_advert = move(on_advert);
        m_state->on_availability_change = move(on_availability_change);

        NSMutableArray<CBUUID*>* uuids = [NSMutableArray array];
        for (auto service_uuid : service_uuids) {
            u8 const bytes[] = { static_cast<u8>(service_uuid >> 8), static_cast<u8>(service_uuid) };
            [uuids addObject:[CBUUID UUIDWithData:[NSData dataWithBytes:bytes length:sizeof(bytes)]]];
        }

        m_delegate = [[LadybirdAdvertScannerDelegate alloc] initWithState:*m_state
                                                             serviceUUIDs:uuids
                                                                eventLoop:Core::EventLoop::current_weak()];
        // NB: The manager calls its delegate on this queue, so the scan does not depend on what kind of event loop
        //     the thread of the caller has.
        m_queue = dispatch_queue_create("org.ladybird.BluetoothAdvertScanner", DISPATCH_QUEUE_SERIAL);
        // NB: The system does not ask the user to turn Bluetooth on for a QR code that they may not use. The user is
        //     told in the prompt of the ceremony.
        m_manager = [[CBCentralManager alloc] initWithDelegate:m_delegate
                                                         queue:m_queue
                                                       options:@{CBCentralManagerOptionShowPowerAlertKey : @NO}];
    }

    virtual void stop() override
    {
        if (!m_state)
            return;
        // NB: What the delegate already sent to the event loop finds the scan stopped, and the callbacks die here, on
        //     the thread that they came from.
        m_state->is_stopped = true;
        m_state->on_advert = nullptr;
        m_state->on_availability_change = nullptr;
        m_state = nullptr;

        CBCentralManager* manager = m_manager;
        LadybirdAdvertScannerDelegate* delegate = m_delegate;
        m_manager = nil;
        m_delegate = nil;
        // NB: The manager is used on its queue, where its state is known. The delegate lives until the manager has
        //     let go of it there.
        dispatch_async(m_queue, ^{
            (void)delegate;
            manager.delegate = nil;
            if (manager.state == CBManagerStatePoweredOn)
                [manager stopScan];
        });
        m_queue = nil;
    }

private:
    RefPtr<ScanState> m_state;
    LadybirdAdvertScannerDelegate* m_delegate { nil };
    CBCentralManager* m_manager { nil };
    dispatch_queue_t m_queue { nil };
};

bool BluetoothAdvertScanner::is_supported()
{
    // NB: The system ends a process that uses Bluetooth when its bundle does not say what for. A build that runs
    //     outside of the application bundle has no such text.
    if (![[NSBundle mainBundle] objectForInfoDictionaryKey:@"NSBluetoothAlwaysUsageDescription"])
        return false;
    switch (CBCentralManager.authorization) {
    case CBManagerAuthorizationRestricted:
    case CBManagerAuthorizationDenied:
        return false;
    case CBManagerAuthorizationNotDetermined:
    case CBManagerAuthorizationAllowedAlways:
        break;
    }
    return true;
}

OwnPtr<BluetoothAdvertScanner> BluetoothAdvertScanner::create()
{
    if (!is_supported())
        return {};
    return make<BluetoothAdvertScannerMacOS>();
}

}
