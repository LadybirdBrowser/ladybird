/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/StringView.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Environment.h>
#include <LibCore/EventLoop.h>
#include <LibWebView/BluetoothAdvertScanner.h>
#include <LibWebView/DBusEventLoopConnection.h>

#include <dbus/dbus.h>

namespace WebView {

// The Bluetooth daemon of Linux is BlueZ, which is a service on the system bus.
// https://git.kernel.org/pub/scm/bluetooth/bluez.git/tree/doc/org.bluez.Adapter.rst
// https://git.kernel.org/pub/scm/bluetooth/bluez.git/tree/doc/org.bluez.Device.rst
static constexpr auto bluez_bus_name = "org.bluez";
static constexpr auto bluez_adapter_interface = "org.bluez.Adapter1";
static constexpr auto bluez_device_interface = "org.bluez.Device1";
static constexpr auto object_manager_interface = "org.freedesktop.DBus.ObjectManager";

// The kernel shows each Bluetooth adapter here, also one that is off.
static constexpr auto bluetooth_class_directory = "/sys/class/bluetooth"sv;

static bool kernel_has_adapter()
{
    Core::DirIterator adapters { bluetooth_class_directory, Core::DirIterator::SkipParentAndBaseDir };
    while (adapters.has_next()) {
        if (adapters.next_path().starts_with("hci"sv))
            return true;
    }
    return false;
}

// Calls the function with the key and the value of each entry of a dictionary whose keys are strings or object paths.
template<typename Callback>
static void for_each_entry(DBusMessageIter& dictionary, Callback callback)
{
    if (dbus_message_iter_get_arg_type(&dictionary) != DBUS_TYPE_ARRAY || dbus_message_iter_get_element_type(&dictionary) != DBUS_TYPE_DICT_ENTRY)
        return;
    DBusMessageIter entries;
    dbus_message_iter_recurse(&dictionary, &entries);
    for (; dbus_message_iter_get_arg_type(&entries) == DBUS_TYPE_DICT_ENTRY; dbus_message_iter_next(&entries)) {
        DBusMessageIter entry;
        dbus_message_iter_recurse(&entries, &entry);
        auto key_type = dbus_message_iter_get_arg_type(&entry);
        if (key_type != DBUS_TYPE_STRING && key_type != DBUS_TYPE_OBJECT_PATH)
            continue;
        char const* key = nullptr;
        dbus_message_iter_get_basic(&entry, &key);
        dbus_message_iter_next(&entry);
        callback(StringView { key, strlen(key) }, entry);
    }
}

// Calls the function with the name and the value of each property of a dictionary of properties.
template<typename Callback>
static void for_each_property(DBusMessageIter& properties, Callback callback)
{
    for_each_entry(properties, [&](StringView name, DBusMessageIter& variant) {
        if (dbus_message_iter_get_arg_type(&variant) != DBUS_TYPE_VARIANT)
            return;
        DBusMessageIter value;
        dbus_message_iter_recurse(&variant, &value);
        callback(name, value);
    });
}

// One scan, from start() to stop(). The connection to the bus is its own, so BlueZ ends the discovery of the scan when
// the connection closes, also when the browser goes away without a word.
class BlueZScan : public RefCounted<BlueZScan> {
public:
    BlueZScan(Vector<u16> const& service_uuids, BluetoothAdvertScanner::OnAdvert on_advert, BluetoothAdvertScanner::OnAvailabilityChange on_availability_change)
        : m_on_advert(move(on_advert))
        , m_on_availability_change(move(on_availability_change))
    {
        // NB: BlueZ names a service with a 16-bit UUID by the 128-bit UUID that it is short for.
        for (auto service_uuid : service_uuids)
            m_service_uuids.append(ByteString::formatted("0000{:04x}-0000-1000-8000-00805f9b34fb", service_uuid));
    }

    // NB: The filter and the replies of the connection have a plain pointer to the scan.
    ~BlueZScan() { stop(); }

