/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AtomicRefCounted.h>
#include <AK/NumericLimits.h>
#include <LibCore/EventLoop.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibWebView/MediaSessionPlatformBackendWindows.h>
#include <LibWebView/NowPlayingInfo.h>
#include <math.h>

namespace ABI::Windows::UI {

struct Color;

}

#include <AK/Windows.h>
#include <SystemMediaTransportControlsInterop.h>
#include <roapi.h>
#include <windows.media.h>
#include <windows.storage.streams.h>
#include <wrl/client.h>
#include <wrl/event.h>
#include <wrl/wrappers/corewrappers.h>

namespace WebView {

using Microsoft::WRL::Callback;
using Microsoft::WRL::ComPtr;
using Microsoft::WRL::Wrappers::HString;
using Microsoft::WRL::Wrappers::HStringReference;

namespace Foundation = ABI::Windows::Foundation;
namespace Media = ABI::Windows::Media;
namespace Streams = ABI::Windows::Storage::Streams;

using ButtonPressedHandler = Foundation::ITypedEventHandler<Media::SystemMediaTransportControls*, Media::SystemMediaTransportControlsButtonPressedEventArgs*>;
using PositionChangeRequestedHandler = Foundation::ITypedEventHandler<Media::SystemMediaTransportControls*, Media::PlaybackPositionChangeRequestedEventArgs*>;
using StoreCompletedHandler = Foundation::IAsyncOperationCompletedHandler<UINT32>;

static constexpr wchar_t const* window_class_name = L"LadybirdMediaSession";
static constexpr double time_span_ticks_per_second = 10'000'000;

namespace Detail {

struct UIThreadRelay : public AtomicRefCounted<UIThreadRelay> {
    explicit UIThreadRelay(NonnullRefPtr<Core::WeakEventLoopReference> event_loop)
        : event_loop(move(event_loop))
    {
    }

    void post(Function<void(MediaSessionPlatformBackendWindows&)> task)
    {
        event_loop->deferred_invoke([relay = NonnullRefPtr { *this }, task = move(task)] {
            if (relay->backend)
                task(*relay->backend);
        });
    }

    NonnullRefPtr<Core::WeakEventLoopReference> event_loop;
    MediaSessionPlatformBackendWindows* backend { nullptr };
};

struct SystemMediaControls {
    AK_ALLOC_WITH_KMALLOC;

    explicit SystemMediaControls(NonnullRefPtr<UIThreadRelay> relay)
        : relay(move(relay))
    {
    }

    ~SystemMediaControls()
    {
        cancel_artwork_store();
        if (controls && button_pressed_token.has_value())
            controls->remove_ButtonPressed(*button_pressed_token);
        if (timeline_controls && position_change_token.has_value())
            timeline_controls->remove_PlaybackPositionChangeRequested(*position_change_token);
        display.Reset();
        timeline_controls.Reset();
        controls.Reset();
        if (window)
            DestroyWindow(window);
        if (registered_window_class)
            UnregisterClassW(window_class_name, GetModuleHandleW(nullptr));
    }

    void cancel_artwork_store()
    {
        if (!artwork_store)
            return;
        ComPtr<Foundation::IAsyncInfo> async_info;
        if (SUCCEEDED(artwork_store.As(&async_info)))
            async_info->Cancel();
        artwork_store.Reset();
    }

    NonnullRefPtr<UIThreadRelay> relay;
    bool registered_window_class { false };
    HWND window { nullptr };
    ComPtr<Media::ISystemMediaTransportControls> controls;
    ComPtr<Media::ISystemMediaTransportControls2> timeline_controls;
    ComPtr<Media::ISystemMediaTransportControlsDisplayUpdater> display;
    ComPtr<PositionChangeRequestedHandler> position_change_handler;
    Optional<EventRegistrationToken> button_pressed_token;
    Optional<EventRegistrationToken> position_change_token;

    NowPlayingInfo info;
    bool has_state { false };
    bool shows_display_text { false };
    String title;
    String artist;
    String album;

