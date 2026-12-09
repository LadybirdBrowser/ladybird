/*
 * Copyright (c) 2024-2026, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibCore/File.h>
#include <LibCore/Handle.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>
#include <LibWebCommon/FileAPI/FileGrant.h>

namespace Web::HTML {

enum class AllowMultipleFiles {
    No,
    Yes,
};

// A file that the Hub keeps open for the process it handed the file to, which reads it through the Hub.
struct GrantedFile {
    u64 id { 0 };

    // The file as the Hub found it when it was chosen, which the Hub refuses to hand over once it is not.
    Core::File::SizeAndModificationTime snapshot;

    // What the receiving process refers to the file through, which it takes as the grant arrives, so that whatever
    // drops the file releases it. It does not cross processes.
    RefPtr<FileAPI::FileGrant> grant;
};

class WEBCOMMON_API SelectedFile {
public:
    SelectedFile(Utf16String name, ByteBuffer contents, Optional<i64> last_modified = {});
    SelectedFile(Utf16String name, IPC::File file, Optional<i64> last_modified = {});
    SelectedFile(Utf16String name, GrantedFile file, Optional<i64> last_modified = {});

    static Optional<i64> last_modified_time_of_file(Core::Handle const&);

    SelectedFile(SelectedFile const&);
    SelectedFile(SelectedFile&&) = default;

    SelectedFile& operator=(SelectedFile const&);
    SelectedFile& operator=(SelectedFile&&) = default;

    Utf16String const& name() const { return m_name; }
    auto const& file_or_contents() const { return m_file_or_contents; }
    auto& file_or_contents() { return m_file_or_contents; }
    ErrorOr<ByteBuffer> take_contents();

    // In milliseconds since the epoch.
    Optional<i64> last_modified() const { return m_last_modified; }
    void set_last_modified(Optional<i64> last_modified) { m_last_modified = last_modified; }

private:
    Utf16String m_name;
    Variant<IPC::File, ByteBuffer, GrantedFile> m_file_or_contents;
    Optional<i64> m_last_modified;
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::GrantedFile const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::GrantedFile> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::HTML::SelectedFile const&);

template<>
WEBCOMMON_API ErrorOr<Web::HTML::SelectedFile> decode(Decoder&);

}
