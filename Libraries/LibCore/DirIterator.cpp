/*
 * Copyright (c) 2018-2020, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/DirIterator.h>
#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/ByteBuffer.h>
#    include <AK/ScopeGuard.h>
#    include <AK/Utf16View.h>
#    include <AK/Windows.h>
#    include <LibCore/AccessBroker.h>
#endif

namespace Core {

#if defined(AK_OS_WINDOWS)
// Lists a directory that the process which launched this one opened for it. Without a name to open, the directory is
// listed through its handle.
static ErrorOr<Vector<DirectoryEntry>> list_directory_through_broker(AccessBroker& broker, StringView path)
{
    auto* directory = to_handle(TRY(broker.open_file(path, AccessBroker::File::Contents)));
    ScopeGuard close_directory = [&] { CloseHandle(directory); };

    Vector<DirectoryEntry> entries;
    auto buffer = TRY(ByteBuffer::create_uninitialized(64 * KiB));
    // The first call starts the listing over, and each one after it goes on from where the last one stopped.
    auto information_class = FileIdBothDirectoryRestartInfo;
    for (;;) {
        if (!GetFileInformationByHandleEx(directory, information_class, buffer.data(), static_cast<DWORD>(buffer.size()))) {
            if (GetLastError() == ERROR_NO_MORE_FILES)
                break;
            return Error::from_windows_error();
        }
        information_class = FileIdBothDirectoryInfo;

        auto const* information = reinterpret_cast<FILE_ID_BOTH_DIR_INFO const*>(buffer.data());
        for (;;) {
            Utf16View wide_name { reinterpret_cast<char16_t const*>(information->FileName), information->FileNameLength / sizeof(wchar_t) };
            auto type = DirectoryEntry::Type::File;
            if (information->FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)
                type = DirectoryEntry::Type::SymbolicLink;
            else if (information->FileAttributes & FILE_ATTRIBUTE_DIRECTORY)
                type = DirectoryEntry::Type::Directory;
            TRY(entries.try_append(DirectoryEntry { type, TRY(wide_name.to_byte_string()), 0 }));

            if (information->NextEntryOffset == 0)
                break;
            information = reinterpret_cast<FILE_ID_BOTH_DIR_INFO const*>(reinterpret_cast<u8 const*>(information) + information->NextEntryOffset);
        }
    }
    return entries;
}
#endif

DirIterator::DirIterator(ByteString path, Flags flags)
    : m_path(move(path))
    , m_flags(flags)
{
    m_dir = opendir(m_path.characters());
    if (!m_dir) {
        m_error = Error::from_errno(errno);
#if defined(AK_OS_WINDOWS)
        // A process in a sandbox may be kept from opening anything by name, and then it has the process that launched
        // it open the directories it may still list.
        if (auto* broker = AccessBroker::the(); broker && m_error->code() == EACCES) {
            if (auto entries = list_directory_through_broker(*broker, m_path); !entries.is_error()) {
                m_entries_listed_through_broker = entries.release_value();
                m_error.clear();
            }
        }
#endif
    }
}

DirIterator::~DirIterator()
{
    if (m_dir) {
        closedir(m_dir);
        m_dir = nullptr;
    }
}

DirIterator::DirIterator(DirIterator&& other)
    : m_dir(other.m_dir)
    , m_error(move(other.m_error))
    , m_next(move(other.m_next))
    , m_path(move(other.m_path))
    , m_flags(other.m_flags)
#if defined(AK_OS_WINDOWS)
    , m_entries_listed_through_broker(move(other.m_entries_listed_through_broker))
    , m_next_entry_listed_through_broker(other.m_next_entry_listed_through_broker)
#endif
{
    other.m_dir = nullptr;
}

bool DirIterator::should_skip(DirectoryEntry const& entry) const
{
    if (m_flags & Flags::SkipDots && entry.name.starts_with('.'))
        return true;
    if (m_flags & Flags::SkipParentAndBaseDir && (entry.name == "." || entry.name == ".."))
        return true;
    return false;
}

static constexpr bool dirent_has_d_type =
#if defined(AK_OS_SOLARIS) || defined(AK_OS_HAIKU)
    false;
#else
    true;
#endif

bool DirIterator::advance_next()
{
#if defined(AK_OS_WINDOWS)
    if (m_entries_listed_through_broker.has_value()) {
        while (m_next_entry_listed_through_broker < m_entries_listed_through_broker->size()) {
            auto const& entry = m_entries_listed_through_broker->at(m_next_entry_listed_through_broker++);
            if (should_skip(entry))
                continue;
            m_next = entry;
            return true;
        }
        m_next.clear();
        return false;
    }
#endif

    if (!m_dir)
        return false;

    while (true) {
        errno = 0;
        auto* de = readdir(m_dir);
        if (!de) {
            if (errno != 0) {
                m_error = Error::from_errno(errno);
                dbgln("DirIteration error: {}", m_error.value());
            }
            m_next.clear();
            return false;
        }

        if constexpr (dirent_has_d_type)
            m_next = DirectoryEntry::from_dirent(*de);
        else
            m_next = DirectoryEntry::from_stat(m_dir, *de);

        if (m_next->name.is_empty())
            return false;

        if (should_skip(*m_next))
            continue;

#ifndef AK_OS_WINDOWS
        if constexpr (dirent_has_d_type) {
            // dirent structures from readdir aren't guaranteed to contain valid file types,
            // as it is possible that the underlying filesystem doesn't keep track of those.
            // However, if we were requested to not do stat on the entries of this directory,
            // the calling code will be given the raw unknown type.
            if ((m_flags & Flags::NoStat) == 0 && m_next->type == DirectoryEntry::Type::Unknown) {
                struct stat statbuf;
                if (fstatat(dirfd(m_dir), de->d_name, &statbuf, AT_SYMLINK_NOFOLLOW) < 0) {
                    m_error = Error::from_errno(errno);
                    dbgln("DirIteration error: {}", m_error.value());
                    return false;
                }
                m_next->type = DirectoryEntry::directory_entry_type_from_stat(statbuf.st_mode);
            }
        }
#endif

        return !m_next->name.is_empty();
    }
}

bool DirIterator::has_next()
{
    if (m_next.has_value())
        return true;

    return advance_next();
}

Optional<DirectoryEntry> DirIterator::next()
{
    if (!m_next.has_value())
        advance_next();

    auto result = m_next;
    m_next.clear();
    return result;
}

ByteString DirIterator::next_path()
{
    auto entry = next();
    if (entry.has_value())
        return entry->name;
    return "";
}

ByteString DirIterator::next_full_path()
{
    StringBuilder builder;
    builder.append(m_path);
    if (!m_path.ends_with('/'))
        builder.append('/');
    builder.append(next_path());
    return builder.to_byte_string();
}

#ifndef AK_OS_WINDOWS
int DirIterator::fd() const
{
    if (!m_dir)
        return -1;
    return dirfd(m_dir);
}
#endif

}
