/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Function.h>
#include <AK/IterationDecision.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>
#include <AK/Variant.h>
#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Forward.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/GlobalEventHandlers.h>
#include <LibWeb/HTML/StructuredSerialize.h>
#include <LibWeb/HTML/WindowEventHandlers.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWebCommon/HTML/UserActivationConsumption.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::HTML {

class Window;

}

namespace JS {

class HostObject;

}

namespace Web::Bindings {

class WrapperWorld;

WEB_API WebIDL::ExceptionOr<void> initialize_window_web_interfaces(HTML::Window&, GC::Cell& realm_execution_context);

}

namespace Web::HTML {

class WEB_API Window final : public DOM::EventTarget {
    WEB_WRAPPABLE(Window, DOM::EventTarget);
    GC_DECLARE_ALLOCATOR(Window);

    friend WebIDL::ExceptionOr<void> Bindings::initialize_window_web_interfaces(Window&, GC::Cell&);

public:
    [[nodiscard]] static GC::Ref<Window> create();

    ~Window();

    GC::Ref<GC::ForeignCell> state() const { return m_state; }

    EnvironmentSettingsObject& relevant_settings_object() const;
    void set_environment_settings_object(Badge<WindowEnvironmentSettingsObject>, WindowEnvironmentSettingsObject&);

    // ^DOM::EventTarget
    virtual bool dispatch_event(DOM::Event&) override;
    bool dispatch_event_with_legacy_target_override(DOM::Event&);

    virtual Optional<URL::Origin> extract_an_origin() const override;

    Page& page();
    Page const& page() const;

    // https://html.spec.whatwg.org/multipage/window-object.html#concept-document-window
    DOM::Document const& associated_document() const { return *m_associated_document; }
    DOM::Document& associated_document() { return *m_associated_document; }
    GC::Ptr<DOM::Document> associated_document_if_any() const { return m_associated_document; }
    void set_associated_document(DOM::Document&);

    // https://html.spec.whatwg.org/multipage/window-object.html#window-bc
    GC::Ptr<BrowsingContext const> browsing_context() const;
    GC::Ptr<BrowsingContext> browsing_context();

    GC::Ptr<LocalNavigable> navigable() const;

    // The targetNavigable of the window open steps, or null if they choose none or throw.
    static GC::Ptr<Navigable> open_window(Utf16String const& url, Utf16String const& target, Utf16String const& features);

    CSS::Parser::ValueParserFFI::MediaFeatureEnvironment media_feature_environment() const;

    void fire_a_page_transition_event(Utf16FlyString const& event_name, bool persisted);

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
    static bool is_internals_object_exposed();

    static void for_each_active(Function<IterationDecision(Window&)> callback);

private:
    Window();

    virtual void visit_edges(Cell::Visitor&) override;

    // https://html.spec.whatwg.org/multipage/window-object.html#concept-document-window
    GC::Ptr<DOM::Document> m_associated_document;
    GC::Ptr<WindowEnvironmentSettingsObject> m_environment_settings_object;

    // The Window of Bindings/Rust/src/html/window.rs.
    GC::Ref<GC::ForeignCell> m_state;
};

}
