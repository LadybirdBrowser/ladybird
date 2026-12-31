/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <AK/ScopeGuard.h>
#include <AK/TypeCasts.h>
#include <AK/Vector.h>
#include <UI/Qt/TouchpadGesturesWindows.h>
#include <UI/Qt/WebContentView.h>

#include <QAbstractNativeEventFilter>
#include <QApplication>
#include <QCursor>
#include <QEvent>
#include <QGuiApplication>
#include <QNativeGestureEvent>
#include <QPlatformSurfaceEvent>
#include <QPointer>
#include <QPointingDevice>
#include <QScreen>
#include <QTimer>
#include <QWheelEvent>
#include <QWindow>

#include <AK/Windows.h>
#include <directmanipulation.h>
#include <wrl/client.h>
#include <wrl/implements.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;

namespace {

class WindowTouchpadGestures;

class ViewportEventHandler final : public Microsoft::WRL::RuntimeClass<Microsoft::WRL::RuntimeClassFlags<Microsoft::WRL::ClassicCom>, IDirectManipulationViewportEventHandler, IDirectManipulationInteractionEventHandler> {
public:
    explicit ViewportEventHandler(WindowTouchpadGestures& gestures)
        : m_gestures(&gestures)
    {
    }

    void detach() { m_gestures = nullptr; }

