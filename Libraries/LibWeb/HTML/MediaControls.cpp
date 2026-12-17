/*
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NumberFormat.h>
#include <AK/Utf16StringBuilder.h>
#include <AK/WeakPtr.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/DOMTokenList.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/AudioTrackList.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/HTMLVideoElement.h>
#include <LibWeb/HTML/MediaControls.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/TimeRanges.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/MediaClient/RemotePlaybackManager.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/PictureInPicture/PictureInPictureController.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/UIEvents/EventNames.h>
#include <LibWeb/UIEvents/KeyboardEvent.h>
#include <LibWeb/UIEvents/MouseEvent.h>
#include <LibWebCommon/Clipboard/SystemClipboard.h>

namespace Web::HTML {

extern "C" {
// Defined in Bindings/Rust/src/html/animation_frame_callbacks.rs.
u32 web_html_window_request_animation_frame(Window&, GC::Function<void(double)>&);
void web_html_window_cancel_animation_frame(Window&, u32 handle);
}

MediaControls::MediaControls(HTMLMediaElement& host, HTMLMediaElement& media_element)
    : m_host(host)
    , m_media_element(media_element)
{
    create_shadow_tree();
    set_up_event_listeners();
}

MediaControls::~MediaControls()
{
    if (m_media_element)
        m_media_element->remove_playback_debug_info_listener(*this);
    remove_event_listeners();
    if (m_host)
        m_host->set_shadow_root(nullptr);
}

void MediaControls::visit_edges(GC::Cell::Visitor& visitor)
{
    (void)visitor;
}

void MediaControls::update_visibility()
{
    auto& host = *m_host;

    m_dom->container->class_list()->toggle("controls-hidden"_utf16, !host.should_expose_user_interface());
    m_dom->container->class_list()->toggle("picture-in-picture"_utf16, host.is_picture_in_picture_element());
    update_placeholder_visibility();
    update_statistics_visibility();

    update_timeline();
    update_timestamp();
    request_timeline_update();
}

void MediaControls::create_shadow_tree()
{
    auto& host = *m_host;
    auto& document = host.document();

    bool is_video = is<HTMLVideoElement>(host);

    auto shadow_root = DOM::ShadowRoot::create(document, host, Web::DOM::ShadowRootMode::Closed);
    shadow_root->set_user_agent_internal(true);
    host.set_shadow_root(shadow_root);

    auto options = MediaControlsDOM::Options::None;
    if (is_video) {
        options |= MediaControlsDOM::Options::Video;
        // Only an element that shows its own media can show it fullscreen. One that shows another element's media is
        // the player of a Picture-in-Picture window.
        if (&host == m_media_element.ptr().ptr())
            options |= MediaControlsDOM::Options::Fullscreen;
    }
    m_dom = MediaControlsDOM(document, *shadow_root, options);

    if (is_video)
        m_dom->container->class_list()->add("video"_utf16);
    else
        m_dom->container->class_list()->add("audio"_utf16);
    if (is_picture_in_picture_player())
        m_dom->container->class_list()->add("picture-in-picture-player"_utf16);

    // Initialize state
    update_play_pause_icon();
    update_timestamp();
    update_volume_and_mute_indicator();
    update_fullscreen_icon();
    update_visibility();

    show_controls();
}

template<typename T, CallableAs<bool, MediaControls&, T&> Handler>
GC::Ref<DOM::IDLEventListener> MediaControls::add_event_listener(EnvironmentSettingsObject& settings_object, DOM::EventTarget& target, Utf16FlyString const& event_name, ListenOnce listen_once, Handler)
{
    // NB: A handler captures nothing and is handed these controls, which it holds weakly so that it does nothing once the
    //     controls are gone.
    static_assert(__is_empty(Handler) && IsConstructible<Handler>, "A media controls handler captures nothing");
    auto callback = WebIDL::create_native_callback(settings_object, GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr<MediaControls>()), [](WeakPtr<MediaControls>& controls, DOM::Event* event) {
        if (!controls || !event)
            return;
        if (auto* typed_event = as_if<T>(*event)) {
            if (Handler {}(*controls, *typed_event))
                typed_event->prevent_default();
        }
    }));
    auto listener = DOM::IDLEventListener::create(callback);

    DOM::EventTarget::AddEventListenerOptions options;
    options.once = listen_once == ListenOnce::Yes;
    target.add_event_listener(event_name, listener, options);

    m_registered_event_listeners.empend(target, event_name, listener);
    return listener;
}

template<CallableAs<bool, MediaControls&> Handler>
GC::Ref<DOM::IDLEventListener> MediaControls::add_event_listener(EnvironmentSettingsObject& settings_object, DOM::EventTarget& target, Utf16FlyString const& event_name, Handler)
{
    return add_event_listener<DOM::Event>(settings_object, target, event_name, ListenOnce::No, [](MediaControls& controls, DOM::Event&) {
        return Handler {}(controls);
    });
}

template<CallableAs<bool, MediaControls&, UIEvents::MouseEventData const&> Handler>
GC::Ref<DOM::IDLEventListener> MediaControls::add_event_listener(EnvironmentSettingsObject& settings_object, DOM::EventTarget& target, Utf16FlyString const& event_name, Handler handler)
{
    return add_event_listener(settings_object, target, event_name, ListenOnce::No, handler);
}

template<CallableAs<bool, MediaControls&, UIEvents::MouseEventData const&> Handler>
GC::Ref<DOM::IDLEventListener> MediaControls::add_event_listener(EnvironmentSettingsObject& settings_object, DOM::EventTarget& target, Utf16FlyString const& event_name, ListenOnce listen_once, Handler)
{
    return add_event_listener<DOM::Event>(settings_object, target, event_name, listen_once, [](MediaControls& controls, DOM::Event& event) {
        auto mouse_event = UIEvents::mouse_event_attributes(event);
        return mouse_event.has_value() && Handler {}(controls, *mouse_event);
    });
}

void MediaControls::remove_event_listeners()
{
    for (auto const& [target, event_name, listener] : m_registered_event_listeners) {
        if (!target)
            continue;
        if (!listener)
            continue;
        target->remove_event_listener(event_name, listener.ptr(), {});
    }
    m_registered_event_listeners.clear();

    // Cancel through the window that the frame was requested from, not through our host. We're torn down from our
    // host's finalizer, so the GC may already have cleared our weak pointer to it, while the window may live on and
    // would otherwise call back into us.
    if (m_request_animation_frame_id != 0 && m_animation_frame_window)
        web_html_window_cancel_animation_frame(*m_animation_frame_window, m_request_animation_frame_id);
}

// NB: Timeline and volume scrubbing share one mousemove listener slot, so a scrub that starts before the previous one
//     has seen its mouseup drops the previous listener first, rather than leaving it on the window.
void MediaControls::remove_scrubbing_mousemove_listener()
{
    if (auto mousemove_listener = m_scrubbing_mousemove_listener.ptr())
        relevant_window(*m_host).remove_event_listener(UIEvents::EventNames::mousemove, mousemove_listener, {});
    m_scrubbing_mousemove_listener = nullptr;
}

void MediaControls::set_up_event_listeners()
{
    auto& host = *m_host;
    auto& media_element = *m_media_element;

    // Listeners on the media element and its tracks belong to its realm, and the rest to the host's.
    auto& settings_object = HTML::relevant_settings_object(host);
    auto& media_settings_object = HTML::relevant_settings_object(media_element);

    // Media element state events
    add_event_listener(media_settings_object, media_element, HTML::EventNames::play, [](MediaControls& self) {
        self.update_play_pause_icon();
        self.update_placeholder_visibility();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::pause, [](MediaControls& self) {
        self.update_play_pause_icon();
        self.update_placeholder_visibility();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::playing, [](MediaControls& self) {
        self.update_play_pause_icon();
        self.update_placeholder_visibility();
        self.request_timeline_update();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::seeked, [](MediaControls& self) {
        self.update_placeholder_visibility();
        if (self.m_scrubbing_timeline != Scrubbing::No)
            self.submit_pending_scrub_seek();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::timeupdate, [](MediaControls& self) {
        self.update_timeline();
        self.update_timestamp();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::progress, [](MediaControls& self) {
        self.update_timeline();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::durationchange, [](MediaControls& self) {
        self.update_timeline();
        self.update_timestamp();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::volumechange, [](MediaControls& self) {
        self.update_volume_and_mute_indicator();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::loadedmetadata, [](MediaControls& self) {
        self.update_timestamp();
        self.update_volume_and_mute_indicator();
        return true;
    });
    add_event_listener(media_settings_object, *media_element.audio_tracks()->event_target(), HTML::EventNames::addtrack, [](MediaControls& self) {
        self.update_volume_and_mute_indicator();
        return true;
    });
    add_event_listener(media_settings_object, *media_element.audio_tracks()->event_target(), HTML::EventNames::removetrack, [](MediaControls& self) {
        self.update_volume_and_mute_indicator();
        return true;
    });
    add_event_listener(media_settings_object, media_element, HTML::EventNames::emptied, [](MediaControls& self) {
        self.update_placeholder_visibility();
        self.update_timeline();
        self.update_timestamp();
        self.update_volume_and_mute_indicator();
        self.m_playback_debug_info = nullptr;
        self.refresh_statistics();
        return true;
    });
    for (auto const& event_name : { HTML::EventNames::loadstart, HTML::EventNames::suspend, HTML::EventNames::abort, HTML::EventNames::error, HTML::EventNames::ratechange }) {
        add_event_listener(media_settings_object, media_element, event_name, [](MediaControls& self) {
            self.refresh_statistics();
            return true;
        });
    }

    if (m_dom->statistics_panel) {
        add_event_listener(settings_object, *m_dom->statistics_copy_button, UIEvents::EventNames::click, [](MediaControls& self) {
            self.copy_statistics();
            return true;
        });
        add_event_listener(settings_object, *m_dom->statistics_close_button, UIEvents::EventNames::click, [](MediaControls& self) {
            // Hiding the statistics can destroy these controls, so it waits until this event has been dispatched.
            auto& host = *self.m_host;
            Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(host.heap(), GC::captures(GC::Ref { host }), [](auto& host) {
                host->set_showing_statistics(false);
            }));
            return true;
        });
        add_event_listener(settings_object, host.document(), HTML::EventNames::selectionchange, [](MediaControls& self) {
            if (self.m_statistics_refresh_is_held_for_selection && !self.statistics_text_is_selected())
                self.refresh_statistics();
            return false;
        });
    }

    if (m_dom->fullscreen_button) {
        add_event_listener(settings_object, host.document(), HTML::EventNames::fullscreenchange, [](MediaControls& self) {
            self.update_fullscreen_icon();
            return true;
        });
    }

    // Play/pause button
    add_event_listener(settings_object, *m_dom->play_button, UIEvents::EventNames::click, [](MediaControls& self) {
        self.toggle_playback();
        return true;
    });

    // Video overlay click — toggle playback when clicking outside the controls
    if (m_dom->video_overlay) {
        add_event_listener(settings_object, *m_dom->video_overlay, UIEvents::EventNames::click, [](MediaControls& self) {
            self.toggle_playback();
            return true;
        });
    }

    // Timeline scrubbing
    static constexpr auto compute_timeline_progress = [](UIEvents::MouseEventData const& event, DOM::Element& timeline_element) -> double {
        CSSPixelRect rect;
        DOM::RustFFI::rust_dom_element_bounding_client_rect(&timeline_element, &rect);
        return clamp((event.client_x - rect.left().to_double()) / rect.width().to_double(), 0.0, 1.0);
    };

    add_event_listener(settings_object, *m_dom->timeline_element, UIEvents::EventNames::mousedown, [](MediaControls& self, UIEvents::MouseEventData const& event) {
        VERIFY(self.m_media_element);
        VERIFY(self.m_dom->timeline_element);

        auto range = self.timeline_range();
        if (!range.has_value())
            return false;

        auto progress = compute_timeline_progress(event, *self.m_dom->timeline_element);

        self.m_scrubbing_timeline = Scrubbing::WhilePaused;
        if (!self.m_media_element->paused()) {
            self.m_media_element->pause();
            self.m_scrubbing_timeline = Scrubbing::WhilePlaying;
        }

        self.m_pending_scrub_seek_time = range->time_at(progress);
        self.submit_pending_scrub_seek();
        self.set_timeline_progress(progress);
        self.set_timestamp(range->time_at(progress), self.m_media_element->duration());

        auto& settings_object = HTML::relevant_settings_object(*self.m_host);
        auto& window = relevant_window(*self.m_host);

        self.remove_scrubbing_mousemove_listener();
        self.m_scrubbing_mousemove_listener = self.add_event_listener(settings_object, window, UIEvents::EventNames::mousemove, [](MediaControls& self, UIEvents::MouseEventData const& event) {
            VERIFY(self.m_media_element);
            VERIFY(self.m_dom->timeline_element);

            auto range = self.timeline_range();
            if (!range.has_value())
                return false;

            auto progress = compute_timeline_progress(event, *self.m_dom->timeline_element);

            self.seek_while_scrubbing(range->time_at(progress));
            self.set_timeline_progress(progress);
            self.set_timestamp(range->time_at(progress), self.m_media_element->duration());
            return true;
        });

        self.add_event_listener(settings_object, window, UIEvents::EventNames::mouseup, ListenOnce::Yes, [](MediaControls& self, UIEvents::MouseEventData const& event) {
            VERIFY(self.m_media_element);
            VERIFY(self.m_dom->timeline_element);

            auto was_playing = self.m_scrubbing_timeline == Scrubbing::WhilePlaying;
            self.m_scrubbing_timeline = Scrubbing::No;
            self.m_pending_scrub_seek_time.clear();
            self.m_scrub_seek_preemption_timer.clear();

            if (auto range = self.timeline_range(); range.has_value())
                self.set_current_time(range->time_at(compute_timeline_progress(event, *self.m_dom->timeline_element)));

            if (was_playing && !self.m_media_element->ended())
                self.m_media_element->play_from_user_interaction();

            self.update_play_pause_icon();

            self.remove_scrubbing_mousemove_listener();
            return true;
        });

        return true;
    });

    // Speaker button
    add_event_listener(settings_object, *m_dom->mute_button, UIEvents::EventNames::click, [](MediaControls& self) {
        VERIFY(self.m_media_element);
        self.m_media_element->set_muted(!self.m_media_element->muted());
        return true;
    });

    // Volume scrubbing
    static constexpr auto compute_volume = [](UIEvents::MouseEventData const& event, DOM::Element& volume_element) -> Optional<double> {
        CSSPixelRect rect;
        DOM::RustFFI::rust_dom_element_bounding_client_rect(&volume_element, &rect);
        if (rect.width() <= 0)
            return {};
        return clamp((event.client_x - rect.left().to_double()) / rect.width().to_double(), 0.0, 1.0);
    };

    add_event_listener(settings_object, *m_dom->volume_area, UIEvents::EventNames::mousedown, [](MediaControls& self, UIEvents::MouseEventData const& event) {
        VERIFY(self.m_media_element);
        VERIFY(self.m_dom->volume_element);

        auto volume = compute_volume(event, *self.m_dom->volume_element);
        if (!volume.has_value())
            return false;

        self.m_scrubbing_volume = true;

        self.set_volume(*volume);

        auto& settings_object = HTML::relevant_settings_object(*self.m_host);
        auto& window = relevant_window(*self.m_host);

        self.remove_scrubbing_mousemove_listener();
        self.m_scrubbing_mousemove_listener = self.add_event_listener(settings_object, window, UIEvents::EventNames::mousemove, [](MediaControls& self, UIEvents::MouseEventData const& event) {
            VERIFY(self.m_media_element);
            VERIFY(self.m_dom->volume_element);

            auto volume = compute_volume(event, *self.m_dom->volume_element);
            if (!volume.has_value())
                return false;

            self.set_volume(*volume);
            return true;
        });

        self.add_event_listener(settings_object, window, UIEvents::EventNames::mouseup, ListenOnce::Yes, [](MediaControls& self, UIEvents::MouseEventData const& event) {
            VERIFY(self.m_media_element);
            VERIFY(self.m_dom->volume_element);

            self.m_scrubbing_volume = false;

            auto volume = compute_volume(event, *self.m_dom->volume_element);
            if (volume.has_value())
                self.set_volume(*volume);

            self.remove_scrubbing_mousemove_listener();
            return true;
        });

        return true;
    });

    // The placeholder of a video playing in Picture-in-Picture brings it back to the page.
    if (m_dom->exit_picture_in_picture_button) {
        add_event_listener(settings_object, *m_dom->exit_picture_in_picture_button, UIEvents::EventNames::click, [](MediaControls& self) {
            auto& document = self.m_host->document();
            if (self.m_host->is_picture_in_picture_element())
                document.page().picture_in_picture_controller().enqueue_exit(document, nullptr);
            return true;
        });
    }

    // Fullscreen button
    if (m_dom->fullscreen_button) {
        add_event_listener(settings_object, *m_dom->fullscreen_button, UIEvents::EventNames::click, [](MediaControls& self) {
            self.toggle_fullscreen();
            return true;
        });

        VERIFY(m_dom->video_overlay);
        add_event_listener(settings_object, *m_dom->video_overlay, UIEvents::EventNames::dblclick, [](MediaControls& self) {
            self.toggle_fullscreen();
            return true;
        });
    }

    // Hover detection for video controls visibility
    if (is<HTMLVideoElement>(host)) {
        add_event_listener(settings_object, host, UIEvents::EventNames::mouseenter, [](MediaControls& self) {
            self.show_controls();
            return true;
        });
        add_event_listener(settings_object, host, UIEvents::EventNames::mousemove, [](MediaControls& self) {
            self.show_controls();
            return true;
        });
        add_event_listener(settings_object, host, UIEvents::EventNames::mouseleave, [](MediaControls& self) {
            self.hide_controls();
            return true;
        });

        add_event_listener(settings_object, *m_dom->control_bar, UIEvents::EventNames::mouseenter, [](MediaControls& self) {
            self.m_hovering_controls = true;
            self.show_controls();
            return true;
        });
        add_event_listener(settings_object, *m_dom->control_bar, UIEvents::EventNames::mouseleave, [](MediaControls& self) {
            self.m_hovering_controls = false;
            self.show_controls();
            return true;
        });
    }

    // Keyboard handling
    add_event_listener<DOM::Event>(settings_object, host, UIEvents::EventNames::keydown, ListenOnce::No, [](MediaControls& self, DOM::Event& event) {
        auto key_code = UIEvents::keyboard_event_key_code(event);
        if (!key_code.has_value())
            return false;

        VERIFY(self.m_media_element);

        if (!self.m_host->should_expose_user_interface())
            return false;
        if (self.is_in_statistics(self.m_host->document().focused_area()))
            return false;

        constexpr double arrow_time_step = 5.0;
        constexpr double arrow_volume_step = 0.1;

        switch (*key_code) {
        case UIEvents::KeyCode::Key_Space:
            self.toggle_playback();
            break;
        case UIEvents::KeyCode::Key_Home:
            self.set_current_time(0);
            break;
        case UIEvents::KeyCode::Key_End: {
            auto range = self.timeline_range();
            if (!range.has_value())
                return false;
            self.set_current_time(range->end);
            break;
        }
        case UIEvents::KeyCode::Key_Right:
            self.set_current_time(self.m_media_element->current_time() + arrow_time_step);
            break;
        case UIEvents::KeyCode::Key_Left:
            self.set_current_time(self.m_media_element->current_time() - arrow_time_step);
            break;
        case UIEvents::KeyCode::Key_Up:
            self.set_volume(self.m_media_element->volume() + arrow_volume_step);
            break;
        case UIEvents::KeyCode::Key_Down:
            self.set_volume(self.m_media_element->volume() - arrow_volume_step);
            break;
        case UIEvents::KeyCode::Key_M:
            self.toggle_mute();
            break;
        case UIEvents::KeyCode::Key_F:
            self.toggle_fullscreen();
            break;
        default:
            return false;
        }

        return true;
    });

    request_timeline_update();
}

void MediaControls::toggle_playback()
{
    if (m_scrubbing_timeline != Scrubbing::No)
        return;
    if (m_media_element->paused())
        m_media_element->play_from_user_interaction();
    else
        m_media_element->pause();
    show_controls();
}

void MediaControls::set_current_time(double time)
{
    m_media_element->seek_from_media_controls(time);
    update_timeline();
    update_timestamp();
    show_controls();
}

void MediaControls::seek_while_scrubbing(double time)
{
    m_pending_scrub_seek_time = time;
    if (m_media_element->seeking())
        return;
    submit_pending_scrub_seek();
}

void MediaControls::submit_pending_scrub_seek()
{
    if (!m_pending_scrub_seek_time.has_value())
        return;
    auto time = m_pending_scrub_seek_time.release_value();

    if (!m_scrub_seek_preemption_timer) {
        constexpr int scrub_seek_preemption_timeout_ms = 500;
        m_scrub_seek_preemption_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(scrub_seek_preemption_timeout_ms), [this] {
            submit_pending_scrub_seek();
        });
        m_scrub_seek_preemption_timer->start();
    } else {
        m_scrub_seek_preemption_timer->restart();
    }

    set_current_time(time);
}

void MediaControls::set_volume(double volume)
{
    volume = clamp(volume, 0.0, 1.0);
    MUST(m_media_element->set_volume(volume));
    m_media_element->set_muted(false);
    show_controls();
}

void MediaControls::toggle_mute()
{
    m_media_element->set_muted(!m_media_element->muted());
    show_controls();
}

void MediaControls::toggle_fullscreen()
{
    VERIFY(m_host);
    m_host->toggle_fullscreen();
}

void MediaControls::update_play_pause_icon()
{
    VERIFY(m_media_element);
    VERIFY(m_dom->play_pause_icon);

    auto paused = [&] {
        if (m_scrubbing_timeline != Scrubbing::No)
            return m_scrubbing_timeline == Scrubbing::WhilePaused;
        return m_media_element->paused();
    }();

    m_dom->play_pause_icon->class_list()->toggle("playing"_utf16, !paused);
}

static Utf16String format_percent(double value)
{
    return Utf16String::formatted("{}%", value * 100);
}

Optional<MediaControls::TimelineRange> MediaControls::timeline_range() const
{
    VERIFY(m_media_element);

    auto seekable = m_media_element->seekable();
    if (seekable->length() == 0)
        return {};

    auto index = seekable->length() - 1;
    auto seekable_range = seekable->range(index);
    TimelineRange range { seekable_range.start, seekable_range.end };

    if (!isfinite(range.start) || !isfinite(range.end) || range.span() <= 0.0)
        return {};
    return range;
}

void MediaControls::update_timeline()
{
    VERIFY(m_media_element);
    VERIFY(m_dom->timeline_track);
    VERIFY(m_dom->timeline_fill);

    if (!timeline_is_shown())
        return;

    auto range = timeline_range();
    if (m_scrubbing_timeline == Scrubbing::No) {
        double progress = 0.0;
        if (range.has_value())
            progress = clamp(range->progress_at(m_media_element->current_time()), 0.0, 1.0);
        set_timeline_progress(progress);
    }

    auto buffered = m_media_element->buffered();
    auto range_count = buffered->length();
    if (!range.has_value())
        range_count = 0;

    while (m_buffered_ranges.size() > range_count) {
        auto range_div = m_buffered_ranges.take_last();
        VERIFY(range_div.element);
        range_div.element->remove();
    }

    while (m_buffered_ranges.size() < range_count) {
        auto element = MUST(DOM::create_element(m_host->document(), HTML::TagNames::div, Namespace::HTML));
        element->class_list()->toggle("timeline-buffered"_utf16, true);
        MUST(element->style()->set_property(CSS::PropertyID::Display, "block"_utf16));
        m_dom->timeline_track->insert_before(element, nullptr);
        m_buffered_ranges.empend(*element);
    }

    for (size_t i = 0; i < range_count; i++) {
        auto& buffered_range = m_buffered_ranges[i];
        auto [range_start, range_end] = buffered->range(i);
        auto range_duration = range_end - range_start;
        auto left = range->progress_at(range_start);
        auto width = range_duration / range->span();
        if (left == buffered_range.left && width == buffered_range.width)
            continue;
        buffered_range.left = left;
        buffered_range.width = width;

        auto style = buffered_range.element->style();
        auto left_text = format_percent(left);
        auto width_text = format_percent(width);
        MUST(style->set_property(CSS::PropertyID::Left, left_text.utf16_view()));
        MUST(style->set_property(CSS::PropertyID::Width, width_text.utf16_view()));
    }
}

void MediaControls::set_timeline_progress(double progress)
{
    VERIFY(m_dom->timeline_fill);

    if (m_last_timeline_progress == progress)
        return;

    auto progress_text = format_percent(progress);
    MUST(m_dom->timeline_fill->style()->set_property(CSS::PropertyID::Width, progress_text.utf16_view()));
    m_last_timeline_progress = progress;
}

// A hidden video control bar is not kept up to date, so that a playing video does not need a rendering update every
// frame. It catches up when it shows.
bool MediaControls::timeline_is_shown() const
{
    if (!is<HTMLVideoElement>(*m_host))
        return true;
    return m_control_bar_is_shown && m_host->should_expose_user_interface();
}

void MediaControls::request_timeline_update()
{
    if (m_request_animation_frame_id != 0)
        return;
    if (!m_media_element->potentially_playing() || !timeline_is_shown())
        return;

    auto& window = relevant_window(*m_host);
    m_animation_frame_window = window;
    m_request_animation_frame_id = web_html_window_request_animation_frame(window, *GC::create_function(GC::Heap::the(), GC::captures(make_weak_ptr()), [](WeakPtr<MediaControls>& weak_self, double) {
        auto* self = weak_self.ptr();
        if (!self)
            return;
        self->m_request_animation_frame_id = 0;
        self->update_timeline();
        self->request_timeline_update();
    }));
}

// A time as minutes and seconds, such as 4:10, with the hours before them when there are any.
static String compact_digital_time(i64 time_in_seconds)
{
    auto hours = time_in_seconds / 3600;
    auto minutes = (time_in_seconds % 3600) / 60;
    auto seconds = time_in_seconds % 60;
    if (hours > 0)
        return MUST(String::formatted("{}:{:02}:{:02}", hours, minutes, seconds));
    return MUST(String::formatted("{}:{:02}", minutes, seconds));
}

void MediaControls::update_timestamp()
{
    VERIFY(m_media_element);
    if (!timeline_is_shown())
        return;

    double time = static_cast<double>(m_last_timestamp_time);
    if (m_scrubbing_timeline == Scrubbing::No)
        time = m_media_element->current_time();
    set_timestamp(time, m_media_element->duration());
}

void MediaControls::set_timestamp(double time, double duration)
{
    VERIFY(m_dom->timestamp_element);

    auto rounded_time = round_to<i64>(time);

    Optional<i64> rounded_duration;
    if (!isinf(duration))
        rounded_duration = isnan(duration) ? 0 : round_to<i64>(duration);

    if (rounded_time == m_last_timestamp_time && rounded_duration == m_last_timestamp_duration)
        return;
    m_last_timestamp_time = rounded_time;
    m_last_timestamp_duration = rounded_duration;

    // A Picture-in-Picture window's player shows the time and the duration on either side of its timeline.
    if (is_picture_in_picture_player()) {
        VERIFY(m_dom->duration_element);
        MUST(m_dom->timestamp_element->set_text_content(Utf16String::from_utf8(compact_digital_time(rounded_time))));
        MUST(m_dom->duration_element->set_text_content(rounded_duration.has_value() ? Utf16String::from_utf8(compact_digital_time(*rounded_duration)) : Utf16String {}));
        return;
    }

    auto timestamp_builder = Utf16StringBuilder();
    timestamp_builder.appendff("{}", human_readable_digital_time(rounded_time));
    if (rounded_duration.has_value())
        timestamp_builder.appendff(" / {}", human_readable_digital_time(*rounded_duration));

    MUST(m_dom->timestamp_element->set_text_content(timestamp_builder.to_string()));
}

void MediaControls::update_volume_and_mute_indicator()
{
    VERIFY(m_media_element);
    VERIFY(m_dom->volume_fill);
    VERIFY(m_dom->mute_button);

    auto volume = m_media_element->volume();
    auto has_audio = m_media_element->audio_tracks()->length() > 0;
    auto muted = !has_audio || m_media_element->muted();

    if (muted) {
        MUST(m_dom->volume_fill->style()->set_property(CSS::PropertyID::Width, "0"_utf16));
    } else {
        auto percentage = format_percent(volume);
        MUST(m_dom->volume_fill->style()->set_property(CSS::PropertyID::Width, percentage.utf16_view()));
    }

    auto new_volume_icon_state = [&] {
        if (volume > 0.5)
            return MuteIconState::High;
        if (volume > 0)
            return MuteIconState::Low;
        return MuteIconState::Empty;
    }();

    static auto icon_class = [](MuteIconState state) -> Utf16View {
        switch (state) {
        case MuteIconState::Empty:
            return {};
        case MuteIconState::Low:
            return u"low"sv;
        case MuteIconState::High:
            return u"high"sv;
        }
        VERIFY_NOT_REACHED();
    };

    if (new_volume_icon_state != m_mute_icon_state) {
        if (auto previous_class = icon_class(m_mute_icon_state); !previous_class.is_empty())
            m_dom->mute_button->class_list()->remove(previous_class);
        if (auto next_class = icon_class(new_volume_icon_state); !next_class.is_empty())
            m_dom->mute_button->class_list()->add(next_class);
        m_mute_icon_state = new_volume_icon_state;
    }

    if (muted != m_was_muted) {
        m_dom->mute_button->class_list()->toggle("muted"_utf16, muted);
        m_was_muted = muted;
    }

    if (has_audio != m_had_audio) {
        m_dom->volume_area->class_list()->toggle("hidden"_utf16, !has_audio);
        m_had_audio = has_audio;
    }
}

void MediaControls::update_fullscreen_icon()
{
    if (!m_dom->fullscreen_icon)
        return;

    VERIFY(m_host);

    auto is_fullscreen_element = m_host->document().fullscreen_element() == m_host;
    m_dom->fullscreen_icon->class_list()->toggle("fullscreen"_utf16, is_fullscreen_element);
}

void MediaControls::update_placeholder_visibility()
{
    VERIFY(m_media_element);

    if (!m_dom->placeholder_circle)
        return;

    auto display = should_show_placeholder() ? u"flex"sv : u"none"sv;
    MUST(m_dom->placeholder_circle->style()->set_property(CSS::PropertyID::Display, display));
}

bool MediaControls::should_show_placeholder() const
{
    VERIFY(m_media_element);
    VERIFY(m_dom->placeholder_circle);

    if (m_host->is_picture_in_picture_element())
        return false;

    auto const& video_element = as<HTMLVideoElement>(*m_media_element);
    return video_element.current_representation() != HTMLVideoElement::Representation::VideoFrame;
}

static Utf16View visible_class()
{
    return u"visible"sv;
}

void MediaControls::show_controls()
{
    VERIFY(m_media_element);
    VERIFY(m_dom->control_bar);

    m_dom->control_bar->class_list()->add(visible_class());

    if (!exchange(m_control_bar_is_shown, true)) {
        update_timeline();
        update_timestamp();
        request_timeline_update();
        control_bar_visibility_did_change();
    }

    if (!m_hover_timer) {
        constexpr int hover_timeout_ms = 1000;
        m_hover_timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(hover_timeout_ms), [&] {
            hide_controls();
        });
        m_hover_timer->start();
    } else {
        m_hover_timer->restart();
    }
}

void MediaControls::hide_controls()
{
    VERIFY(m_media_element);
    VERIFY(m_dom->control_bar);

    if (m_scrubbing_timeline != Scrubbing::No || m_scrubbing_volume || m_hovering_controls || m_picture_in_picture_window_controls_in_use)
        return;
    if (m_dom->placeholder_circle && should_show_placeholder())
        return;

    m_dom->control_bar->class_list()->remove(visible_class());
    m_hover_timer.clear();
    m_control_bar_is_shown = false;
    control_bar_visibility_did_change();
}

bool MediaControls::is_picture_in_picture_player() const
{
    return m_host.ptr() != m_media_element.ptr();
}

// The browser's controls over a Picture-in-Picture window show while its player's do, and the player's stay shown while
// the browser's are hovered, so that the two fade together.
void MediaControls::control_bar_visibility_did_change()
{
    if (is_picture_in_picture_player())
        m_host->document().page().client().page_did_change_picture_in_picture_player_controls_visibility(m_control_bar_is_shown);
}

void MediaControls::update_statistics_visibility()
{
    auto is_showing_statistics = m_host->is_showing_statistics();
    m_dom->container->class_list()->toggle("statistics-shown"_utf16, is_showing_statistics);
    if (is_showing_statistics) {
        if (m_statistics_sections.is_empty())
            refresh_statistics();
    } else {
        m_statistics_sections.clear();
        m_playback_debug_info = nullptr;
        if (auto content = m_dom->statistics_content)
            content->remove_all_children();
    }
    if (!m_media_element)
        return;
    if (is_showing_statistics)
        m_media_element->add_playback_debug_info_listener(*this);
    else
        m_media_element->remove_playback_debug_info_listener(*this);
}

void MediaControls::playback_debug_info_reported(NonnullRefPtr<MediaClient::PlaybackDebugInfo> info)
{
    if (!m_dom->statistics_panel || !m_host->is_showing_statistics() || !m_media_element)
        return;
    m_playback_debug_info = move(info);
    refresh_statistics();
}

void MediaControls::refresh_statistics()
{
    if (!m_dom->statistics_panel || !m_host->is_showing_statistics() || !m_media_element)
        return;
    show_statistics(describe_media_statistics(*m_media_element, m_playback_debug_info.ptr()));
}

bool MediaControls::is_in_statistics(GC::Ptr<DOM::Node const> node) const
{
    return node && m_dom->statistics_panel && node->is_shadow_including_inclusive_descendant_of(*m_dom->statistics_panel);
}

bool MediaControls::statistics_text_is_selected() const
{
    auto selection = m_host->document().get_selection();
    if (!selection || selection->is_collapsed())
        return false;
    return is_in_statistics(selection->anchor_node()) || is_in_statistics(selection->focus_node());
}

void MediaControls::show_statistics(Vector<MediaStatisticsSection> statistics)
{
    if (!m_dom->statistics_content || statistics == m_statistics_sections)
        return;
    // Rebuilding the statistics would lose a selection within them, so they are left as they are while one is made.
    m_statistics_refresh_is_held_for_selection = statistics_text_is_selected();
    if (m_statistics_refresh_is_held_for_selection)
        return;
    m_statistics_sections = move(statistics);

    auto& document = m_host->document();
    auto create_element_with_class = [&](Utf16FlyString const& class_name) {
        auto element = MUST(DOM::create_element(document, HTML::TagNames::div, Namespace::HTML));
        element->class_list()->toggle(class_name, true);
        return element;
    };
    auto create_text_element = [&](Utf16FlyString const& class_name, String const& text) {
        auto element = create_element_with_class(class_name);
        MUST(element->set_text_content(Utf16String::from_utf8(text)));
        return element;
    };
    auto append_rows = [&](DOM::Element& parent, ReadonlySpan<MediaStatisticsRow> rows) {
        for (auto const& row : rows) {
            auto row_element = create_element_with_class("statistics-row"_utf16);
            MUST(row_element->append_child(create_text_element("statistics-label"_utf16, row.label)));
            MUST(row_element->append_child(create_text_element("statistics-value"_utf16, row.value)));
            MUST(parent.append_child(row_element));
        }
    };

    auto& content = *m_dom->statistics_content;
    content.remove_all_children();
    for (auto const& section : m_statistics_sections) {
        auto section_element = create_element_with_class("statistics-section"_utf16);
        MUST(section_element->append_child(create_text_element("statistics-title"_utf16, section.title)));
        append_rows(section_element, section.rows);
        for (auto const& group : section.groups) {
            auto group_element = create_element_with_class("statistics-group"_utf16);
            MUST(group_element->append_child(create_text_element("statistics-group-title"_utf16, group.title)));
            append_rows(group_element, group.rows);
            MUST(section_element->append_child(group_element));
        }
        MUST(content.append_child(section_element));
    }
}

void MediaControls::copy_statistics()
{
    auto text = media_statistics_as_text(m_statistics_sections);
    auto& document = m_host->document();
    Vector<Clipboard::SystemClipboardRepresentation> representations;
    representations.empend("text/plain"_string, text.to_byte_string());
    // The statistics are not the page's to read back, so the copy is not attributed to it.
    document.page().client().page_did_insert_clipboard_item({ move(representations) }, "unspecified"sv, {});
}

void MediaControls::set_picture_in_picture_window_controls_in_use(bool in_use)
{
    if (!is_picture_in_picture_player())
        return;
    m_picture_in_picture_window_controls_in_use = in_use;
    show_controls();
}

}
