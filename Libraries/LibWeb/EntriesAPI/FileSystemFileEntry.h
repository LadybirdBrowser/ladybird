/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/EntriesAPI/FileSystemEntry.h>
#include <LibWeb/Forward.h>

namespace Web::EntriesAPI {

// https://wicg.github.io/entries-api/#api-fileentry
class FileSystemFileEntry final : public FileSystemEntry {
    WEB_WRAPPABLE(FileSystemFileEntry, FileSystemEntry);
    GC_DECLARE_ALLOCATOR(FileSystemFileEntry);

public:
    static GC::Ref<FileSystemFileEntry> create(GC::Ref<FileAPI::File>);
    virtual ~FileSystemFileEntry() override = default;

    void file(GC::Ref<WebIDL::CallbackType> success_callback, GC::Ptr<WebIDL::CallbackType> error_callback);

private:
    explicit FileSystemFileEntry(GC::Ref<FileAPI::File>);

    virtual void visit_edges(Cell::Visitor&) override;

    GC::Ref<FileAPI::File> m_file;
};

}
