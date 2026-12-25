/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "TestPageClient.h"
#include <ImageDecoder/ImageDecoderClientEndpoint.h>
#include <ImageDecoder/ImageDecoderServerEndpoint.h>
#include <LibCore/Timer.h>
#include <LibGfx/Bitmap.h>
#include <LibIPC/ConnectionFromClient.h>
#include <LibTest/TestCase.h>
#include <LibURL/Parser.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/Favicon.h>
#include <LibWeb/HTML/HTMLHeadElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Platform/ImageDecoder.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWebCommon/Bindings/Document.h>

namespace {

// Decodes every image to the same frame.
class CountingImageDecoder final : public IPC::ConnectionFromClient<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint> {
    C_OBJECT(CountingImageDecoder);

public:
    static inline RefPtr<CountingImageDecoder> s_the;
    static inline size_t s_decode_count { 0 };

private:
    explicit CountingImageDecoder(NonnullOwnPtr<IPC::Transport> transport)
        : IPC::ConnectionFromClient<ImageDecoderClientEndpoint, ImageDecoderServerEndpoint>(*this, move(transport), 1)
    {
    }

    virtual void die() override { }

    virtual void decode_image(IPC::BufferCopiedOnReceipt, Optional<Gfx::IntSize>, Optional<u64>, bool, IPC::Reply<ImageDecoder::ImageResult> reply) override
    {
        ++s_decode_count;
        reply(ImageDecoder::ImageData {
            .first_frame = MUST(Gfx::DecodedImageFrame::create(MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 32, 32 })))),
            .frame_durations = { 0 },
            .loop_count = 0,
            .natural_size = { 32, 32 },
            .can_decode_at_reduced_sizes = false,
        });
    }

    virtual Messages::ImageDecoderServer::DecodeFirstFrameSynchronouslyResponse decode_first_frame_synchronously(IPC::BufferCopiedOnReceipt, bool) override { VERIFY_NOT_REACHED(); }
    virtual void open_animation(u64, IPC::BufferCopiedOnReceipt) override { VERIFY_NOT_REACHED(); }
    virtual void close_animation(u64) override { VERIFY_NOT_REACHED(); }
    virtual void decode_animation_frames(u64, u32, u32, u8, IPC::Reply<ImageDecoder::FrameResult>) override { VERIFY_NOT_REACHED(); }
    virtual void connect_frame_client(IPC::ChannelEnd<ImageDecoderServerEndpoint>) override { VERIFY_NOT_REACHED(); }
};

// For the event loop of the test case.
void install_image_decoder()
{
    Web::Platform::shut_down_image_decoder();
    CountingImageDecoder::s_decode_count = 0;
    Web::Platform::set_image_decoder_host({
        .connect = [](auto end) { CountingImageDecoder::s_the = MUST(end.template connect<CountingImageDecoder>()); },
        .release = [] { },
    });
}

}

TEST_CASE(each_favicon_is_decoded_once)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    install_image_decoder();

    auto& window = Web::Bindings::create_a_window_for_testing();
    auto& agent = Web::HTML::surrounding_agent();
    agent.fetch_executor = Web::Fetch::Fetching::create_inline_fetch_executor(agent.network_activity_observers);
    auto& page = window.relevant_settings_object().page();
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page.set_top_level_traversable(traversable);
    auto document = GC::Ref { *traversable->active_document() };

    size_t expected_decode_count = 0;

    for (auto const& source : { "data:image/png,first"_utf16, "data:image/png,second"_utf16 }) {
        auto element = MUST(Web::DOM::create_element(*document, "link"_utf16_fly_string, Web::Namespace::HTML));
        auto& link = static_cast<Web::HTML::HTMLLinkElement&>(*element);
        link.set_attribute_value(Web::HTML::AttributeNames::rel, "icon"_utf16);
        link.set_attribute_value(Web::HTML::AttributeNames::href, source);
        MUST(document->head()->append_child(element));
        Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(GC::Ref { link }), [](auto& link) {
            return !!Web::HTML::Favicon::of_link_element(link);
        }));
        ++expected_decode_count;
        EXPECT_EQ(CountingImageDecoder::s_decode_count, expected_decode_count);
    }

    EXPECT(document->has_active_favicon());
    EXPECT_EQ(CountingImageDecoder::s_decode_count, 2u);

    // Selecting among the same loaded icons again must reuse their decoded bitmaps.
    for (size_t i = 0; i < 3; ++i)
        document->update_favicon(Web::HTML::FaviconChangeCause::Page);

    EXPECT_EQ(CountingImageDecoder::s_decode_count, 2u);
}

