/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/OwnPtr.h>
#include <LibCore/IOSurface.h>

#if !defined(AK_OS_MACOS)
static_assert(false, "This file must only be used for macOS");
#endif

#import <CoreGraphics/CoreGraphics.h>
#import <IOSurface/IOSurface.h>

namespace Core {

template<typename T>
class RefAutoRelease {
    AK_MAKE_NONCOPYABLE(RefAutoRelease);

public:
    RefAutoRelease(T ref)
        : m_ref(ref)
    {
    }

    ~RefAutoRelease()
    {
        if (m_ref)
            CFRelease(m_ref);
        m_ref = nullptr;
    }

    T ref() const { return m_ref; }

private:
    T m_ref { nullptr };
};

struct IOSurfaceHandle::IOSurfaceRefWrapper {
    AK_ALLOC_WITH_KMALLOC;

    IOSurfaceRef ref;
};

void IOSurfaceHandle::initialize()
{
    // Querying the row alignment initializes the IOSurface connection without allocating a surface.
    (void)IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, 0);
}

IOSurfaceHandle::IOSurfaceHandle(OwnPtr<IOSurfaceRefWrapper>&& ref_wrapper)
    : m_ref_wrapper(move(ref_wrapper))
{
}

IOSurfaceHandle::IOSurfaceHandle(IOSurfaceHandle&& other) = default;
IOSurfaceHandle& IOSurfaceHandle::operator=(IOSurfaceHandle&& other) = default;

IOSurfaceHandle::~IOSurfaceHandle()
{
    if (m_ref_wrapper)
        CFRelease(m_ref_wrapper->ref);
}

// A consumer that displays the surface directly, such as a CALayer, takes its color space from this property and
// would otherwise treat the sRGB pixels as being in the display's color space.
static CFPropertyListRef srgb_color_space_property_list()
{
    static CFPropertyListRef property_list = [] {
        auto* color_space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        auto* list = CGColorSpaceCopyPropertyList(color_space);
        CGColorSpaceRelease(color_space);
        return list;
    }();
    return property_list;
}

IOSurfaceHandle IOSurfaceHandle::create(int width, int height)
{
    return MUST(try_create(width, height));
}

ErrorOr<IOSurfaceHandle> IOSurfaceHandle::try_create(int width, int height)
{
    auto surface = TRY(try_create_with_pixel_format(width, height, 4, 'BGRA'));
    IOSurfaceSetValue(static_cast<IOSurfaceRef>(surface.core_foundation_pointer()), CFSTR("IOSurfaceColorSpace"), srgb_color_space_property_list());
    return surface;
}

ErrorOr<IOSurfaceHandle> IOSurfaceHandle::try_create_with_four_bytes_per_pixel(int width, int height, u32 pixel_format)
{
    return try_create_with_pixel_format(width, height, 4, pixel_format);
}

ErrorOr<IOSurfaceHandle> IOSurfaceHandle::try_create_for_high_dynamic_range(int width, int height)
{
    static CFPropertyListRef extended_srgb = [] {
        RefAutoRelease color_space { CGColorSpaceCreateWithName(kCGColorSpaceExtendedSRGB) };
        return CGColorSpaceCopyPropertyList(color_space.ref());
    }();
    auto surface = TRY(try_create_with_pixel_format(width, height, 8, 'RGhA'));
    IOSurfaceSetValue(static_cast<IOSurfaceRef>(surface.core_foundation_pointer()), CFSTR("IOSurfaceColorSpace"), extended_srgb);
    return surface;
}

void IOSurfaceHandle::set_content_headroom(float headroom) const
{
    if (__builtin_available(macOS 15.0, *)) {
        RefAutoRelease value { CFNumberCreate(kCFAllocatorDefault, kCFNumberFloatType, &headroom) };
        if (value.ref())
            IOSurfaceSetValue(m_ref_wrapper->ref, kIOSurfaceContentHeadroom, value.ref());
    }
}

