/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Queue.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibIPC/Attachment.h>
#include <LibTest/TestCase.h>
#include <LibWebView/WebContentClient.h>

TEST_CASE(internal_page_info_keeps_its_bytes_when_the_renderer_overwrites_the_shared_buffer)
{
    auto const page_info = "page info"sv;
    auto shared_buffer = MUST(Core::AnonymousBuffer::create_with_size(page_info.length()));
    page_info.bytes().copy_to({ shared_buffer.data<u8>(), shared_buffer.size() });

    auto message_buffer = MUST(Messages::WebContentClient::DidGetInternalPageInfo::static_encode(Web::PageId { 0 }, WebView::PageInfoType::Text, shared_buffer));
    Queue<IPC::Attachment> attachments;
    for (auto& attachment : message_buffer.take_attachments())
        attachments.enqueue(move(attachment));
    auto data = message_buffer.take_data();
    auto message = MUST(WebContentClientEndpoint::decode_message(data.span(), attachments));
    auto const& decoded = as<Messages::WebContentClient::DidGetInternalPageInfo>(*message);

    memset(shared_buffer.data<u8>(), 0xff, shared_buffer.size());
    EXPECT(decoded.info()->bytes() == page_info.bytes());
}
