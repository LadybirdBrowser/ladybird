/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <LibCore/System.h>
#include <RequestServer/CertificateBundle.h>
#include <curl/curl.h>
#include <string.h>
#include <sys/stat.h>

namespace RequestServer {

static constexpr Array system_certificate_bundles = {
    "/etc/ssl/certs/ca-certificates.crt"sv,                // Debian, Ubuntu, Arch Linux, Gentoo
    "/etc/pki/tls/certs/ca-bundle.crt"sv,                  // Fedora, RHEL
    "/etc/ssl/ca-bundle.pem"sv,                            // openSUSE
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem"sv, // CentOS
    "/etc/ssl/cert.pem"sv,                                 // Alpine Linux
};

static bool is_file(StringView path)
{
    auto metadata = Core::System::stat(path);
    return !metadata.is_error() && S_ISREG(metadata.value().st_mode);
}

Optional<ByteString> find_certificate_bundle(Optional<StringView> built_in_bundle, ReadonlySpan<StringView> candidates)
{
    // Without a built-in bundle, libcurl uses its certificate directory, or OpenSSL's default store.
    if (!built_in_bundle.has_value() || is_file(*built_in_bundle))
        return {};

    for (auto candidate : candidates) {
        if (is_file(candidate))
            return ByteString { candidate };
    }
    return {};
}

Optional<ByteString> find_system_certificate_bundle()
{
    Optional<StringView> built_in_bundle;
    if (auto const* version_info = curl_version_info(CURLVERSION_NOW); version_info && version_info->cainfo)
        built_in_bundle = StringView { version_info->cainfo, strlen(version_info->cainfo) };
    return find_certificate_bundle(built_in_bundle, system_certificate_bundles);
}

}
