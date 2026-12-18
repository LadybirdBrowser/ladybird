/*
 * Copyright (c) 2020-2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWebCommon/HighResolutionTime/DOMHighResTimeStamp.h>

namespace Web::DOM {

struct EventInit {
    bool bubbles { false };
    bool cancelable { false };
    bool composed { false };
};

// https://dom.spec.whatwg.org/#event
class WEB_API Event : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(Event, event)

public:
    template<typename T>
    bool fast_is() const = delete;

    // NB: This takes the relevant settings object of the global object that the event is created in, which gives the
    //     time stamp of the event.
    [[nodiscard]] static GC::Ref<Event> create(HTML::EnvironmentSettingsObject const& relevant_settings_object, Utf16FlyString const& event_name, EventInit const& event_init = {});
    [[nodiscard]] static GC::Ref<Event> create(Utf16FlyString const& event_name, HighResolutionTime::DOMHighResTimeStamp);
    [[nodiscard]] static GC::Ref<Event> create(Utf16FlyString const& event_name, EventInit const& event_init, HighResolutionTime::DOMHighResTimeStamp);

    Utf16FlyString const& type() const { return core().type; }

    GC::Ptr<EventTarget> target() const { return core().target; }

    void set_related_target(GC::Ptr<EventTarget> related_target) { core().related_target = related_target; }

    GC::Ptr<EventTarget> current_target() const { return core().current_target; }

    void set_in_passive_listener(bool in_passive_listener) { core().in_passive_listener = in_passive_listener; }

    void set_bubbles(bool bubbles) { core().bubbles = bubbles; }

    void set_cancelable(bool cancelable) { core().cancelable = cancelable; }

    void set_composed(bool composed) { core().composed = composed; }

    bool is_trusted() const { return core().is_trusted; }
    void set_is_trusted(bool is_trusted) { core().is_trusted = is_trusted; }

    // https://dom.spec.whatwg.org/#dom-event-preventdefault
    void prevent_default();

private:
    RustFFI::EventCore& core() { return *reinterpret_cast<RustFFI::EventCore*>(reinterpret_cast<u8*>(this) + RustFFI::EVENT_CORE_OFFSET); }
    RustFFI::EventCore const& core() const { return const_cast<Event&>(*this).core(); }
};

}
