/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/NonnullRefPtr.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <LibCore/Export.h>
#include <LibCore/Resource.h>
#include <LibCore/ResourceImplementation.h>

namespace Core {

class CORE_API ResourceImplementationFile : public ResourceImplementation {
public:
    explicit ResourceImplementationFile(StringView base_directory);

    virtual ErrorOr<NonnullRefPtr<Resource>> load_from_resource_scheme_uri(StringView) override;
    virtual Vector<ByteString> child_names_for_resource_scheme(Resource const&) override;
    virtual ByteString filesystem_path_for_resource_scheme(ByteString const&) override;

private:
    ByteString m_base_directory;
};

}
