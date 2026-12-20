/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/StringView.h>
#include <LibCore/DirIterator.h>
#include <LibCore/File.h>
#include <LibCore/Resource.h>
#include <LibCore/ResourceImplementationFile.h>

namespace Core {

ResourceImplementationFile::ResourceImplementationFile(String base_directory)
    : m_base_directory(move(base_directory))
{
}

ErrorOr<NonnullRefPtr<Resource>> ResourceImplementationFile::load_from_resource_scheme_uri(StringView uri)
{
    StringView const resource_scheme = "resource://"sv;

    VERIFY(uri.starts_with(resource_scheme));

    auto path = uri.substring_view(resource_scheme.length());
    if (path.contains('\0'))
        return Error::from_errno(ENOENT);

    LexicalPath base_directory { m_base_directory.to_byte_string() };
    auto joined_path = LexicalPath::join(base_directory.string(), path);
    if (joined_path.string() != base_directory.string() && !joined_path.is_child_of(base_directory))
        return Error::from_errno(ENOENT);

    auto st = TRY(File::stat(joined_path.string()));

    if (S_ISDIR(st.st_mode))
        return make_directory_resource(path, st.st_mtime);

    return make_resource(path, TRY(MappedFile::map(joined_path.string())), st.st_mtime);
}

Vector<ByteString> ResourceImplementationFile::child_names_for_resource_scheme(Resource const& resource)
{
    Vector<ByteString> children;
    Core::DirIterator it(filesystem_path(resource), Core::DirIterator::SkipParentAndBaseDir);
    while (it.has_next())
        children.append(it.next_path());

    return children;
}

ByteString ResourceImplementationFile::filesystem_path_for_resource_scheme(ByteString const& relative_path)
{
    return LexicalPath::join(m_base_directory, relative_path).string();
}

}
