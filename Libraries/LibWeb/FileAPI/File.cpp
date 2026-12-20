/*
 * Copyright (c) 2022-2024, Kenneth Myhra <kennethmyhra@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/MimeData.h>
#include <LibWeb/FileAPI/File.h>

namespace Web::FileAPI {

extern "C" {

// Defined in Bindings/Rust/src/file_api/exports.rs.
void* web_file_create(ReadonlyBytes, FlatPtr file_name, FlatPtr type, bool has_last_modified, i64 last_modified);
File* web_file_create_from_handle(Core::Handle::NativeType, FlatPtr name, FlatPtr type, bool has_last_modified, i64 last_modified);
FlatPtr web_file_name(void* file);
i64 web_file_last_modified(void* file);
}

GC::Ref<File> File::create(ReadonlyBytes bytes, Utf16String file_name, Utf16String type, Optional<i64> last_modified)
{
    auto* file = web_file_create(bytes, move(file_name).into_raw(), move(type).into_raw(), last_modified.has_value(), last_modified.value_or(0));
    return GC::Ref { *static_cast<File*>(file) };
}

GC::Ptr<File> File::create_from_selected_file(HTML::SelectedFile& selected, Optional<Utf16String> supplied_type)
{
    // INTEROP: Other engines take the type of a selected file from its name, and leave it empty when the name does
    //          not say. Sniffing the contents would type an SVG image as text/plain.
    auto type = supplied_type.value_or_lazy_evaluated([&] {
        auto mime_type = Core::guess_mime_type_based_on_filename(selected.name().to_utf8());
        if (mime_type == "application/octet-stream"sv || mime_type.starts_with("extra/"sv))
            return Utf16String {};
        return Utf16String::from_ascii_without_validation(mime_type.bytes());
    });
    if (auto const* bytes = selected.file_or_contents().get_pointer<ByteBuffer>())
        return create(*bytes, selected.name(), move(type), selected.last_modified());
    auto handle = selected.file_or_contents().get<IPC::File>().take_handle();
    // FIXME: The FileAPI should use ByteString for file names.
    auto name = selected.name();
    return web_file_create_from_handle(handle.release(), move(name).into_raw(), move(type).into_raw(), selected.last_modified().has_value(), selected.last_modified().value_or(0));
}

Utf16String File::name() const
{
    return Utf16String::from_raw(web_file_name(const_cast<File*>(this)));
}

i64 File::last_modified() const
{
    return web_file_last_modified(const_cast<File*>(this));
}

}
