/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Noncopyable.h>
#include <AK/OwnPtr.h>
#include <LibCore/Export.h>
#include <LibCore/MachPort.h>

namespace Core {

class CORE_API IOSurfaceHandle {
    AK_MAKE_NONCOPYABLE(IOSurfaceHandle);

public:
    static void initialize();

    IOSurfaceHandle(IOSurfaceHandle&& other);
    IOSurfaceHandle& operator=(IOSurfaceHandle&& other);

    static IOSurfaceHandle create(int width, int height);
    static ErrorOr<IOSurfaceHandle> try_create(int width, int height);
    static ErrorOr<IOSurfaceHandle> from_mach_port(MachPort const& port);

    static ErrorOr<IOSurfaceHandle> try_create_with_four_bytes_per_pixel(int width, int height, u32 pixel_format);
    // A half-float RGBA surface in extended sRGB.
    static ErrorOr<IOSurfaceHandle> try_create_for_high_dynamic_range(int width, int height);
    static size_t bytes_per_row_aligned_as_the_system_aligns_it(size_t minimum_bytes_per_row);

    // Adopts a surface owned by someone else, such as one a decoder hands back, by retaining it.
    static IOSurfaceHandle from_ref(void* io_surface_ref);

    bool is_in_use() const;
    void set_content_headroom(float) const;

    MachPort create_mach_port() const;

    u32 id() const;

    size_t width() const;
    size_t height() const;

    // The four character code the surface was allocated with, such as '420v' for biplanar 8-bit YCbCr.
    u32 pixel_format() const;
    size_t plane_count() const;
    size_t alloc_size() const;
    size_t plane_width(size_t plane) const;
    size_t plane_height(size_t plane) const;
    size_t bytes_per_element() const;
    size_t bytes_per_row() const;
    void* data() const;

    size_t bytes_per_row_of_plane(size_t plane) const;
    void* data_of_plane(size_t plane) const;

    // Reading a surface's data with the CPU requires holding this lock for the duration of the read.
    bool lock_read_only() const;
    void unlock_read_only() const;

    [[nodiscard]] bool lock_for_writing() const;
    void unlock_after_writing() const;

    void* core_foundation_pointer() const;

    ~IOSurfaceHandle();

private:
    struct IOSurfaceRefWrapper;
    static ErrorOr<IOSurfaceHandle> try_create_with_pixel_format(int width, int height, int bytes_per_element, u32 pixel_format);

    IOSurfaceHandle(OwnPtr<IOSurfaceRefWrapper>&&);

    OwnPtr<IOSurfaceRefWrapper> m_ref_wrapper;
};

}
