/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Forward.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WindowEventHandlers.h>
#include <LibWebCommon/HTML/UserActivationConsumption.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class WEB_API Window final : public DOM::EventTarget {
    GC_CELL(Window, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(Window);

public:
    static constexpr u8 event_target_core_flag = DOM::RustFFI::EVENT_TARGET_IS_WINDOW;

    [[nodiscard]] static GC::Ref<Window> create();

    ~Window();

    GC::Ref<GC::ForeignCell> state() const { return m_core.state.as_nonnull(); }

    EnvironmentSettingsObject& relevant_settings_object() const;
    void set_environment_settings_object(Badge<WindowEnvironmentSettingsObject>, WindowEnvironmentSettingsObject&);

    Page& page();
    Page const& page() const;

    // https://html.spec.whatwg.org/multipage/window-object.html#concept-document-window
    DOM::Document const& associated_document() const { return *m_core.associated_document; }
    DOM::Document& associated_document() { return *m_core.associated_document; }
    GC::Ptr<DOM::Document> associated_document_if_any() const { return m_core.associated_document; }
    void set_associated_document(DOM::Document&);

    // https://html.spec.whatwg.org/multipage/window-object.html#window-bc
    GC::Ptr<BrowsingContext const> browsing_context() const;
    GC::Ptr<BrowsingContext> browsing_context();

    GC::Ptr<LocalNavigable> navigable() const;

    // The targetNavigable of the window open steps, or null if they choose none or throw.
    static GC::Ptr<Navigable> open_window(Utf16String const& url, Utf16String const& target, Utf16String const& features);

    // Null if the getter of the attribute throws.
    GC::Ptr<Storage> local_storage();
    GC::Ptr<Storage> session_storage();

    // https://html.spec.whatwg.org/multipage/interaction.html#sticky-activation
    bool has_sticky_activation() const;

    // https://html.spec.whatwg.org/multipage/interaction.html#transient-activation
    bool has_transient_activation() const;

    // https://html.spec.whatwg.org/multipage/interaction.html#history-action-activation
    bool has_history_action_activation() const;

    // JS API functions
    GC::Ref<WindowProxy> window() const;
    GC::Ref<Navigation> navigation() const;
    void focus();

    GC::Ptr<MediaCapture::MediaDevices> media_devices_if_created() const;
    // https://html.spec.whatwg.org/multipage/interaction.html#close-watcher-manager
    DOM::RustFFI::CloseWatcherManager& close_watcher_manager() const;

    void queue_posted_message(SerializedTransferRecord, Variant<Utf16String, URL::Origin> const& target_origin, URL::Origin const& source_origin, GC::Ptr<WindowProxy> source);

    i32 inner_width() const;
    i32 inner_height() const;

    double device_pixel_ratio() const;

    // Adds the steps to run with the timestamp when this next runs its animation frame callbacks.
    void add_animation_frame_steps(GC::Ref<GC::Function<void(double)>>);

    void notify_about_user_activation();
    enum class NotifyPageClient : u8 {
        No,
        Yes,
    };
    static void run_activation_notification_steps(DOM::Document&, NotifyPageClient = NotifyPageClient::Yes);
    void consume_user_activation();

    void consume_history_action_user_activation();

    // Steps 4 and 5 of both consumptions for the windows a page hosts. The UI process runs this in every page of the
    // tab, since the navigables of top's active document span its pages.
    static void consume_user_activation_of_windows_hosted_by(Page&, UserActivationConsumption);

    static bool in_test_mode();
    static void set_enable_test_mode(bool);
    static void set_internals_object_exposed(bool);

private:
    Window();

    virtual void visit_edges(Cell::Visitor&) override;

    DOM::RustFFI::WindowCore m_core {};
};

}