    virtual HRESULT STDMETHODCALLTYPE OnViewportStatusChanged(IDirectManipulationViewport*, DIRECTMANIPULATION_STATUS current, DIRECTMANIPULATION_STATUS previous) override;
    virtual HRESULT STDMETHODCALLTYPE OnViewportUpdated(IDirectManipulationViewport*) override { return S_OK; }
    virtual HRESULT STDMETHODCALLTYPE OnContentUpdated(IDirectManipulationViewport*, IDirectManipulationContent*) override;
    virtual HRESULT STDMETHODCALLTYPE OnInteraction(IDirectManipulationViewport2*, DIRECTMANIPULATION_INTERACTION_TYPE) override;

private:
    WindowTouchpadGestures* m_gestures { nullptr };
};

class WindowTouchpadGestures final
    : public QObject
    , public QAbstractNativeEventFilter {
public:
    static void watch(QWindow& window)
    {
        for (auto* gestures : all()) {
            if (&gestures->m_window == &window)
                return;
        }
        new WindowTouchpadGestures(window);
    }

    void viewport_status_changed(DIRECTMANIPULATION_STATUS current, DIRECTMANIPULATION_STATUS previous)
    {
        if (current == previous || (current != DIRECTMANIPULATION_READY && current != DIRECTMANIPULATION_ENABLED))
            return;
        switch_to_gesture(Gesture::None, FingersHaveLifted::Yes);
        if (!m_content_is_transformed || !m_viewport)
            return;
        m_content_is_transformed = false;
        m_scale = 1;
        m_offset = {};
        m_viewport->ZoomToRect(static_cast<float>(m_viewport_rect.left), static_cast<float>(m_viewport_rect.top), static_cast<float>(m_viewport_rect.right), static_cast<float>(m_viewport_rect.bottom), FALSE);
    }

    void content_updated(IDirectManipulationContent& content)
    {
        float transform[6] {};
        if (FAILED(content.GetContentTransform(transform, 6)))
            return;
        auto scale = transform[0];
        QPointF offset { transform[4], transform[5] };
        if (scale <= 0)
            return;
        m_content_is_transformed = scale != 1 || !offset.isNull();

        if (m_view && web_content_view_under_cursor() != m_view) {
            switch_to_gesture(Gesture::None);
            m_view = nullptr;
        }

        // The fingers do not stay exactly as far apart during a swipe.
        if (m_gesture != Gesture::Pinch && !(m_view && m_view->is_swiping())) {
            if (AK::abs(scale / m_scale - 1) > scale_change_that_starts_a_pinch)
                switch_to_gesture(Gesture::Pinch);
            else if (m_gesture == Gesture::None && offset != m_offset)
                switch_to_gesture(Gesture::Pan);
        }

        if (m_gesture == Gesture::Pan)
            pan_to(offset);
        else if (m_gesture == Gesture::Pinch && scale != m_scale)
            zoom_to(scale);
        m_offset = offset;
    }

    void interaction(DIRECTMANIPULATION_INTERACTION_TYPE interaction)
    {
        if (interaction == DIRECTMANIPULATION_INTERACTION_BEGIN) {
            auto refresh_rate = m_window.screen() ? m_window.screen()->refreshRate() : 60;
            m_update_timer.start(max(1, qRound(1000 / max<qreal>(refresh_rate, 1))));
        } else if (interaction == DIRECTMANIPULATION_INTERACTION_END) {
            m_update_timer.stop();
        }
    }

private:
    static constexpr float scale_change_that_starts_a_pinch = 1.0f / 128;

    enum class Gesture : u8 {
        None,
        Pan,
        Pinch,
    };

    static Vector<WindowTouchpadGestures*>& all()
    {
        static Vector<WindowTouchpadGestures*> s_all;
        return s_all;
    }

    explicit WindowTouchpadGestures(QWindow& window)
        : QObject(&window)
        , m_window(window)
    {
        all().append(this);
        window.installEventFilter(this);
        QCoreApplication::instance()->installNativeEventFilter(this);
        m_update_timer.setTimerType(Qt::PreciseTimer);
        connect(&m_update_timer, &QTimer::timeout, this, [this] {
            if (m_update_manager)
                m_update_manager->Update(nullptr);
        });
        if (window.handle())
            activate();
    }

    virtual ~WindowTouchpadGestures() override
    {
        m_view = nullptr;
        deactivate();
        if (auto* application = QCoreApplication::instance())
            application->removeNativeEventFilter(this);
        all().remove_first_matching([this](auto* gestures) { return gestures == this; });
    }

    virtual bool eventFilter(QObject* watched, QEvent* event) override
    {
        if (watched == &m_window && event->type() == QEvent::PlatformSurface) {
            switch (static_cast<QPlatformSurfaceEvent*>(event)->surfaceEventType()) {
            case QPlatformSurfaceEvent::SurfaceCreated:
                activate();
                break;
            case QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed:
                deactivate();
                break;
            }
        }
        return QObject::eventFilter(watched, event);
    }

    virtual bool nativeEventFilter(QByteArray const& event_type, void* message, qintptr* result) override
    {
        if (event_type != QByteArrayLiteral("windows_generic_MSG"))
            return false;
        auto const& msg = *static_cast<MSG const*>(message);
        if (msg.message != DM_POINTERHITTEST || !m_native_window || msg.hwnd != m_native_window)
            return false;

        auto pointer_id = GET_POINTERID_WPARAM(msg.wParam);
        POINTER_INPUT_TYPE pointer_type {};
        if (!GetPointerType(pointer_id, &pointer_type) || pointer_type != PT_TOUCHPAD)
            return false;
        auto* view = web_content_view_under_cursor();
        if (!view || !take_contact(pointer_id, *view))
            return false;
        if (result)
            *result = 0;
        return true;
    }

    WebContentView* web_content_view_under_cursor() const
    {
        auto* view = as_if<WebContentView>(QApplication::widgetAt(QCursor::pos()));
        if (!view || !view->isEnabled() || !IsWindowEnabled(m_native_window))
            return nullptr;
        auto* view_window = view->window();
        if (view_window->windowHandle() != &m_window)
            return nullptr;
        if (auto* popup = QApplication::activePopupWidget(); popup && popup != view_window)
            return nullptr;
        if (auto* modal = QApplication::activeModalWidget(); modal && modal != view_window)
            return nullptr;
        return view;
    }

    bool take_contact(UINT32 pointer_id, WebContentView& view)
    {
        if (!m_viewport)
            return false;
        if (RECT client_rect {}; GetClientRect(m_native_window, &client_rect) && !IsRectEmpty(&client_rect) && !EqualRect(&client_rect, &m_viewport_rect)) {
            if (SUCCEEDED(m_viewport->SetViewportRect(&client_rect)))
                m_viewport_rect = client_rect;
        }
        if (FAILED(m_viewport->SetContact(pointer_id)))
            return false;
        switch_to_gesture(Gesture::None);
        m_view = &view;
        return true;
    }

    void activate()
    {
        deactivate();
        auto native_window = reinterpret_cast<HWND>(m_window.winId());
        if (!native_window)
            return;

        ArmedScopeGuard deactivate_on_failure { [this] { deactivate(); } };
        m_native_window = native_window;
        if (FAILED(CoCreateInstance(__uuidof(DirectManipulationManager), nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&m_manager))))
            return;
        if (FAILED(m_manager->GetUpdateManager(IID_PPV_ARGS(&m_update_manager))))
            return;
        if (FAILED(m_manager->CreateViewport(nullptr, native_window, IID_PPV_ARGS(&m_viewport))))
            return;

        auto configuration = DIRECTMANIPULATION_CONFIGURATION_INTERACTION
            | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_X
            | DIRECTMANIPULATION_CONFIGURATION_TRANSLATION_Y
            | DIRECTMANIPULATION_CONFIGURATION_RAILS_X
            | DIRECTMANIPULATION_CONFIGURATION_RAILS_Y
            | DIRECTMANIPULATION_CONFIGURATION_SCALING;
        if (FAILED(m_viewport->ActivateConfiguration(configuration)))
            return;
        if (FAILED(m_viewport->SetViewportOptions(DIRECTMANIPULATION_VIEWPORT_OPTIONS_MANUALUPDATE)))
            return;

        m_event_handler = Microsoft::WRL::Make<ViewportEventHandler>(*this);
        if (!m_event_handler || FAILED(m_viewport->AddEventHandler(native_window, m_event_handler.Get(), &m_event_handler_cookie)))
            return;

        if (GetClientRect(native_window, &m_viewport_rect) && !IsRectEmpty(&m_viewport_rect))
            m_viewport->SetViewportRect(&m_viewport_rect);
        if (FAILED(m_manager->Activate(native_window)))
            return;
        if (FAILED(m_viewport->Enable()))
            return;
        if (FAILED(m_update_manager->Update(nullptr)))
            return;
        deactivate_on_failure.disarm();
    }