TEST_CASE(restore_default_or_cached_svg_favicon_when_light_icon_stops_matching)
{
    Core::EventLoop event_loop;
    install_font_plugin();
    install_image_decoder();
    (void)Web::Bindings::create_a_window_for_testing();
    auto& agent = Web::HTML::surrounding_agent();
    agent.fetch_executor = Web::Fetch::Fetching::create_inline_fetch_executor(agent.network_activity_observers);
    auto client = GC::Heap::the().allocate<TestPageClient>();
    auto page = Web::Page::create(client);
    client->m_page = page.ptr();
    auto traversable = Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {});
    page->set_top_level_traversable(traversable);
    auto document = GC::Ref { *traversable->active_document() };

    using Web::CSS::PreferredColorScheme;
    page->set_preferred_color_scheme_override_for_testing(PreferredColorScheme::Light);
    auto element = MUST(Web::DOM::create_element(*document, "link"_utf16_fly_string, Web::Namespace::HTML));
    auto& link = static_cast<Web::HTML::HTMLLinkElement&>(*element);
    link.set_attribute_value(Web::HTML::AttributeNames::rel, "icon"_utf16);
    link.set_attribute_value(Web::HTML::AttributeNames::media, "(prefers-color-scheme: light)"_utf16);
    link.set_attribute_value(Web::HTML::AttributeNames::href, "data:image/png,light"_utf16);
    MUST(document->head()->append_child(element));
    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(GC::Ref { link }), [](auto& link) {
        return !!Web::HTML::Favicon::of_link_element(link);
    }));
    EXPECT(document->has_active_favicon());
    EXPECT(client->favicon_url == Web::HTML::Favicon::of_link_element(link)->url());

    page->set_preferred_color_scheme_override_for_testing(PreferredColorScheme::Dark);
    page->invalidate_style_for_preference_change();
    EXPECT(!document->has_active_favicon());
    EXPECT(!client->has_favicon_bitmap);
    EXPECT(!client->favicon_url.has_value());

    page->set_preferred_color_scheme_override_for_testing(PreferredColorScheme::Light);
    page->invalidate_style_for_preference_change();
    EXPECT(client->favicon_url == Web::HTML::Favicon::of_link_element(link)->url());
    EXPECT(client->has_favicon_bitmap);

    auto fallback_url = URL::Parser::basic_parse("https://example.test/favicon.ico"sv).release_value();
    auto svg = "<svg xmlns='http://www.w3.org/2000/svg'><rect width='32' height='32'/></svg>"sv;
    auto decoded = Web::SVG::decode_svg_image(page, fallback_url, svg.bytes());
    auto deadline = Core::Timer::create_single_shot(AK::Duration::from_seconds(10), [] { });
    deadline->start();
    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(decoded, deadline->make_weak_ptr<Core::Timer>()), [](auto& decoded, auto& deadline) {
        return decoded->is_resolved() || decoded->is_rejected() || !deadline || !deadline->is_active();
    }));
    if (!decoded->is_resolved()) {
        EXPECT(decoded->is_resolved());
        return;
    }
    auto fallback = MUST(decoded->await());
    EXPECT(!Web::HTML::Favicon::rasterize_svg(*fallback, PreferredColorScheme::Dark));
    auto bitmap = MUST(Gfx::Bitmap::create(Gfx::BitmapFormat::BGRA8888, { 32, 32 }));
    document->set_fallback_svg_favicon(Web::HTML::Favicon::create(fallback_url, bitmap, fallback.ptr(), PreferredColorScheme::Dark));
    page->set_preferred_color_scheme_override_for_testing(PreferredColorScheme::Dark);
    page->invalidate_style_for_preference_change();
    EXPECT(!document->has_active_favicon());
    EXPECT(client->favicon_url == fallback_url);

    page->set_preferred_color_scheme_override_for_testing(PreferredColorScheme::Light);
    page->invalidate_style_for_preference_change();
    EXPECT(document->has_active_favicon());
    link.set_attribute_value(Web::HTML::AttributeNames::href, "data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%3E%3Crect%20width='32'%20height='32'/%3E%3C/svg%3E"_utf16);
    Web::HTML::main_thread_event_loop().spin_until(GC::create_function(document->heap(), GC::captures(GC::Ref { link }, deadline->make_weak_ptr<Core::Timer>()), [](auto& link, auto& deadline) {
        return !Web::HTML::Favicon::of_link_element(link) || !deadline || !deadline->is_active();
    }));
    EXPECT(!Web::HTML::Favicon::of_link_element(link));
    EXPECT(!document->has_active_favicon());
    EXPECT(client->favicon_url == fallback_url);
}
