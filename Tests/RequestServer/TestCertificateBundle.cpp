/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteString.h>
#include <AK/ScopeGuard.h>
#include <LibCore/File.h>
#include <LibTest/TestCase.h>
#include <RequestServer/CertificateBundle.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

static ByteString make_directory()
{
    char directory_template[] = "/tmp/ladybird-certificate-bundle-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);
    return directory;
}

static ByteString make_file(ByteString const& directory, StringView name)
{
    auto path = ByteString::formatted("{}/{}", directory, name);
    auto file = MUST(Core::File::open(path, Core::File::OpenMode::Write));
    MUST(file->write_until_depleted("certificates"sv.bytes()));
    return path;
}

TEST_CASE(a_built_in_bundle_that_is_there_is_kept)
{
    auto directory = make_directory();
    auto built_in = make_file(directory, "built-in.crt"sv);
    auto other = make_file(directory, "other.crt"sv);
    ScopeGuard remove = [&] {
        unlink(built_in.characters());
        unlink(other.characters());
        rmdir(directory.characters());
    };

    Array candidates { other.view() };
    EXPECT(!RequestServer::find_certificate_bundle(built_in.view(), candidates).has_value());
}

TEST_CASE(a_missing_built_in_bundle_is_replaced_by_the_first_candidate_that_is_a_file)
{
    auto directory = make_directory();
    auto subdirectory = ByteString::formatted("{}/certs", directory);
    VERIFY(mkdir(subdirectory.characters(), 0700) == 0);
    auto bundle = make_file(directory, "ca-bundle.pem"sv);
    auto later = make_file(directory, "cert.pem"sv);
    ScopeGuard remove = [&] {
        unlink(bundle.characters());
        unlink(later.characters());
        rmdir(subdirectory.characters());
        rmdir(directory.characters());
    };

    auto missing = ByteString::formatted("{}/ca-certificates.crt", directory);
    Array candidates { missing.view(), subdirectory.view(), bundle.view(), later.view() };
    EXPECT_EQ(RequestServer::find_certificate_bundle(missing.view(), candidates), bundle);
}

TEST_CASE(nothing_is_found_without_a_candidate_that_is_a_file)
{
    auto directory = make_directory();
    ScopeGuard remove = [&] { rmdir(directory.characters()); };

    auto missing = ByteString::formatted("{}/ca-certificates.crt", directory);
    Array candidates { missing.view() };
    EXPECT(!RequestServer::find_certificate_bundle(missing.view(), candidates).has_value());
}

TEST_CASE(a_libcurl_without_a_built_in_bundle_is_left_alone)
{
    auto directory = make_directory();
    auto bundle = make_file(directory, "ca-bundle.pem"sv);
    ScopeGuard remove = [&] {
        unlink(bundle.characters());
        rmdir(directory.characters());
    };

    Array candidates { bundle.view() };
    EXPECT(!RequestServer::find_certificate_bundle({}, candidates).has_value());
}
