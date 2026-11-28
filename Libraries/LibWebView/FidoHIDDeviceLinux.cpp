/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/LexicalPath.h>
#include <AK/StringUtils.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebView/FidoHIDDevice.h>

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <unistd.h>

namespace WebView {

// https://fidoalliance.org/specs/fido-v2.1-ps-20210615/fido-client-to-authenticator-protocol-v2.1-ps-20210615.html
// The FIDO Alliance usage page, and its usage for a CTAPHID authenticator device.
static constexpr u32 fido_usage_page = 0xf1d0;
static constexpr u32 fido_usage_ctaphid = 0x01;

// The kernel shows each HID device as a hidraw node, and its report descriptor in sysfs.
static constexpr auto hidraw_class_directory = "/sys/class/hidraw"sv;

// https://www.usb.org/sites/default/files/hid1_11.pdf
// 6.2.2.2 Short Items
// Whether the first collection of the report descriptor is the application collection of a CTAPHID authenticator.
static bool is_fido_report_descriptor(ReadonlyBytes descriptor)
{
    static constexpr u8 long_item_prefix = 0xfe;
    static constexpr u8 item_type_main = 0;
    static constexpr u8 item_type_global = 1;
    static constexpr u8 item_type_local = 2;
    static constexpr u8 main_item_tag_collection = 0xa;
    static constexpr u32 collection_type_application = 0x01;
    static constexpr u8 global_item_tag_usage_page = 0x0;
    static constexpr u8 global_item_tag_push = 0xa;
    static constexpr u8 global_item_tag_pop = 0xb;
    static constexpr u8 local_item_tag_usage = 0x0;

    Optional<u32> usage_page;
    // The usage pages that Push keeps for Pop to give back. The usage page is the only global item that this reads.
    Vector<Optional<u32>, 4> pushed_usage_pages;
    Optional<u32> usage;
    // The usage page that the usage names by itself, when it does.
    Optional<u32> usage_page_of_usage;
    size_t offset = 0;
    while (offset < descriptor.size()) {
        auto prefix = descriptor[offset++];
        if (prefix == long_item_prefix) {
            if (offset >= descriptor.size())
                return false;
            // NB: A long item has the size of its data in the byte after the prefix, and then its tag.
            offset += 2u + descriptor[offset];
            continue;
        }
        static constexpr size_t data_sizes[] = { 0, 1, 2, 4 };
        auto data_size = data_sizes[prefix & 0x3];
        auto type = (prefix >> 2) & 0x3;
        auto tag = prefix >> 4;
        if (data_size > descriptor.size() - offset)
            return false;
        u32 data = 0;
        for (size_t i = 0; i < data_size; ++i)
            data |= static_cast<u32>(descriptor[offset + i]) << (8 * i);
        offset += data_size;

        if (type == item_type_global && tag == global_item_tag_usage_page) {
            usage_page = data;
        } else if (type == item_type_global && tag == global_item_tag_push) {
            pushed_usage_pages.append(usage_page);
        } else if (type == item_type_global && tag == global_item_tag_pop) {
            // NB: A Pop without a Push before it makes the descriptor invalid.
            if (pushed_usage_pages.is_empty())
                return false;
            usage_page = pushed_usage_pages.take_last();
        } else if (type == item_type_local && tag == local_item_tag_usage) {
            // NB: The first usage before a collection is the usage of the collection.
            if (usage.has_value())
                continue;
            // NB: A usage of four bytes has its usage page in the high half. That page is for this usage only, so it
            //     does not take the place of the usage page that the other usages have.
            if (data_size == 4) {
                usage_page_of_usage = data >> 16;
                data &= 0xffff;
            }
            usage = data;
        } else if (type == item_type_main && tag == main_item_tag_collection) {
            auto const& usage_page_of_collection = usage_page_of_usage.has_value() ? usage_page_of_usage : usage_page;
            return data == collection_type_application && usage_page_of_collection == fido_usage_page && usage == fido_usage_ctaphid;
        }
    }
    return false;
}

struct ConnectedDevice {
    // The name of the hidraw node, such as "hidraw3".
    ByteString name;
    u64 id { 0 };
};

// NB: The kernel gives the number of a hidraw node to the next device when the node goes away, so the node does not
//     tell a device from the one that was there before it. The kernel also numbers the HID devices as they connect,
//     and never gives one of those numbers again. That number ends the name of the device in sysfs, in hexadecimal
//     after a dot, as in "0003:1050:0407.001A".
static Optional<u64> id_of(StringView name)
{
    auto device = FileSystem::real_path(ByteString::formatted("{}/{}/device", hidraw_class_directory, name));
    if (device.is_error())
        return {};
    auto device_name = LexicalPath::basename(device.release_value());
    auto dot = device_name.find_last('.');
    if (!dot.has_value())
        return {};
    return AK::parse_hexadecimal_number<u64>(device_name.substring_view(*dot + 1));
}

static Vector<ConnectedDevice> connected_devices()
{
    Vector<ConnectedDevice> devices;
    Core::DirIterator iterator { hidraw_class_directory, Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        // NB: The node can get another device while its descriptor is read. An id that is the same before and after
        //     the read is of the device whose descriptor it is, because the kernel does not give an id again.
        auto id = id_of(name);
        if (!id.has_value())
            continue;
        auto descriptor_path = ByteString::formatted("{}/{}/device/report_descriptor", hidraw_class_directory, name);
        auto file = Core::File::open(descriptor_path, Core::File::OpenMode::Read);
        if (file.is_error())
            continue;
        auto descriptor = file.value()->read_until_eof();
        if (descriptor.is_error() || !is_fido_report_descriptor(descriptor.value()))
            continue;
        if (id_of(name) != id)
            continue;
        // NB: A key whose node the user cannot open is not one that the browser can reach, such as where no udev rule
        //     gives the node to the user of the seat, or in a sandbox that has no devices. The user is not sent to it.
        if (Core::System::access(ByteString::formatted("/dev/{}", name), R_OK | W_OK).is_error())
            continue;
        devices.append({ move(name), *id });
    }
    return devices;
}

class FidoHIDDeviceLinux final : public FidoHIDDevice {
public:
    static ErrorOr<NonnullOwnPtr<FidoHIDDeviceLinux>> open(ConnectedDevice const& device)
    {
        // NB: The system gives the user of the seat access to the nodes of security keys. Without that, this fails.
        auto fd = TRY(Core::System::open(ByteString::formatted("/dev/{}", device.name), O_RDWR | O_CLOEXEC | O_NONBLOCK));
        // NB: The key can go away between the enumeration and the open, and the kernel can give its node to another
        //     device. The node keeps its device for as long as it is open, and the kernel never gives an id again, so
        //     a node that still has the id of the enumeration is the device that was found. Without this, a PIN could
        //     go to a device that the user did not choose.
        if (id_of(device.name) != device.id) {
            ::close(fd);
            return Error::from_string_literal("The HID device is not the one that was found");
        }
        return adopt_own(*new FidoHIDDeviceLinux(fd, device.id));
    }