    void start()
    {
        // NB: A libdbus that is not the one of the system does not know where the system keeps the socket of its bus.
        //     The specification of D-Bus gives the place below /var/run, which is /run today.
        ByteString address = "unix:path=/run/dbus/system_bus_socket;unix:path=/var/run/dbus/system_bus_socket"sv;
        if (auto address_from_environment = Core::Environment::get("DBUS_SYSTEM_BUS_ADDRESS"sv); address_from_environment.has_value() && !address_from_environment->is_empty())
            address = *address_from_environment;
        auto* connection = dbus_connection_open_private(address.characters(), nullptr);
        if (!connection) {
            m_has_objects = true;
            did_change_availability();
            return;
        }
        m_bus = DBusEventLoopConnection::adopt(connection);

        dbus_connection_add_filter(
            connection, [](DBusConnection*, DBusMessage* message, void* data) -> DBusHandlerResult {
                static_cast<BlueZScan*>(data)->did_receive_signal(message);
                return DBUS_HANDLER_RESULT_NOT_YET_HANDLED;
            },
            this, nullptr);

        // NB: The bus wants this message first. Its answer is not waited for, so a slow bus does not stop the event
        //     loop. A bus that refuses it closes the connection, and that ends all calls that wait.
        auto* hello = dbus_message_new_method_call(DBUS_SERVICE_DBUS, DBUS_PATH_DBUS, DBUS_INTERFACE_DBUS, "Hello");
        dbus_message_set_no_reply(hello, TRUE);
        dbus_connection_send(connection, hello, nullptr);
        dbus_message_unref(hello);

        dbus_bus_add_match(connection, "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.ObjectManager'", nullptr);
        dbus_bus_add_match(connection, "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.bluez.Adapter1'", nullptr);
        dbus_bus_add_match(connection, "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.Properties',member='PropertiesChanged',arg0='org.bluez.Device1'", nullptr);
        dbus_bus_add_match(connection, "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.bluez'", nullptr);
        request_objects();
    }

    void stop()
    {
        if (m_is_stopped)
            return;
        m_is_stopped = true;
        m_on_advert = nullptr;
        m_on_availability_change = nullptr;
        if (m_bus)
            m_bus->close();
    }

private:
    // What the scan knows about the discovery that it asked an adapter for.
    enum class Discovery : u8 {
        // The adapter is off.
        NotStarted,
        // BlueZ did not answer yet.
        Starting,
        Started,
        // BlueZ does not let the browser use the adapter.
        NotAllowed,
        Failed,
    };
    struct Adapter {
        bool is_powered { false };
        Discovery discovery { Discovery::NotStarted };
        // Which call the discovery was last asked for with, so the answer to an earlier one is told apart.
        u64 discovery_call { 0 };
    };

    // NB: The connection gives no reply after the scan stopped, and the scan lives until then.
    void call(DBusMessage* message, Function<void(DBusMessage& reply)> on_reply)
    {
        m_bus->send_with_reply(message, move(on_reply));
        dbus_message_unref(message);
    }

    // Asks BlueZ for its adapters, and for the devices that it already knows.
    void request_objects()
    {
        m_has_objects = false;
        auto* message = dbus_message_new_method_call(bluez_bus_name, "/", object_manager_interface, "GetManagedObjects");
        call(message, [this, generation = m_daemon_generation](DBusMessage& reply) {
            // NB: A daemon that went away since does not speak for the one that took its place.
            if (generation != m_daemon_generation)
                return;
            m_has_objects = true;
            m_is_refused = dbus_message_is_error(&reply, DBUS_ERROR_ACCESS_DENIED);
            DBusMessageIter objects;
            // NB: The bus names the sender of each message, so the signals of the daemon can be told from the ones
            //     that another program sends to this connection.
            auto const* sender = dbus_message_get_sender(&reply);
            if (sender && dbus_message_get_type(&reply) == DBUS_MESSAGE_TYPE_METHOD_RETURN && dbus_message_has_signature(&reply, "a{oa{sa{sv}}}") && dbus_message_iter_init(&reply, &objects)) {
                m_daemon_unique_name = sender;
                for_each_entry(objects, [&](StringView path, DBusMessageIter& interfaces) {
                    did_find_interfaces(path, interfaces);
                });
            }
            did_change_availability();
        });
    }

    // Forgets the daemon, with its adapters and their discoveries.
    void did_lose_daemon()
    {
        ++m_daemon_generation;
        m_daemon_unique_name = {};
        m_adapters.clear();
        m_is_refused = false;
        m_has_objects = true;
    }

