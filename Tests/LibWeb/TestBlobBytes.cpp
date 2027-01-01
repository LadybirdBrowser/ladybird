/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "BlobURLTest.h"
#include "FetchTestDocument.h"
#include <AK/ByteBuffer.h>
#include <AK/StringView.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ImmutableBytes.h>
#include <LibGC/Root.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/FileAPI/Blob.h>
#include <LibWeb/FileAPI/BlobURLStore.h>

#if !defined(AK_OS_WINDOWS)
#    include <sys/resource.h>
#endif

static void ensure_vm()
{
    static bool created = false;
    if (!created) {
        (void)Web::Bindings::create_a_window_for_testing();
        created = true;
    }
}

static GC::Ref<Web::FileAPI::Blob> blob_with_bytes(StringView bytes)
{
    ensure_vm();
    return Web::FileAPI::Blob::create(MUST(ByteBuffer::copy(bytes.bytes())), Utf16String {});
}

TEST_CASE(a_blob_shares_its_immutable_bytes)
{
    auto blob = blob_with_bytes("hello"sv);

    auto bytes = MUST(blob->immutable_bytes());
    EXPECT_EQ(StringView { bytes.bytes() }, "hello"sv);
    EXPECT_EQ(blob->raw_bytes().data(), bytes.bytes().data());

    auto again = MUST(blob->immutable_bytes());
    EXPECT_EQ(again.bytes().data(), bytes.bytes().data());
}

TEST_CASE(a_sliced_blob_shares_its_immutable_bytes)
{
    auto blob = blob_with_bytes("hello"sv);
    auto slice = blob->slice_blob(1, 4, {});

    auto bytes = MUST(slice->immutable_bytes());
    EXPECT_EQ(StringView { bytes.bytes() }, "ell"sv);
    EXPECT_EQ(slice->raw_bytes().data(), bytes.bytes().data());
    EXPECT_EQ(StringView { blob->raw_bytes() }, "hello"sv);
}

TEST_CASE(immutable_bytes_stay_in_a_blob_s_shared_memory)
{
    ensure_vm();
    auto buffer = MUST(Core::AnonymousBuffer::create_with_size(3));
    "abc"sv.bytes().copy_to({ buffer.data<u8>(), buffer.size() });
    auto blob = Web::FileAPI::Blob::create(buffer, Utf16String {});

    auto bytes = MUST(blob->immutable_bytes());
    EXPECT_EQ(StringView { bytes.bytes() }, "abc"sv);
    EXPECT_EQ(bytes.bytes().data(), buffer.data<u8>());

    auto shared = MUST(blob->shared_bytes());
    EXPECT_EQ(shared.data<u8>(), buffer.data<u8>());
}

TEST_CASE(shared_bytes_copy_immutable_bytes_into_shared_memory)
{
    auto blob = blob_with_bytes("hello"sv);
    auto bytes = MUST(blob->immutable_bytes());

    auto shared = MUST(blob->shared_bytes());
    EXPECT_EQ(StringView { shared.bytes() }, "hello"sv);
    EXPECT_EQ(blob->raw_bytes().data(), shared.data<u8>());
    EXPECT_EQ(StringView { bytes.bytes() }, "hello"sv);

    auto again = MUST(blob->immutable_bytes());
    EXPECT_EQ(again.bytes().data(), shared.data<u8>());
}

TEST_CASE(an_empty_blob_has_empty_immutable_bytes)
{
    auto blob = blob_with_bytes(""sv);

    auto bytes = MUST(blob->immutable_bytes());
    EXPECT(bytes.is_empty());
    EXPECT_EQ(blob->size(), 0u);
}

static Web::HTML::EnvironmentSettingsObject& blob_url_settings()
{
    install_font_plugin();
    auto& window = Web::Bindings::create_a_window_for_testing();
    auto& settings = window.relevant_settings_object();
    auto document = Web::DOM::Document::create(settings.page(), window);
    document->set_window(window);
    window.set_associated_document(document);
    return settings;
}