    virtual ~FidoHIDDeviceLinux() override
    {
        ::close(m_fd);
    }

    virtual u64 id() const override { return m_id; }

    virtual ErrorOr<void> write_report(ReadonlyBytes report) override
    {
        VERIFY(report.size() == report_size);
        // NB: A hidraw write starts with the report ID. A FIDO device has no report IDs, so that is 0.
        Array<u8, report_size + 1> buffer {};
        report.copy_to(buffer.span().slice(1));
        ssize_t written = 0;
        do {
            written = ::write(m_fd, buffer.data(), buffer.size());
        } while (written < 0 && errno == EINTR);
        if (written != static_cast<ssize_t>(buffer.size()))
            return Error::from_string_literal("Could not send a report to the HID device");
        return {};
    }

    virtual ErrorOr<Optional<Report>> read_report(u32 timeout_in_milliseconds) override
    {
        pollfd poll_fd { .fd = m_fd, .events = POLLIN, .revents = 0 };
        // NB: A wait that a signal ends goes on for the time that is left, so that signals cannot make it longer.
        auto deadline = MonotonicTime::now() + AK::Duration::from_milliseconds(timeout_in_milliseconds);
        int ready = 0;
        do {
            auto time_left = max(deadline - MonotonicTime::now(), AK::Duration::zero());
            ready = ::poll(&poll_fd, 1, static_cast<int>(time_left.to_milliseconds()));
        } while (ready < 0 && errno == EINTR);
        if (ready < 0)
            return Error::from_errno(errno);
        if (ready == 0)
            return OptionalNone {};
        if (!(poll_fd.revents & POLLIN))
            return Error::from_string_literal("The HID device was removed");

        // NB: A hidraw read gives at most the bytes that it is asked for, and drops the rest of a longer report. The
        //     buffer has one more byte, so that a longer report does not look like one of the right size.
        Array<u8, report_size + 1> buffer {};
        ssize_t read_size = 0;
        do {
            read_size = ::read(m_fd, buffer.data(), buffer.size());
        } while (read_size < 0 && errno == EINTR);
        if (read_size < 0) {
            if (errno == EAGAIN)
                return OptionalNone {};
            return Error::from_errno(errno);
        }
        // NB: A report of another size is not a CTAPHID report.
        if (static_cast<size_t>(read_size) != report_size)
            return OptionalNone {};
        Report report {};
        buffer.span().trim(report_size).copy_to(report.span());
        return report;
    }

private:
    FidoHIDDeviceLinux(int fd, u64 id)
        : m_fd(fd)
        , m_id(id)
    {
    }

    int m_fd { -1 };
    u64 m_id { 0 };
};

Vector<NonnullOwnPtr<FidoHIDDevice>> FidoHIDDevice::open_new_devices(HashTable<u64> const& known_device_ids)
{
    Vector<NonnullOwnPtr<FidoHIDDevice>> opened;
    for (auto const& device : connected_devices()) {
        if (known_device_ids.contains(device.id))
            continue;
        if (auto result = FidoHIDDeviceLinux::open(device); !result.is_error())
            opened.append(result.release_value());
    }
    return opened;
}

bool FidoHIDDevice::is_any_connected()
{
    return !connected_devices().is_empty();
}

}