    void did_receive_signal(DBusMessage* message)
    {
        if (m_is_stopped || dbus_message_get_type(message) != DBUS_MESSAGE_TYPE_SIGNAL)
            return;

        // NB: libdbus makes this signal itself when the bus goes away, and gives it after the replies that it already
        //     read. No reply comes after it, so the scan must not wait for one. The scan does not connect again.
        if (dbus_message_is_signal(message, DBUS_INTERFACE_LOCAL, "Disconnected")) {
            did_lose_daemon();
            did_change_availability();
            return;
        }

        if (dbus_message_is_signal(message, DBUS_INTERFACE_DBUS, "NameOwnerChanged")) {
            if (!dbus_message_has_sender(message, DBUS_SERVICE_DBUS))
                return;
            char const* name = nullptr;
            char const* old_owner = nullptr;
            char const* new_owner = nullptr;
            if (!dbus_message_get_args(message, nullptr, DBUS_TYPE_STRING, &name, DBUS_TYPE_STRING, &old_owner, DBUS_TYPE_STRING, &new_owner, DBUS_TYPE_INVALID))
                return;
            if (StringView { name, strlen(name) } != bluez_bus_name)
                return;
            // NB: The adapters and the discoveries of a daemon go away with it. One that takes its place says what
            //     it has.
            did_lose_daemon();
            m_daemon_unique_name = new_owner;
            if (!m_daemon_unique_name.is_empty())
                request_objects();
            did_change_availability();
            return;
        }

        // NB: Each program on the bus can send a signal to this connection. Only the daemon speaks for the adapters.
        //     What the daemon said before its answer to GetManagedObjects is in that answer.
        if (m_daemon_unique_name.is_empty() || !dbus_message_has_sender(message, m_daemon_unique_name.characters()))
            return;

        DBusMessageIter arguments;
        if (!dbus_message_iter_init(message, &arguments))
            return;
        auto const* path = dbus_message_get_path(message);
        if (!path)
            return;

        if (dbus_message_is_signal(message, object_manager_interface, "InterfacesAdded") && dbus_message_has_signature(message, "oa{sa{sv}}")) {
            char const* object_path = nullptr;
            dbus_message_iter_get_basic(&arguments, &object_path);
            dbus_message_iter_next(&arguments);
            did_find_interfaces({ object_path, strlen(object_path) }, arguments);
            did_change_availability();
            return;
        }

        if (dbus_message_is_signal(message, object_manager_interface, "InterfacesRemoved") && dbus_message_has_signature(message, "oas")) {
            char const* object_path = nullptr;
            dbus_message_iter_get_basic(&arguments, &object_path);
            dbus_message_iter_next(&arguments);
            DBusMessageIter interfaces;
            dbus_message_iter_recurse(&arguments, &interfaces);
            for (; dbus_message_iter_get_arg_type(&interfaces) == DBUS_TYPE_STRING; dbus_message_iter_next(&interfaces)) {
                char const* interface = nullptr;
                dbus_message_iter_get_basic(&interfaces, &interface);
                if (StringView { interface, strlen(interface) } == bluez_adapter_interface)
                    m_adapters.remove(ByteString { object_path });
            }
            did_change_availability();
            return;
        }

        if (dbus_message_is_signal(message, DBUS_INTERFACE_PROPERTIES, "PropertiesChanged") && dbus_message_has_signature(message, "sa{sv}as")) {
            char const* interface = nullptr;
            dbus_message_iter_get_basic(&arguments, &interface);
            dbus_message_iter_next(&arguments);
            did_find_properties({ path, strlen(path) }, { interface, strlen(interface) }, arguments);
            did_change_availability();
        }
    }

    // Reads the interfaces of an object, each with its properties.
    void did_find_interfaces(StringView path, DBusMessageIter& interfaces)
    {
        for_each_entry(interfaces, [&](StringView interface, DBusMessageIter& properties) {
            did_find_properties(path, interface, properties);
        });
    }

    // Reads properties of an interface of an object, which are all of them for an object that is new to the scan, and
    // the ones that changed for other objects.
    void did_find_properties(StringView path, StringView interface, DBusMessageIter& properties)
    {
        if (interface == bluez_adapter_interface) {
            auto& adapter = m_adapters.ensure(ByteString { path });
            for_each_property(properties, [&](StringView name, DBusMessageIter& value) {
                if (name != "Powered"sv || dbus_message_iter_get_arg_type(&value) != DBUS_TYPE_BOOLEAN)
                    return;
                dbus_bool_t is_powered = FALSE;
                dbus_message_iter_get_basic(&value, &is_powered);
                adapter.is_powered = is_powered;
            });
            if (!adapter.is_powered) {
                // NB: An adapter that goes off ends its discoveries.
                adapter.discovery = Discovery::NotStarted;
            } else if (adapter.discovery == Discovery::NotStarted) {
                start_discovery(ByteString { path });
            }
            return;
        }

        if (interface == bluez_device_interface) {
            for_each_property(properties, [&](StringView name, DBusMessageIter& value) {
                if (name == "ServiceData"sv)
                    did_find_service_data(value);
            });
        }
    }

