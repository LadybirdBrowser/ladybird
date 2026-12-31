/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <LibWebView/StringFFI.h>
#include <LibWebView/SystemDescription.h>

namespace WebView {

// What the code in Rust that describes the system has to be told of it.
class SystemDescriptionFacts {
    AK_MAKE_NONCOPYABLE(SystemDescriptionFacts);
    AK_MAKE_NONMOVABLE(SystemDescriptionFacts);

public:
    SystemDescriptionFacts();

    FFI::FfiSystemFacts const& ffi() const { return m_facts; }

private:
    ByteString m_kernel_release;
    ByteString m_macos_version;
    String m_windows_version;
    Optional<FFI::InstallationScope> m_installation_scope;
    FFI::FfiSystemFacts m_facts;
};

}
