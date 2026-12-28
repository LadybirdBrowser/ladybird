/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Function.h>
#include <AK/LexicalPath.h>
#include <AK/Utf16String.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibCore/Resource.h>
#include <LibGfx/Font/FontDatabase.h>
#include <LibGfx/RustFFI.h>
#include <LibIPC/TransportHandleFFI.h>

namespace Gfx {

extern "C" void const* ladybird_gfx_process_font_database();

}

namespace Gfx::FontDatabase {

static intptr_t release_handle(Core::Handle handle)
{
#if defined(AK_OS_WINDOWS)
    return reinterpret_cast<intptr_t>(handle.release());
#else
    return handle.release();
#endif
}

ErrorOr<void> install_font_service(IPC::ChannelEnd<FontClientEndpoint> const& end, IPC::File catalog, u64 catalog_size, u64 generation)
{
    bool connected = false;
    TRY(end.handle().hand_over_to_rust([&](LadybirdIPCTransportHandle transport) {
        connected = FFI::font_database_rust_install_font_service(transport, release_handle(catalog.take_handle()), catalog_size, generation);
    }));
    if (!connected)
        return Error::from_string_literal("Unable to connect to the font service");
    return {};
}

void install_fonts_of_this_process(Optional<StringView> uri)
{
    auto uri_bytes = uri.value_or({}).bytes();
    FFI::font_database_rust_install_fonts_of_this_process(uri.has_value() ? &uri_bytes : nullptr);
}

bool is_installed()
{
    return ladybird_gfx_process_font_database() != nullptr;
}

size_t fallback_typeface_count()
{
    return FFI::font_database_rust_fallback_count();
}

}

extern "C" {
void ladybird_gfx_path_of_resource(ReadonlyBytes uri, void* context, void (*receive)(void*, ReadonlyBytes path));
void ladybird_gfx_visit_files_at(ReadonlyBytes path, void* context, void (*visit)(void*, ReadonlyBytes path));
intptr_t ladybird_gfx_open_font_file(ReadonlyBytes path);
size_t ladybird_gfx_casefold(ReadonlySpan<char16_t>);
}

extern "C" void ladybird_gfx_path_of_resource(ReadonlyBytes uri, void* context, void (*receive)(void*, ReadonlyBytes path))
{
    auto resource = Core::Resource::load_from_uri(StringView { uri });
    if (resource.is_error()) {
        if (!resource.error().is_errno() || resource.error().code() != ENOENT)
            dbgln("Unable to find the resource '{}': {}", StringView { uri }, resource.error());
        return;
    }
    auto path = resource.value()->filesystem_path();
    receive(context, path.bytes());
}

static ErrorOr<void> visit_files_at(StringView path, Function<void(StringView)> const& visit)
{
    auto status = TRY(Core::File::stat(path));
    if (!S_ISDIR(status.st_mode)) {
        visit(path);
        return {};
    }
    Core::DirIterator entries { path, Core::DirIterator::SkipParentAndBaseDir };
    if (entries.has_error())
        return entries.error();
    while (entries.has_next()) {
        // What cannot be read is left out, such as a link to a file that is gone.
        (void)visit_files_at(LexicalPath::join(path, entries.next_path()).string(), visit);
    }
    return {};
}

extern "C" void ladybird_gfx_visit_files_at(ReadonlyBytes path, void* context, void (*visit)(void*, ReadonlyBytes path))
{
    auto result = visit_files_at(StringView { path }, [&](StringView file_path) { visit(context, file_path.bytes()); });
    if (result.is_error() && (!result.error().is_errno() || result.error().code() != ENOENT))
        dbgln("Unable to read the font files at '{}': {}", StringView { path }, result.error());
}

extern "C" intptr_t ladybird_gfx_open_font_file(ReadonlyBytes path)
{
    auto file = Core::File::open(StringView { path }, Core::File::OpenMode::Read);
    if (file.is_error())
        return Gfx::FontDatabase::release_handle({});
    return Gfx::FontDatabase::release_handle(file.value()->leak_handle());
}

extern "C" size_t ladybird_gfx_casefold(ReadonlySpan<char16_t> text)
{
    return Utf16String::from_utf16({ text.data(), text.size() }).to_casefold().into_raw();
}