    // Reads the service data of a device, which BlueZ keeps from the adverts of the device.
    void did_find_service_data(DBusMessageIter& all_service_data)
    {
        for_each_property(all_service_data, [&](StringView service_uuid, DBusMessageIter& service_data) {
            if (!m_service_uuids.contains_slow(service_uuid))
                return;
            if (dbus_message_iter_get_arg_type(&service_data) != DBUS_TYPE_ARRAY || dbus_message_iter_get_element_type(&service_data) != DBUS_TYPE_BYTE)
                return;
            DBusMessageIter bytes;
            dbus_message_iter_recurse(&service_data, &bytes);
            u8 const* data = nullptr;
            int size = 0;
            dbus_message_iter_get_fixed_array(&bytes, &data, &size);
            // NB: The device is not trusted. An advert has 31 bytes at most, and an extended one has 255.
            if (!data || size <= 0 || size > 255)
                return;
            auto advert = ByteBuffer::copy(data, static_cast<size_t>(size));
            if (advert.is_error())
                return;
            // NB: The one who listens can stop the scan, which must not happen while the connection gives a message.
            Core::deferred_invoke([scan = NonnullRefPtr { *this }, advert = advert.release_value()] {
                if (!scan->m_is_stopped && scan->m_on_advert)
                    scan->m_on_advert(advert);
            });
        });
    }

    void start_discovery(ByteString const& adapter_path)
    {
        // NB: The calls go to the daemon that told of the adapter, and not to the daemon that has the name of BlueZ
        //     when the bus gets them.
        VERIFY(!m_daemon_unique_name.is_empty());
        auto discovery_call = ++m_discovery_call_count;
        auto& adapter = m_adapters.ensure(adapter_path);
        adapter.discovery = Discovery::Starting;
        adapter.discovery_call = discovery_call;

        // NB: A phone advertises with Bluetooth Low Energy only. It sends the same advert again and again, and the
        //     first can come before the user is done with the QR code of another ceremony, so BlueZ must tell of
        //     every one of them. The discovery has no filter for the services, because a phone advertises with
        //     service data, and without the service in its list of services.
        auto* set_filter = dbus_message_new_method_call(m_daemon_unique_name.characters(), adapter_path.characters(), bluez_adapter_interface, "SetDiscoveryFilter");
        DBusMessageIter arguments;
        dbus_message_iter_init_append(set_filter, &arguments);
        DBusMessageIter filter;
        VERIFY(dbus_message_iter_open_container(&arguments, DBUS_TYPE_ARRAY, "{sv}", &filter));
        auto append_entry = [&](char const* name, int type, char const* signature, void const* value) {
            DBusMessageIter entry;
            DBusMessageIter variant;
            VERIFY(dbus_message_iter_open_container(&filter, DBUS_TYPE_DICT_ENTRY, nullptr, &entry));
            VERIFY(dbus_message_iter_append_basic(&entry, DBUS_TYPE_STRING, &name));
            VERIFY(dbus_message_iter_open_container(&entry, DBUS_TYPE_VARIANT, signature, &variant));
            VERIFY(dbus_message_iter_append_basic(&variant, type, value));
            VERIFY(dbus_message_iter_close_container(&entry, &variant));
            VERIFY(dbus_message_iter_close_container(&filter, &entry));
        };
        char const* transport = "le";
        append_entry("Transport", DBUS_TYPE_STRING, DBUS_TYPE_STRING_AS_STRING, &transport);
        dbus_bool_t duplicate_data = TRUE;
        append_entry("DuplicateData", DBUS_TYPE_BOOLEAN, DBUS_TYPE_BOOLEAN_AS_STRING, &duplicate_data);
        VERIFY(dbus_message_iter_close_container(&arguments, &filter));
        // NB: A discovery without the filter still finds the phone, so what BlueZ says about the filter is of no use.
        dbus_message_set_no_reply(set_filter, TRUE);
        dbus_connection_send(m_bus->connection(), set_filter, nullptr);
        dbus_message_unref(set_filter);

        auto* start = dbus_message_new_method_call(m_daemon_unique_name.characters(), adapter_path.characters(), bluez_adapter_interface, "StartDiscovery");
        call(start, [this, adapter_path, discovery_call, generation = m_daemon_generation](DBusMessage& reply) {
            if (generation != m_daemon_generation)
                return;
            auto adapter = m_adapters.find(adapter_path);
            // NB: The adapter can have gone away, or off, or off and on again, while BlueZ made this answer.
            if (adapter == m_adapters.end() || adapter->value.discovery != Discovery::Starting || adapter->value.discovery_call != discovery_call)
                return;
            // NB: BlueZ also answers InProgress when the controller rejects the request, so only a normal reply proves that a discovery runs.
            if (dbus_message_get_type(&reply) == DBUS_MESSAGE_TYPE_METHOD_RETURN)
                adapter->value.discovery = Discovery::Started;
            else if (dbus_message_is_error(&reply, DBUS_ERROR_ACCESS_DENIED))
                adapter->value.discovery = Discovery::NotAllowed;
            else
                adapter->value.discovery = Discovery::Failed;
            did_change_availability();
        });
    }

