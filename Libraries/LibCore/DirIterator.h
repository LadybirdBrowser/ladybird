/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <LibCore/DirectoryEntry.h>
#include <LibCore/Export.h>

namespace Core {

class CORE_API DirIterator {
public:
    enum Flags {
        NoFlags = 0x0,
        SkipDots = 0x1,
        SkipParentAndBaseDir = 0x2,
        NoStat = 0x4,
    };

    explicit DirIterator(ByteString path, Flags = Flags::NoFlags);
    ~DirIterator();

    DirIterator(DirIterator&&);
    DirIterator(DirIterator const&) = delete;

    bool has_error() const { return m_error.has_value(); }
    Error error() const { return Error::copy(m_error.value()); }
    bool has_next();
    Optional<DirectoryEntry> next();
    ByteString next_path();
    ByteString next_full_path();
    int fd() const;

private:
    DIR* m_dir = nullptr;
    Optional<Error> m_error;
    Optional<DirectoryEntry> m_next;
    ByteString m_path;
    int m_flags;

#if defined(AK_OS_WINDOWS)
    // What is in the directory, where this process may not open it by name and had the process that launched it open
    // it instead. A directory can then only be listed through its handle, which lists all of it at once.
    Optional<Vector<DirectoryEntry>> m_entries_listed_through_broker;
    size_t m_next_entry_listed_through_broker { 0 };
#endif

    bool advance_next();
    bool should_skip(DirectoryEntry const&) const;
};

}