    void deactivate()
    {
        m_update_timer.stop();
        switch_to_gesture(Gesture::None);
        if (m_viewport) {
            m_viewport->Stop();
            m_viewport->Disable();
            if (m_event_handler_cookie != 0)
                m_viewport->RemoveEventHandler(m_event_handler_cookie);
            m_viewport->Abandon();
        }
        if (m_event_handler)
            m_event_handler->detach();
        if (m_manager && m_native_window)
            m_manager->Deactivate(m_native_window);

        m_event_handler_cookie = 0;
        m_event_handler = nullptr;
        m_viewport = nullptr;
        m_update_manager = nullptr;
        m_manager = nullptr;
        m_native_window = nullptr;
        m_viewport_rect = {};
        m_content_is_transformed = false;
        m_scale = 1;
        m_offset = {};
    }

    enum class FingersHaveLifted : u8 {
        No,
        Yes,
    };

    void switch_to_gesture(Gesture gesture, FingersHaveLifted fingers_have_lifted = FingersHaveLifted::No)
    {
        if (gesture == m_gesture)
            return;
        if (m_gesture_has_sent_events) {
            if (m_gesture == Gesture::Pan) {
                // The view takes the end of a scroll for a lift of the fingers, which is what makes a swipe navigate.
                if (m_view && fingers_have_lifted == FingersHaveLifted::No)
                    m_view->cancel_swipe();
                send_wheel_event(Qt::ScrollEnd, {});
            } else if (m_gesture == Gesture::Pinch)
                send_native_gesture_event(Qt::EndNativeGesture, 0);
        }
        m_gesture = gesture;
        m_gesture_has_sent_events = false;
        m_pan_origin = m_offset;
        m_pan_distance_sent = {};
    }