ErrorOr<IOSurfaceHandle> IOSurfaceHandle::try_create_with_pixel_format(int width, int height, int bytes_per_element, u32 pixel_format)
{
    RefAutoRelease<CFNumberRef> width_number = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &width);
    RefAutoRelease<CFNumberRef> height_number = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &height);
    RefAutoRelease<CFNumberRef> bytes_per_element_number = CFNumberCreate(kCFAllocatorDefault, kCFNumberIntType, &bytes_per_element);
    RefAutoRelease<CFNumberRef> pixel_format_number = CFNumberCreate(kCFAllocatorDefault, kCFNumberSInt32Type, &pixel_format);

    RefAutoRelease<CFMutableDictionaryRef> props = CFDictionaryCreateMutable(kCFAllocatorDefault,
        0,
        &kCFTypeDictionaryKeyCallBacks,
        &kCFTypeDictionaryValueCallBacks);
    if (!width_number.ref() || !height_number.ref() || !bytes_per_element_number.ref() || !pixel_format_number.ref() || !props.ref())
        return Error::from_errno(ENOMEM);

    CFDictionarySetValue(props.ref(), kIOSurfaceWidth, width_number.ref());
    CFDictionarySetValue(props.ref(), kIOSurfaceHeight, height_number.ref());
    CFDictionarySetValue(props.ref(), kIOSurfaceBytesPerElement, bytes_per_element_number.ref());
    CFDictionarySetValue(props.ref(), kIOSurfacePixelFormat, pixel_format_number.ref());

    auto* ref = IOSurfaceCreate(props.ref());
    if (!ref)
        return Error::from_string_literal("Could not create an IOSurface");
    return IOSurfaceHandle(make<IOSurfaceRefWrapper>(ref));
}

size_t IOSurfaceHandle::bytes_per_row_aligned_as_the_system_aligns_it(size_t minimum_bytes_per_row)
{
    return IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, minimum_bytes_per_row);
}

u32 IOSurfaceHandle::id() const
{
    return IOSurfaceGetID(m_ref_wrapper->ref);
}

MachPort IOSurfaceHandle::create_mach_port() const
{
    auto port = IOSurfaceCreateMachPort(m_ref_wrapper->ref);
    return MachPort::adopt_right(port, MachPort::PortRight::Send);
}

IOSurfaceHandle IOSurfaceHandle::from_ref(void* io_surface_ref)
{
    auto* ref = static_cast<IOSurfaceRef>(io_surface_ref);
    VERIFY(ref);
    CFRetain(ref);
    return IOSurfaceHandle(make<IOSurfaceRefWrapper>(ref));
}

bool IOSurfaceHandle::is_in_use() const
{
    return IOSurfaceIsInUse(m_ref_wrapper->ref);
}

ErrorOr<IOSurfaceHandle> IOSurfaceHandle::from_mach_port(MachPort const& port)
{
    // NOTE: This call does not destroy the port
    auto* ref = IOSurfaceLookupFromMachPort(port.port());
    if (!ref)
        return Error::from_string_literal("Port is not an IOSurface send right");
    return IOSurfaceHandle(make<IOSurfaceRefWrapper>(ref));
}

size_t IOSurfaceHandle::alloc_size() const
{
    return IOSurfaceGetAllocSize(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::width() const
{
    return IOSurfaceGetWidth(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::height() const
{
    return IOSurfaceGetHeight(m_ref_wrapper->ref);
}

u32 IOSurfaceHandle::pixel_format() const
{
    return IOSurfaceGetPixelFormat(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::plane_count() const
{
    return IOSurfaceGetPlaneCount(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::plane_width(size_t plane) const
{
    return IOSurfaceGetWidthOfPlane(m_ref_wrapper->ref, plane);
}

size_t IOSurfaceHandle::plane_height(size_t plane) const
{
    return IOSurfaceGetHeightOfPlane(m_ref_wrapper->ref, plane);
}

size_t IOSurfaceHandle::bytes_per_element() const
{
    return IOSurfaceGetBytesPerElement(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::bytes_per_row() const
{
    return IOSurfaceGetBytesPerRow(m_ref_wrapper->ref);
}

void* IOSurfaceHandle::data() const
{
    return IOSurfaceGetBaseAddress(m_ref_wrapper->ref);
}

size_t IOSurfaceHandle::bytes_per_row_of_plane(size_t plane) const
{
    return IOSurfaceGetBytesPerRowOfPlane(m_ref_wrapper->ref, plane);
}

void* IOSurfaceHandle::data_of_plane(size_t plane) const
{
    return IOSurfaceGetBaseAddressOfPlane(m_ref_wrapper->ref, plane);
}

bool IOSurfaceHandle::lock_for_writing() const
{
    return IOSurfaceLock(m_ref_wrapper->ref, 0, nullptr) == kIOReturnSuccess;
}

void IOSurfaceHandle::unlock_after_writing() const
{
    VERIFY(IOSurfaceUnlock(m_ref_wrapper->ref, 0, nullptr) == kIOReturnSuccess);
}

bool IOSurfaceHandle::lock_read_only() const
{
    return IOSurfaceLock(m_ref_wrapper->ref, kIOSurfaceLockReadOnly, nullptr) == kIOReturnSuccess;
}

void IOSurfaceHandle::unlock_read_only() const
{
    IOSurfaceUnlock(m_ref_wrapper->ref, kIOSurfaceLockReadOnly, nullptr);
}

void* IOSurfaceHandle::core_foundation_pointer() const
{
    return m_ref_wrapper->ref;
}

}
