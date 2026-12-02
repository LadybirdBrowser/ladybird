/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <LibWeb/Bindings/Wrappable.h>

namespace Web::EntriesAPI {

enum class EntryType {
    File,
    Directory,
};

class FileSystemEntry : public Bindings::GCAllocatedWrappable {
    WEB_WRAPPABLE(FileSystemEntry, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(FileSystemEntry);

public:
    static GC::Ref<FileSystemEntry> create(EntryType entry_type, ByteString name);
    virtual ~FileSystemEntry() override = default;

    bool is_file() const;
    bool is_directory() const;
    Utf16String const& name() const;

protected:
    FileSystemEntry(EntryType entry_type, ByteString name);

private:
    EntryType m_entry_type;
    Utf16String m_name;
};

}