    void pan_to(QPointF offset)
    {
        auto distance = ((offset - m_pan_origin) / m_window.devicePixelRatio()).toPoint();
        auto delta = distance - m_pan_distance_sent;
        if (delta.isNull())
            return;
        m_pan_distance_sent = distance;
        send_wheel_event(m_gesture_has_sent_events ? Qt::ScrollUpdate : Qt::ScrollBegin, delta);
        m_gesture_has_sent_events = true;
    }

    void zoom_to(float scale)
    {
        if (!m_gesture_has_sent_events) {
            send_native_gesture_event(Qt::BeginNativeGesture, 0);
            m_gesture_has_sent_events = true;
        }
        send_native_gesture_event(Qt::ZoomNativeGesture, static_cast<qreal>(scale) / m_scale - 1);
        m_scale = scale;
    }

    void send_wheel_event(Qt::ScrollPhase phase, QPoint pixel_delta)
    {
        if (!m_view)
            return;
        QPointF global_position = QCursor::pos();
        QWheelEvent event { m_view->mapFromGlobal(global_position), global_position, pixel_delta, {}, QGuiApplication::mouseButtons(), QGuiApplication::queryKeyboardModifiers(), phase, false };
        event.setTimestamp(GetTickCount());
        QCoreApplication::sendEvent(m_view, &event);
    }

    void send_native_gesture_event(Qt::NativeGestureType type, qreal value)
    {
        if (!m_view)
            return;
        QPointF global_position = QCursor::pos();
        QNativeGestureEvent event { type, QPointingDevice::primaryPointingDevice(), 2, m_view->mapFromGlobal(global_position), m_view->window()->mapFromGlobal(global_position), global_position, value, {} };
        event.setModifiers(QGuiApplication::queryKeyboardModifiers());
        event.setTimestamp(GetTickCount());
        QCoreApplication::sendEvent(m_view, &event);
    }

    QWindow& m_window;
    HWND m_native_window { nullptr };
    ComPtr<IDirectManipulationManager> m_manager;
    ComPtr<IDirectManipulationUpdateManager> m_update_manager;
    ComPtr<IDirectManipulationViewport> m_viewport;
    ComPtr<ViewportEventHandler> m_event_handler;
    DWORD m_event_handler_cookie { 0 };
    RECT m_viewport_rect {};
    QTimer m_update_timer;

    QPointer<WebContentView> m_view;
    Gesture m_gesture { Gesture::None };
    bool m_gesture_has_sent_events { false };
    bool m_content_is_transformed { false };
    float m_scale { 1 };
    QPointF m_offset;
    QPointF m_pan_origin;
    QPoint m_pan_distance_sent;
};

HRESULT ViewportEventHandler::OnViewportStatusChanged(IDirectManipulationViewport*, DIRECTMANIPULATION_STATUS current, DIRECTMANIPULATION_STATUS previous)
{
    if (m_gestures)
        m_gestures->viewport_status_changed(current, previous);
    return S_OK;
}

HRESULT ViewportEventHandler::OnContentUpdated(IDirectManipulationViewport*, IDirectManipulationContent* content)
{
    if (m_gestures && content)
        m_gestures->content_updated(*content);
    return S_OK;
}

HRESULT ViewportEventHandler::OnInteraction(IDirectManipulationViewport2*, DIRECTMANIPULATION_INTERACTION_TYPE interaction)
{
    if (m_gestures)
        m_gestures->interaction(interaction);
    return S_OK;
}

}

void take_touchpad_gestures_in_window_of(WebContentView& view)
{
    if (auto* window = view.window()->windowHandle())
        WindowTouchpadGestures::watch(*window);
}

}