TEST_CASE(blob_urls_keep_the_same_bytes_after_revocation)
{
    using Web::Bindings::evaluate_script_for_testing;
    auto& settings = blob_url_settings();
    constexpr auto threshold = Test::blob_url_shared_size;
    for (size_t size : { size_t { 0 }, threshold - 1, threshold, threshold + 1 }) {
        auto result = evaluate_script_for_testing(settings, Utf16String::formatted("globalThis.blob = new Blob([new Uint8Array({})])", size));
        VERIFY(result.rust_interface_cell);
        auto& blob = static_cast<Web::FileAPI::Blob&>(*result.rust_interface_cell);
#if !defined(AK_OS_WINDOWS)
        auto before = Test::open_descriptor_count();
#endif
        auto first = evaluate_script_for_testing(settings, "URL.createObjectURL(blob)"_utf16);
        auto url = Web::DOMURL::parse(first.string.utf16_view()).release_value();
        auto const* storage = blob.raw_bytes().data();
        auto second = evaluate_script_for_testing(settings, "URL.createObjectURL(blob)"_utf16);
        EXPECT_NE(first.string, second.string);
#if !defined(AK_OS_WINDOWS)
        EXPECT_EQ(Test::open_descriptor_count(), before + (size >= threshold ? 1 : 0));
#endif
        EXPECT_EQ(blob.raw_bytes().data(), storage);
        Web::FileAPI::remove_entry_from_blob_url_store(url);
        auto entry = Web::FileAPI::blob_url_entry_in_the_user_agent_store(settings.page(), url).release_value();
        auto const& data = entry.object.get<Web::FileAPI::SerializedBlobURLEntry::Blob>().data;
        EXPECT_EQ(data.bytes().size(), size);
        if (size)
            EXPECT_EQ(data.bytes().data(), storage);
        Web::FileAPI::remove_entry_from_blob_url_store(Web::DOMURL::parse(second.string.utf16_view()).release_value());
    }
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(keeping_small_blobs_and_their_urls_keeps_no_descriptors)
{
    using Web::Bindings::evaluate_script_for_testing;
    auto& settings = blob_url_settings();
    auto warmup = evaluate_script_for_testing(settings, "URL.revokeObjectURL(URL.createObjectURL(new Blob(['x'])))"_utf16);
    EXPECT(warmup.type == Web::Bindings::ScriptResultForTesting::Type::Undefined);
    auto before = Test::open_descriptor_count();
    auto result = evaluate_script_for_testing(settings, R"~~~(
        const blobs = Array.from({ length: 200 }, (_, i) => new Blob([String(i)]));
        const urls = blobs.map(blob => URL.createObjectURL(blob));
        new Set(urls).size;
    )~~~"_utf16);
    EXPECT_EQ(result.number, 200);
    EXPECT_EQ(Test::open_descriptor_count(), before);
    auto revoked = evaluate_script_for_testing(settings, "urls.forEach(url => URL.revokeObjectURL(url)); blobs.length"_utf16);
    EXPECT_EQ(revoked.number, 200);
    EXPECT_EQ(Test::open_descriptor_count(), before);
}

TEST_CASE(creating_a_blob_url_without_a_free_descriptor)
{
    using Web::Bindings::evaluate_script_for_testing;
    auto& settings = blob_url_settings();
    auto setup = evaluate_script_for_testing(settings, Utf16String::formatted("const large = new Blob([new Uint8Array({})]); const small = new Blob(['x']);", Test::blob_url_shared_size));
    EXPECT(setup.type == Web::Bindings::ScriptResultForTesting::Type::Undefined);

    rlimit original {};
    VERIFY(getrlimit(RLIMIT_NOFILE, &original) == 0);
    auto exhausted = original;
    exhausted.rlim_cur = 0;
    VERIFY(setrlimit(RLIMIT_NOFILE, &exhausted) == 0);
    auto result = evaluate_script_for_testing(settings, "URL.createObjectURL(large) === '' && URL.createObjectURL(small).startsWith('blob:')"_utf16);
    VERIFY(setrlimit(RLIMIT_NOFILE, &original) == 0);

    EXPECT(result.boolean);
    auto retry = evaluate_script_for_testing(settings, "URL.createObjectURL(large).startsWith('blob:')"_utf16);
    EXPECT(retry.boolean);
    Web::FileAPI::remove_entries_of_environment(settings, settings.page());
}
#endif