    RefPtr<Gfx::Bitmap const> artwork;
    u64 artwork_generation { 0 };
    ComPtr<Streams::IRandomAccessStream> artwork_stream;
    ComPtr<Streams::IDataWriter> artwork_writer;
    ComPtr<Foundation::IAsyncOperation<UINT32>> artwork_store;
};

}

static ErrorOr<void> result_of(HRESULT result)
{
    if (FAILED(result))
        return Error::from_windows_error(static_cast<u32>(result));
    return {};
}

static HString to_hstring(String const& string)
{
    HString hstring;
    if (auto wide = to_wide_string(string.bytes_as_string_view()); !wide.is_error())
        hstring.Set(wide.value().data(), static_cast<unsigned>(wide.value().size() - 1));
    return hstring;
}

static Foundation::TimeSpan to_time_span(double seconds)
{
    auto ticks = seconds * time_span_ticks_per_second;
    if (!isfinite(ticks) || ticks <= 0)
        return {};
    if (ticks >= static_cast<double>(NumericLimits<i64>::max()))
        return { NumericLimits<i64>::max() };
    return { static_cast<i64>(ticks) };
}

static Optional<Web::Bindings::MediaSessionAction> action_for_button(Media::SystemMediaTransportControlsButton button)
{
    using Web::Bindings::MediaSessionAction;
    switch (button) {
    case Media::SystemMediaTransportControlsButton_Play:
        return MediaSessionAction::Play;
    case Media::SystemMediaTransportControlsButton_Pause:
        return MediaSessionAction::Pause;
    case Media::SystemMediaTransportControlsButton_Stop:
        return MediaSessionAction::Stop;
    case Media::SystemMediaTransportControlsButton_Next:
        return MediaSessionAction::Nexttrack;
    case Media::SystemMediaTransportControlsButton_Previous:
        return MediaSessionAction::Previoustrack;
    default:
        return {};
    }
}

static Media::MediaPlaybackStatus playback_status_for(NowPlayingPlaybackStatus status)
{
    switch (status) {
    case NowPlayingPlaybackStatus::Playing:
        return Media::MediaPlaybackStatus_Playing;
    case NowPlayingPlaybackStatus::Paused:
        return Media::MediaPlaybackStatus_Paused;
    case NowPlayingPlaybackStatus::Stopped:
        return Media::MediaPlaybackStatus_Stopped;
    }
    VERIFY_NOT_REACHED();
}

ErrorOr<NonnullOwnPtr<MediaSessionPlatformBackendWindows>> MediaSessionPlatformBackendWindows::create()
{
    auto relay = adopt_ref(*new Detail::UIThreadRelay(Core::EventLoop::current_weak()));
    auto controls = make<Detail::SystemMediaControls>(relay);

    auto* module = GetModuleHandleW(nullptr);
    WNDCLASSEXW window_class {};
    window_class.cbSize = sizeof(window_class);
    window_class.lpfnWndProc = DefWindowProcW;
    window_class.hInstance = module;
    window_class.lpszClassName = window_class_name;
    if (!RegisterClassExW(&window_class))
        return Error::from_windows_error();
    controls->registered_window_class = true;

    controls->window = CreateWindowExW(0, window_class_name, L"Ladybird", 0, 0, 0, 0, 0, nullptr, nullptr, module, nullptr);
    if (!controls->window)
        return Error::from_windows_error();

    ComPtr<ISystemMediaTransportControlsInterop> interop;
    TRY(result_of(::Windows::Foundation::GetActivationFactory(HStringReference(RuntimeClass_Windows_Media_SystemMediaTransportControls).Get(), interop.GetAddressOf())));
    TRY(result_of(interop->GetForWindow(controls->window, IID_PPV_ARGS(&controls->controls))));
    TRY(result_of(controls->controls.As(&controls->timeline_controls)));
    TRY(result_of(controls->controls->get_DisplayUpdater(&controls->display)));

    auto on_button_pressed = Callback<ButtonPressedHandler>([relay](Media::ISystemMediaTransportControls*, Media::ISystemMediaTransportControlsButtonPressedEventArgs* arguments) -> HRESULT {
        Media::SystemMediaTransportControlsButton button;
        if (FAILED(arguments->get_Button(&button)))
            return S_OK;
        if (auto action = action_for_button(button); action.has_value())
            relay->post([action = *action](MediaSessionPlatformBackendWindows& backend) { backend.perform(action, {}); });
        return S_OK;
    });
    EventRegistrationToken button_pressed_token {};
    TRY(result_of(controls->controls->add_ButtonPressed(on_button_pressed.Get(), &button_pressed_token)));
    controls->button_pressed_token = button_pressed_token;

    controls->position_change_handler = Callback<PositionChangeRequestedHandler>([relay](Media::ISystemMediaTransportControls*, Media::IPlaybackPositionChangeRequestedEventArgs* arguments) -> HRESULT {
        Foundation::TimeSpan position {};
        if (FAILED(arguments->get_RequestedPlaybackPosition(&position)))
            return S_OK;
        auto seek_time = static_cast<double>(position.Duration) / time_span_ticks_per_second;
        relay->post([seek_time](MediaSessionPlatformBackendWindows& backend) { backend.perform(Web::Bindings::MediaSessionAction::Seekto, seek_time); });
        return S_OK;
    });

    auto backend = adopt_own(*new MediaSessionPlatformBackendWindows(move(controls)));
    backend->update({});
    return backend;
}

MediaSessionPlatformBackendWindows::MediaSessionPlatformBackendWindows(NonnullOwnPtr<Detail::SystemMediaControls> controls)
    : m_controls(move(controls))
{
    m_controls->relay->backend = this;
}

MediaSessionPlatformBackendWindows::~MediaSessionPlatformBackendWindows()
{
    m_controls->relay->backend = nullptr;
    clear();
}

void MediaSessionPlatformBackendWindows::update(Optional<NowPlayingState> const& state)
{
    auto& controls = *m_controls;
    controls.info = now_playing_info_for(state, MonotonicTime::now());
    controls.has_state = state.has_value();
    if (!state.has_value()) {
        clear();
        return;
    }

    auto const& info = controls.info;
    update_display_text();
    update_artwork(state->artwork);
    controls.controls->put_IsPlayEnabled(info.commands.play);
    controls.controls->put_IsPauseEnabled(info.commands.pause);
    controls.controls->put_IsStopEnabled(info.commands.stop);
    controls.controls->put_IsNextEnabled(info.commands.next_track);
    controls.controls->put_IsPreviousEnabled(info.commands.previous_track);
    controls.controls->put_PlaybackStatus(playback_status_for(info.playback_status));
    update_timeline();
    update_seek_handler(info.commands.change_playback_position);
    controls.controls->put_IsEnabled(true);
}

void MediaSessionPlatformBackendWindows::perform(Web::Bindings::MediaSessionAction action, Optional<double> seek_time)
{
    if (!m_controls->has_state || !on_action)
        return;
    if (seek_time.has_value() && !isfinite(*seek_time))
        return;
    on_action(action, {}, seek_time, {});
}

void MediaSessionPlatformBackendWindows::clear()
{
    auto& controls = *m_controls;
    update_seek_handler(false);
    controls.cancel_artwork_store();
    ++controls.artwork_generation;
    controls.artwork = nullptr;
    controls.artwork_writer.Reset();
    controls.artwork_stream.Reset();
    controls.shows_display_text = false;
    controls.display->ClearAll();
    controls.display->Update();
    controls.controls->put_PlaybackStatus(Media::MediaPlaybackStatus_Stopped);
    controls.controls->put_IsEnabled(false);
}

void MediaSessionPlatformBackendWindows::update_display_text()
{
    auto& controls = *m_controls;
    auto const& info = controls.info;
    if (controls.shows_display_text && controls.title == info.title && controls.artist == info.artist && controls.album == info.album)
        return;

    controls.display->put_Type(Media::MediaPlaybackType_Music);
    ComPtr<Media::IMusicDisplayProperties> music;
    if (SUCCEEDED(controls.display->get_MusicProperties(&music))) {
        music->put_Title(to_hstring(info.title).Get());
        music->put_Artist(to_hstring(info.artist).Get());
        ComPtr<Media::IMusicDisplayProperties2> album_properties;
        if (SUCCEEDED(music.As(&album_properties)))
            album_properties->put_AlbumTitle(to_hstring(info.album).Get());
    }
    controls.display->Update();

    controls.shows_display_text = true;
    controls.title = info.title;
    controls.artist = info.artist;
    controls.album = info.album;
}

void MediaSessionPlatformBackendWindows::update_timeline()
{
    auto& controls = *m_controls;
    auto const& info = controls.info;
    ComPtr<Media::ISystemMediaTransportControlsTimelineProperties> timeline;
    if (FAILED(::Windows::Foundation::ActivateInstance(HStringReference(RuntimeClass_Windows_Media_SystemMediaTransportControlsTimelineProperties).Get(), timeline.GetAddressOf())))
        return;

    auto end_time = to_time_span(info.duration.value_or(0));
    timeline->put_StartTime({});
    timeline->put_EndTime(end_time);
    timeline->put_MinSeekTime({});
    timeline->put_MaxSeekTime(info.commands.change_playback_position ? end_time : Foundation::TimeSpan {});
    timeline->put_Position(to_time_span(info.elapsed_time.value_or(0)));
    controls.timeline_controls->UpdateTimelineProperties(timeline.Get());

    if (info.playback_rate.has_value() && *info.playback_rate > 0)
        controls.timeline_controls->put_PlaybackRate(*info.playback_rate);
}

void MediaSessionPlatformBackendWindows::update_seek_handler(bool can_seek)
{
    auto& controls = *m_controls;
    if (can_seek == controls.position_change_token.has_value())
        return;

    if (!can_seek) {
        controls.timeline_controls->remove_PlaybackPositionChangeRequested(*controls.position_change_token);
        controls.position_change_token.clear();
        return;
    }

    EventRegistrationToken token {};
    if (SUCCEEDED(controls.timeline_controls->add_PlaybackPositionChangeRequested(controls.position_change_handler.Get(), &token)))
        controls.position_change_token = token;
}

void MediaSessionPlatformBackendWindows::update_artwork(RefPtr<Gfx::Bitmap const> const& artwork)
{
    auto& controls = *m_controls;
    if (same_artwork(artwork, controls.artwork))
        return;

    controls.artwork = artwork;
    auto generation = ++controls.artwork_generation;
    controls.cancel_artwork_store();
    controls.artwork_writer.Reset();
    controls.artwork_stream.Reset();

    auto clear_thumbnail = [&] {
        controls.display->put_Thumbnail(nullptr);
        controls.display->Update();
    };
    if (!artwork) {
        clear_thumbnail();
        return;
    }

    auto png = Gfx::PNGWriter::encode(*artwork);
    if (png.is_error()) {
        clear_thumbnail();
        return;
    }

    ComPtr<Streams::IRandomAccessStream> stream;
    ComPtr<Streams::IOutputStream> output_stream;
    ComPtr<Streams::IDataWriterFactory> writer_factory;
    ComPtr<Streams::IDataWriter> writer;
    ComPtr<Foundation::IAsyncOperation<UINT32>> store;
    if (FAILED(::Windows::Foundation::ActivateInstance(HStringReference(RuntimeClass_Windows_Storage_Streams_InMemoryRandomAccessStream).Get(), stream.GetAddressOf()))
        || FAILED(stream.As(&output_stream))
        || FAILED(::Windows::Foundation::GetActivationFactory(HStringReference(RuntimeClass_Windows_Storage_Streams_DataWriter).Get(), writer_factory.GetAddressOf()))
        || FAILED(writer_factory->CreateDataWriter(output_stream.Get(), &writer))
        || FAILED(writer->WriteBytes(static_cast<UINT32>(png.value().size()), png.value().data()))
        || FAILED(writer->StoreAsync(&store))) {
        clear_thumbnail();
        return;
    }

    controls.artwork_stream = move(stream);
    controls.artwork_writer = move(writer);
    controls.artwork_store = store;

    auto on_stored = Callback<StoreCompletedHandler>([relay = controls.relay, generation](Foundation::IAsyncOperation<UINT32>*, Foundation::AsyncStatus status) -> HRESULT {
        if (status == Foundation::AsyncStatus::Completed)
            relay->post([generation](MediaSessionPlatformBackendWindows& backend) { backend.show_artwork(generation); });
        return S_OK;
    });
    store->put_Completed(on_stored.Get());
}

void MediaSessionPlatformBackendWindows::show_artwork(u64 generation)
{
    auto& controls = *m_controls;
    if (generation != controls.artwork_generation || !controls.artwork_stream)
        return;
    controls.artwork_store.Reset();

    ComPtr<Streams::IRandomAccessStreamReferenceStatics> references;
    ComPtr<Streams::IRandomAccessStreamReference> reference;
    if (FAILED(::Windows::Foundation::GetActivationFactory(HStringReference(RuntimeClass_Windows_Storage_Streams_RandomAccessStreamReference).Get(), references.GetAddressOf()))
        || FAILED(references->CreateFromStream(controls.artwork_stream.Get(), &reference)))
        return;

    controls.display->put_Thumbnail(reference.Get());
    controls.display->Update();
}

}