    Optional<BluetoothAdvertScanner::Availability> availability() const
    {
        using Availability = BluetoothAdvertScanner::Availability;
        if (m_is_refused)
            return Availability::NotAllowed;

        bool is_starting = false;
        bool is_not_allowed = false;
        bool is_off = false;
        for (auto const& [path, adapter] : m_adapters) {
            switch (adapter.discovery) {
            case Discovery::Started:
                return Availability::Available;
            case Discovery::Starting:
                is_starting = true;
                break;
            case Discovery::NotAllowed:
                is_not_allowed = true;
                break;
            case Discovery::NotStarted:
                is_off = true;
                break;
            case Discovery::Failed:
                break;
            }
        }
        // NB: BlueZ says in a moment what the scan can do.
        if (is_starting || !m_has_objects)
            return {};
        if (is_not_allowed)
            return Availability::NotAllowed;
        // NB: An adapter of the kernel that BlueZ cannot scan with is off, or BlueZ itself is off or has a problem
        //     with it. The user can do something about each of these, which is not so for a machine with no adapter.
        return is_off || kernel_has_adapter() ? Availability::PoweredOff : Availability::NotSupported;
    }

    void did_change_availability()
    {
        auto availability = this->availability();
        if (!availability.has_value() || availability == m_availability)
            return;
        m_availability = availability;
        Core::deferred_invoke([scan = NonnullRefPtr { *this }, availability = *availability] {
            if (!scan->m_is_stopped && scan->m_on_availability_change)
                scan->m_on_availability_change(availability);
        });
    }

    BluetoothAdvertScanner::OnAdvert m_on_advert;
    BluetoothAdvertScanner::OnAvailabilityChange m_on_availability_change;
    Vector<ByteString> m_service_uuids;
    bool m_is_stopped { false };

    RefPtr<DBusEventLoopConnection> m_bus;
    // The name that the bus gave to the connection of the BlueZ daemon, when the daemon said something.
    ByteString m_daemon_unique_name;
    // The adapters of BlueZ, by their object paths.
    HashMap<ByteString, Adapter> m_adapters;
    // Goes up when the name of BlueZ changes hands, so the answer of a daemon that went away is told apart.
    u64 m_daemon_generation { 0 };
    u64 m_discovery_call_count { 0 };
    // Whether BlueZ said which adapters it has, or no BlueZ is there to say it.
    bool m_has_objects { false };
    // Whether the bus does not let the browser talk to BlueZ.
    bool m_is_refused { false };
    // What the one who listens knows.
    Optional<BluetoothAdvertScanner::Availability> m_availability;
};

class BluetoothAdvertScannerLinux final : public BluetoothAdvertScanner {
public:
    virtual ~BluetoothAdvertScannerLinux() override { stop(); }

    virtual void start(Vector<u16> service_uuids, OnAdvert on_advert, OnAvailabilityChange on_availability_change) override
    {
        stop();
        m_scan = adopt_ref(*new BlueZScan(service_uuids, move(on_advert), move(on_availability_change)));
        m_scan->start();
    }

    virtual void stop() override
    {
        if (!m_scan)
            return;
        m_scan->stop();
        m_scan = nullptr;
    }

private:
    RefPtr<BlueZScan> m_scan;
};

bool BluetoothAdvertScanner::is_supported()
{
    // NB: Many machines have no Bluetooth adapter. A phone cannot answer on those, so the user gets no QR code there.
    return kernel_has_adapter();
}

OwnPtr<BluetoothAdvertScanner> BluetoothAdvertScanner::create()
{
    if (!is_supported())
        return {};
    return make<BluetoothAdvertScannerLinux>();
}

}
