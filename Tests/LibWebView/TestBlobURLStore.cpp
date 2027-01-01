/*
 * Copyright (c) 2027-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "../LibWeb/BlobURLTest.h"
#include <AK/MemoryStream.h>
#include <AK/Queue.h>
#include <LibIPC/Attachment.h>
#include <LibIPC/Decoder.h>
#include <LibIPC/Encoder.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWebView/BlobURLStore.h>
#include <LibWebView/WebContentClient.h>

using Web::FileAPI::SerializedBlobURLEntry;

static SerializedBlobURLEntry round_trip(SerializedBlobURLEntry const& entry, size_t expected_descriptors)
{
    IPC::MessageBuffer buffer;
    IPC::Encoder encoder { buffer };
    MUST(encoder.encode(entry));
    EXPECT_EQ(buffer.attachments().size(), expected_descriptors);
    auto bytes = buffer.take_data();
    FixedMemoryStream stream { bytes.span() };
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : buffer.take_attachments())
        attachments.enqueue(move(attachment));
    IPC::Decoder decoder { stream, attachments };
    return MUST(decoder.decode<SerializedBlobURLEntry>());
}

static SerializedBlobURLEntry blob_entry(size_t size)
{
    Core::AnonymousBuffer data;
    if (size) {
        data = MUST(Core::AnonymousBuffer::create_with_size(size));
        data.data<u8>()[size - 1] = 42;
    }
    return {
        .object = SerializedBlobURLEntry::Blob { .type = "text/plain"_string, .data = move(data) },
        .origin = URL::Parser::basic_parse("https://example.org/"sv)->origin(),
        .environment_policy_container = {},
    };
}

TEST_CASE(blob_url_store_preserves_bytes_across_ipc)
{
    WebView::BlobURLStore store;
    constexpr auto threshold = Test::blob_url_shared_size;
    for (size_t size : { size_t { 0 }, threshold - 1, threshold, threshold + 1 }) {
        auto entry = blob_entry(size);
        auto descriptors = size >= threshold ? 1u : 0u;
        auto added = store.add_an_entry(round_trip(entry, descriptors), { entry.origin }, WeakPtr<WebView::WebContentClient> {});
        auto resolved = store.resolve(added.url, added.token).release_value();
        auto received = round_trip(resolved, descriptors);
        auto const& blob = received.object.get<SerializedBlobURLEntry::Blob>();
        EXPECT_EQ(blob.token, added.token);
        EXPECT_EQ(blob.type, "text/plain"sv);
        EXPECT_EQ(blob.data.bytes().size(), size);
        if (size)
            EXPECT_EQ(blob.data.bytes()[size - 1], 42);
    }
}

#if !defined(AK_OS_WINDOWS)
TEST_CASE(blob_url_store_keeps_no_descriptors_for_small_blobs)
{
    WebView::BlobURLStore store;
    auto entry = blob_entry(100);
    auto before = Test::open_descriptor_count();
    Vector<Utf16String> urls;
    for (size_t i = 0; i < 200; ++i)
        urls.append(store.add_an_entry(round_trip(entry, 0), { entry.origin }, WeakPtr<WebView::WebContentClient> {}).url);
    EXPECT_EQ(Test::open_descriptor_count(), before);
    for (auto const& url : urls)
        EXPECT(store.resolve(url, {}).has_value());
}
#endif
