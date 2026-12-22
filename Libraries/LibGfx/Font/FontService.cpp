/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/FontService.h>
#include <LibIPC/TransportHandleFFI.h>

namespace Gfx {

NonnullOwnPtr<FontService> FontService::create(ReadonlySpan<String> additional_font_directories)
{
    Vector<ReadonlyBytes> directories;
    for (auto const& directory : additional_font_directories)
        directories.append(directory.bytes());
    return adopt_own(*new FontService(FFI::font_service_rust_create(directories.span())));
}

FontService::~FontService()
{
    FFI::font_service_rust_destroy(m_host);
}

ErrorOr<IPC::ChannelEnd<FontClientEndpoint>> FontService::connect()
{
    Optional<IPC::TransportHandle> handle;
    if (!FFI::font_service_rust_connect(m_host, &handle, [](void* handle, LadybirdIPCTransportHandle ffi_handle) {
            *static_cast<Optional<IPC::TransportHandle>*>(handle) = IPC::transport_handle_from_ffi(ffi_handle);
        }))
        return Error::from_string_literal("Unable to connect to the font service");
    return IPC::ChannelEnd<FontClientEndpoint> { handle.release_value() };
}

ErrorOr<FontService::Catalog> FontService::clone_catalog()
{
    ptrdiff_t file = -1;
    Catalog catalog;
    if (!FFI::font_service_rust_clone_catalog(m_host, &file, &catalog.size, &catalog.generation))
        return Error::from_string_literal("Unable to share the font catalog");
#if defined(AK_OS_WINDOWS)
    catalog.file = IPC::File::adopt_handle(Core::Handle::adopt(reinterpret_cast<void*>(file)));
#else
    catalog.file = IPC::File::adopt_fd(static_cast<int>(file));
#endif
    return catalog;
}

}
