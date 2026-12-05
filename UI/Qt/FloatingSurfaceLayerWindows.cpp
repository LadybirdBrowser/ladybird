/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/Math.h>
#include <AK/OwnPtr.h>
#include <AK/QuickSort.h>
#include <AK/TemporaryChange.h>
#include <AK/Time.h>
#include <UI/Qt/FloatingSurfaceLayer.h>

#include <QBackingStore>
#include <QChildEvent>
#include <QCoreApplication>
#include <QEvent>
#include <QImage>
#include <QPaintEvent>
#include <QPainter>
#include <QPainterPath>
#include <QPlatformSurfaceEvent>
#include <QTimer>
#include <QWinEventNotifier>

#include <AK/Windows.h>
#include <d3d11_4.h>
#include <dcomp.h>

#include <wrl/client.h>

namespace Ladybird {

using Microsoft::WRL::ComPtr;

struct FloatingSurfaceVisual;

static void post_layer_updates();

namespace {

// Each window has a tree that the Desktop Window Manager composes above the window's content, child windows included,
// and so above the page.
struct WindowTree {
    ComPtr<IDCompositionTarget> target;
    ComPtr<IDCompositionVisual> root;
    Vector<FloatingSurfaceVisual*> visuals;
};

struct CompositionDevices {
    AK_ALLOC_WITH_KMALLOC;

    ~CompositionDevices();

    ComPtr<ID3D11Device> d3d11_device;
    ComPtr<ID3D11DeviceContext> d3d11_context;
    ComPtr<IDCompositionDevice> composition_device;
    HashMap<HWND, WindowTree> window_trees;
    HANDLE device_removed_event { nullptr };
    DWORD device_removed_cookie { 0 };
    QWinEventNotifier* device_removed_notifier { nullptr };
};

CompositionDevices::~CompositionDevices()
{
    // The notifier is only made once the event is registered.
    if (device_removed_notifier) {
        if (ComPtr<ID3D11Device4> device; SUCCEEDED(d3d11_device.As(&device)))
            device->UnregisterDeviceRemoved(device_removed_cookie);
        delete device_removed_notifier;
    }
    if (device_removed_event)
        CloseHandle(device_removed_event);
}

OwnPtr<CompositionDevices> create_composition_devices()
{
    auto devices = make<CompositionDevices>();
    auto hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
        D3D11_SDK_VERSION, &devices->d3d11_device, nullptr, &devices->d3d11_context);
    if (FAILED(hr)) {
        dbgln("Unable to create a Direct3D device for the layers over the page: {}", Error::from_windows_error(hr));
        return nullptr;
    }
    ComPtr<IDXGIDevice> dxgi_device;
    hr = devices->d3d11_device.As(&dxgi_device);
    if (SUCCEEDED(hr))
        hr = DCompositionCreateDevice(dxgi_device.Get(), IID_PPV_ARGS(&devices->composition_device));
    if (FAILED(hr)) {
        dbgln("Unable to create a composition device for the layers over the page: {}", Error::from_windows_error(hr));
        return nullptr;
    }

    // The layers are made again on new devices once the GPU resets, which removes the devices.
    if (ComPtr<ID3D11Device4> device; SUCCEEDED(devices->d3d11_device.As(&device))) {
        devices->device_removed_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        if (devices->device_removed_event && SUCCEEDED(device->RegisterDeviceRemovedEvent(devices->device_removed_event, &devices->device_removed_cookie))) {
            devices->device_removed_notifier = new QWinEventNotifier(devices->device_removed_event);
            QObject::connect(devices->device_removed_notifier, &QWinEventNotifier::activated, post_layer_updates);
        }
    }
    return devices;
}

CompositionDevices* s_devices { nullptr };
bool s_devices_were_created { false };
// Without a GPU to draw them with, or once they fail too often, there are no layers.
bool s_layers_are_unavailable { false };
Vector<Function<void()>> s_callbacks_on_layers_unavailable;

CompositionDevices* composition_devices()
{
    if (!exchange(s_devices_were_created, true)) {
        s_devices = create_composition_devices().leak_ptr();
        s_layers_are_unavailable = !s_devices;
    }
    return s_devices;
}

bool were_composition_devices_lost(CompositionDevices const& devices)
{
    BOOL is_valid = TRUE;
    if (FAILED(devices.composition_device->CheckDeviceState(&is_valid)) || !is_valid)
        return true;
    return FAILED(devices.d3d11_device->GetDeviceRemovedReason());
}

WindowTree* existing_tree_of_window(HWND window)
{
    auto* devices = composition_devices();
    if (!devices)
        return nullptr;
    if (auto tree = devices->window_trees.find(window); tree != devices->window_trees.end())
        return &tree->value;
    return nullptr;
}

WindowTree* tree_of_window(HWND window)
{
    auto* devices = composition_devices();
    if (!devices)
        return nullptr;
    if (auto* tree = existing_tree_of_window(window))
        return tree;

    WindowTree tree;
    auto hr = devices->composition_device->CreateTargetForHwnd(window, TRUE, &tree.target);
    if (SUCCEEDED(hr))
        hr = devices->composition_device->CreateVisual(&tree.root);
    if (SUCCEEDED(hr))
        hr = tree.target->SetRoot(tree.root.Get());
    if (FAILED(hr)) {
        dbgln("Unable to create the composition tree of a window: {}", Error::from_windows_error(hr));
        return nullptr;
    }
    devices->window_trees.set(window, move(tree));
    return &devices->window_trees.find(window)->value;
}

}

struct FloatingSurfaceVisual {
    AK_ALLOC_WITH_KMALLOC;

    QPointer<QWidget> surface;
    ComPtr<IDCompositionVisual> visual;
    ComPtr<IDCompositionEffectGroup> effect_group;
    ComPtr<IDCompositionSurface> content;
    QSize content_size;
    QSize shown_size;
    HWND window { nullptr };

    bool attach(HWND);
    void detach();
};

// A widget's place in the stacking of its window, as the place of it and of each widget it lies in among their siblings.
// Qt stacks the children of a widget in the order of its list of children, and raising one moves it to the end.
static Vector<int> stacking_position(QWidget const& widget)
{
    Vector<int> position;
    for (auto const* ancestor = &widget; ancestor && !ancestor->isWindow(); ancestor = ancestor->parentWidget())
        position.prepend(ancestor->parentWidget()->children().indexOf(ancestor));
    return position;
}

static bool stacks_below(Vector<int> const& a_position, Vector<int> const& b_position)
{
    for (size_t i = 0; i < min(a_position.size(), b_position.size()); ++i) {
        if (a_position[i] != b_position[i])
            return a_position[i] < b_position[i];
    }
    return a_position.size() < b_position.size();
}

// The visuals of a window stack in the order that their surfaces stack in.
static void restack(WindowTree& tree)
{
    struct PlacedVisual {
        Vector<int> position;
        FloatingSurfaceVisual* visual;
    };
    Vector<PlacedVisual> placed_visuals;
    // A visual whose surface is gone has no place, so it stacks below the others.
    for (auto* visual : tree.visuals)
        placed_visuals.append({ visual->surface ? stacking_position(*visual->surface) : Vector<int> {}, visual });
    quick_sort(placed_visuals, [](auto const& a, auto const& b) { return stacks_below(a.position, b.position); });
    for (size_t i = 0; i < placed_visuals.size(); ++i)
        tree.visuals[i] = placed_visuals[i].visual;

    tree.root->RemoveAllVisuals();
    // A visual added above no visual in particular goes below all of its siblings, so the topmost is added first.
    for (size_t i = tree.visuals.size(); i > 0; --i)
        tree.root->AddVisual(tree.visuals[i - 1]->visual.Get(), TRUE, nullptr);
}

bool FloatingSurfaceVisual::attach(HWND new_window)
{
    if (window == new_window)
        return true;
    detach();
    auto* tree = tree_of_window(new_window);
    if (!tree)
        return false;
    window = new_window;
    tree->visuals.append(this);
    restack(*tree);
    return true;
}

void FloatingSurfaceVisual::detach()
{
    if (!window)
        return;
    if (auto* tree = existing_tree_of_window(window)) {
        tree->root->RemoveVisual(visual.Get());
        tree->visuals.remove_first_matching([this](auto* other) { return other == this; });
        // A window's layers all go before the window does, so the last of them takes the window's tree with it.
        if (tree->visuals.is_empty())
            composition_devices()->window_trees.remove(window);
    }
    window = nullptr;
}

// A window that is going away takes its tree with it, and its visuals show again in whichever window their surfaces
// are in next.
static void forget_window(HWND window)
{
    auto* tree = existing_tree_of_window(window);
    if (!tree)
        return;
    for (auto* visual : tree->visuals)
        visual->window = nullptr;
    tree->root->RemoveAllVisuals();
    composition_devices()->window_trees.remove(window);
}

// Qt paints a widget into the backing store of its window, and render() and grab() paint it into another device. Either
// way, the widget is redirected to that device while it paints.
static bool is_painting_into_window(QWidget const& widget)
{
    struct RedirectionOfWidget : QWidget {
        static QPaintDevice* device(QWidget const& widget) { return (widget.*(&RedirectionOfWidget::redirected))(nullptr); }
    };
    auto* backing_store = widget.window()->backingStore();
    return backing_store && !backing_store->size().isEmpty() && RedirectionOfWidget::device(widget) == backing_store->paintDevice();
}

static constexpr char const* layer_property = "_ladybird_floating_surface_layer";

// The layers that have visuals, or wait for new ones while they are made again.
static Vector<FloatingSurfaceLayer*> s_layers;
static bool s_layers_need_commit { false };

// A failure to show the layers makes them all again on new devices, as most failures come of losing the GPU. Attempts
// after the first wait a while for the GPU to be ready, and after a few in a row, the layers are given up.
static bool s_layers_need_recovery { false };
static bool s_recovery_is_waiting { false };
static int s_recovery_attempts { 0 };
static Optional<MonotonicTime> s_last_recovery;
static constexpr int max_recovery_attempts = 5;
static constexpr int recovery_retry_delay_ms = 1000;

static void end_recovery_wait()
{
    s_recovery_is_waiting = false;
    post_layer_updates();
}

// What changes outside of a layer's update is shown in the same commit as the next update of the layers.
static void commit_with_layer_updates()
{
    s_layers_need_commit = true;
    post_layer_updates();
}

FloatingSurfaceLayer::FloatingSurfaceLayer(QWidget& surface, QWidget* shadow, qreal corner_radius)
    : QObject(&surface)
    , m_surface(&surface)
    , m_shadow(shadow)
{
    if (!are_available())
        return;
    set_corner_radius(corner_radius);
    m_visual = new FloatingSurfaceVisual;
    m_visual->surface = &surface;
    s_layers.append(this);

    surface.setProperty(layer_property, QVariant::fromValue<QObject*>(this));
    watch(surface);
    if (shadow) {
        shadow->setProperty(layer_property, QVariant::fromValue<QObject*>(this));
        watch(*shadow);
    }
    watch_ancestors();
    if (!s_layers_need_recovery && !create_visual())
        schedule_recovery();
    schedule_update();
}

FloatingSurfaceLayer::FloatingSurfaceLayer(QWidget& surface, QColor fill_color)
    : QObject(&surface)
    , m_surface(&surface)
    , m_fill_color(fill_color)
{
    if (!are_available())
        return;
    m_visual = new FloatingSurfaceVisual;
    m_visual->surface = &surface;
    s_layers.append(this);

    surface.setProperty(layer_property, QVariant::fromValue<QObject*>(this));
    surface.installEventFilter(this);
    watch_ancestors();
    if (!s_layers_need_recovery && !create_visual())
        schedule_recovery();
    schedule_update();
}

bool FloatingSurfaceLayer::create_visual()
{
    auto* devices = composition_devices();
    if (!devices)
        return false;
    auto hr = devices->composition_device->CreateVisual(&m_visual->visual);
    if (SUCCEEDED(hr))
        hr = devices->composition_device->CreateEffectGroup(&m_visual->effect_group);
    if (SUCCEEDED(hr))
        hr = m_visual->visual->SetEffect(m_visual->effect_group.Get());
    // A color is stretched from a single pixel over the surface, so its edges stay sharp.
    if (SUCCEEDED(hr) && m_fill_color.has_value())
        hr = m_visual->visual->SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR);
    if (SUCCEEDED(hr) && m_fill_color.has_value())
        hr = m_visual->visual->SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD);
    if (FAILED(hr)) {
        dbgln("Unable to create the visual of a surface over the page: {}", Error::from_windows_error(hr));
        m_visual->visual = nullptr;
        m_visual->effect_group = nullptr;
        return false;
    }
    return true;
}

bool FloatingSurfaceLayer::are_available()
{
    // The devices are made on first use.
    composition_devices();
    return !s_layers_are_unavailable;
}

void FloatingSurfaceLayer::on_unavailable(Function<void()> callback)
{
    s_callbacks_on_layers_unavailable.append(move(callback));
}

void FloatingSurfaceLayer::schedule_recovery()
{
    if (s_layers_need_recovery || s_layers_are_unavailable)
        return;
    if (s_recovery_attempts >= max_recovery_attempts) {
        give_up_layers();
        return;
    }
    s_layers_need_recovery = true;
    if (s_recovery_attempts == 0) {
        post_layer_updates();
        return;
    }
    s_recovery_is_waiting = true;
    QTimer::singleShot(recovery_retry_delay_ms, end_recovery_wait);
}

// Everything made on the devices goes with them, so the layers are made again on new devices, and drawn anew.
void FloatingSurfaceLayer::recover_layers()
{
    s_layers_need_recovery = false;
    s_recovery_attempts++;
    s_last_recovery = MonotonicTime::now();
    for (auto* layer : s_layers) {
        auto& visual = *layer->m_visual;
        visual.window = nullptr;
        visual.content = nullptr;
        visual.content_size = {};
        visual.shown_size = {};
        visual.visual = nullptr;
        visual.effect_group = nullptr;
    }
    delete exchange(s_devices, nullptr);
    s_devices = create_composition_devices().leak_ptr();
    auto made_again = s_devices != nullptr;
    for (auto* layer : s_layers) {
        if (made_again)
            made_again = layer->create_visual();
    }
    if (!made_again) {
        schedule_recovery();
        return;
    }
    for (auto* layer : s_layers)
        layer->schedule_redraw();
}

void FloatingSurfaceLayer::give_up_layers()
{
    dbgln("Unable to show the surfaces over the page in layers, so they paint into their windows");
    s_layers_are_unavailable = true;
    for (auto* layer : Vector { s_layers })
        layer->forget_visual();
    // The windows' trees go with the devices, so nothing that was shown in them stays over the windows.
    delete exchange(s_devices, nullptr);
    for (auto& callback : s_callbacks_on_layers_unavailable)
        callback();
    s_layers_need_recovery = false;
    s_recovery_attempts = 0;
}

// A layer with no visual lets its surface paint into the window, as any other widget.
void FloatingSurfaceLayer::forget_visual()
{
    s_layers.remove_first_matching([this](auto* layer) { return layer == this; });
    m_visual->detach();
    delete exchange(m_visual, nullptr);
    for (auto* widget : { m_surface.data(), m_shadow.data() }) {
        if (!widget)
            continue;
        widget->setProperty(layer_property, {});
        widget->update();
    }
}

FloatingSurfaceLayer::~FloatingSurfaceLayer()
{
    for (auto* widget : { m_surface.data(), m_shadow.data() }) {
        if (widget)
            widget->setProperty(layer_property, {});
    }
    if (!m_visual)
        return;
    s_layers.remove_first_matching([this](auto* layer) { return layer == this; });
    m_visual->detach();
    commit_with_layer_updates();
    delete m_visual;
}

// Everything the surface and its shadow paint, down to their last child, is in the layer. A window that lies in them,
// such as a menu, paints into a backing store of its own.
void FloatingSurfaceLayer::watch(QWidget& widget)
{
    if (widget.isWindow())
        return;
    widget.installEventFilter(this);
    for (auto* child : widget.findChildren<QWidget*>(Qt::FindDirectChildrenOnly))
        watch(*child);
}

// The layer moves in the window when any widget the surface lies in moves.
void FloatingSurfaceLayer::watch_ancestors()
{
    for (auto* widget = m_surface->parentWidget(); widget; widget = widget->isWindow() ? nullptr : widget->parentWidget())
        widget->installEventFilter(this);
}

// Whether a widget is the surface or its shadow, or lies in either.
bool FloatingSurfaceLayer::is_shown_in_layer(QObject const& object) const
{
    if (m_fill_color.has_value())
        return &object == m_surface;
    for (auto const* ancestor = &object; ancestor; ancestor = ancestor->parent()) {
        if (ancestor == m_surface || ancestor == m_shadow)
            return true;
        if (auto const* widget = qobject_cast<QWidget const*>(ancestor); widget && widget->isWindow())
            return false;
    }
    return false;
}

bool FloatingSurfaceLayer::eventFilter(QObject* watched, QEvent* event)
{
    auto shown_in_layer = is_shown_in_layer(*watched);
    // What lies in the layer moves with the surface, and shows its changes by painting.
    auto moves_layer = !shown_in_layer || watched == m_surface || watched == m_shadow;

    switch (event->type()) {
    case QEvent::Paint:
        if (!m_visual || !shown_in_layer || !is_painting_into_window(static_cast<QWidget const&>(*watched)))
            break;
        if (m_fill_color.has_value())
            return true;
        // What Qt would paint of the surface lies under the page, so it is only painted into the layer.
        add_damage(static_cast<QWidget const&>(*watched), static_cast<QPaintEvent*>(event)->region());
        return true;
    case QEvent::ChildAdded:
        if (!shown_in_layer || m_fill_color.has_value())
            break;
        if (auto* child = qobject_cast<QWidget*>(static_cast<QChildEvent*>(event)->child()))
            watch(*child);
        break;
    case QEvent::ParentChange:
        // Only the widget whose parent changed hears of it, which may be the surface or any widget it lies in.
        if (!shown_in_layer || watched == m_surface)
            watch_ancestors();
        if (moves_layer)
            schedule_redraw();
        break;
    // A layout can move, hide and show a widget again before it settles, which Qt shows only once it has, so the layer
    // follows the surface once it has as well.
    case QEvent::Move:
        if (moves_layer)
            schedule_update();
        break;
    case QEvent::Resize:
        if (watched == m_surface)
            update_mask();
        [[fallthrough]];
    case QEvent::Show:
    case QEvent::Hide:
    case QEvent::DevicePixelRatioChange:
        if (moves_layer)
            schedule_redraw();
        break;
    // A widget that is raised or lowered may change how the surfaces in its window stack.
    case QEvent::ZOrderChange:
        if (!moves_layer || !m_visual || !m_visual->window)
            break;
        if (auto* tree = existing_tree_of_window(m_visual->window)) {
            restack(*tree);
            commit_with_layer_updates();
        }
        break;
    case QEvent::PlatformSurface: {
        auto* widget = static_cast<QWidget*>(watched);
        if (widget->isWindow() && widget->internalWinId() != 0
            && static_cast<QPlatformSurfaceEvent*>(event)->surfaceEventType() == QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed)
            forget_window(reinterpret_cast<HWND>(widget->internalWinId()));
        break;
    }
    default:
        break;
    }
    return false;
}

// The layer is drawn anew where its widgets have changed what they paint, and all of it once it changes size or shows
// again.
void FloatingSurfaceLayer::schedule_redraw()
{
    m_needs_redraw = true;
    m_damage = {};
    schedule_update();
}

void FloatingSurfaceLayer::add_damage(QWidget const& widget, QRegion const& region)
{
    if (!m_needs_redraw) {
        auto* window = widget.window();
        m_damage += region.translated(widget.mapTo(window, QPoint {}) - extent().mapTo(window, QPoint {}));
    }
    schedule_update();
}

struct UpdateAlongsideLayers {
    QPointer<QWidget> widget;
    Function<void(LayerUpdateStage)> callback;
};

static Vector<QPointer<FloatingSurfaceLayer>> s_layers_to_update;
static Vector<UpdateAlongsideLayers> s_updates_alongside_layers;
static bool s_layer_updates_are_posted { false };

namespace {

class LayerUpdates final : public QObject {
public:
    virtual bool event(QEvent* event) override
    {
        if (event->type() != QEvent::User)
            return QObject::event(event);
        FloatingSurfaceLayer::update_scheduled_layers();
        return true;
    }
};

}

// Layers are updated after the events of the moment that changed them, as Qt paints windows.
static void post_layer_updates()
{
    if (exchange(s_layer_updates_are_posted, true))
        return;
    static auto* layer_updates = new LayerUpdates;
    QCoreApplication::postEvent(layer_updates, new QEvent(QEvent::User), Qt::LowEventPriority);
}

void FloatingSurfaceLayer::schedule_update()
{
    if (exchange(m_update_is_scheduled, true))
        return;
    s_layers_to_update.append(this);
    post_layer_updates();
}

void FloatingSurfaceLayer::schedule_alongside_layer_updates(QWidget& widget, Function<void(LayerUpdateStage)> callback)
{
    for (auto& update : s_updates_alongside_layers) {
        if (update.widget == &widget) {
            update.callback = move(callback);
            return;
        }
    }
    s_updates_alongside_layers.append({ &widget, move(callback) });
    post_layer_updates();
}

// The layers show what changed at the same time as their windows do, so the windows paint what changed in them first,
// which may change what the layers show as well. All the layers then change in one commit, so that the Desktop Window
// Manager shows them changed all at once.
void FloatingSurfaceLayer::update_scheduled_layers()
{
    s_layer_updates_are_posted = false;
    if (s_devices && !s_layers_need_recovery && were_composition_devices_lost(*s_devices))
        schedule_recovery();
    if (s_layers_need_recovery && !s_recovery_is_waiting)
        recover_layers();
    for (auto const& layer : Vector { s_layers_to_update }) {
        if (layer && layer->m_surface)
            QCoreApplication::sendPostedEvents(layer->m_surface->window(), QEvent::UpdateRequest);
    }
    for (auto const& update : s_updates_alongside_layers) {
        if (update.widget)
            QCoreApplication::sendPostedEvents(update.widget->window(), QEvent::UpdateRequest);
    }

    auto updates_alongside_layers = exchange(s_updates_alongside_layers, {});
    for (auto& update : updates_alongside_layers) {
        if (update.widget)
            update.callback(LayerUpdateStage::BeforeLayers);
    }
    auto layers_to_update = exchange(s_layers_to_update, {});
    for (auto const& layer : layers_to_update) {
        if (!layer)
            continue;
        layer->m_update_is_scheduled = false;
        layer->update();
    }
    auto* devices = composition_devices();
    if (devices && (!layers_to_update.is_empty() || s_layers_need_commit) && FAILED(devices->composition_device->Commit()))
        schedule_recovery();
    s_layers_need_commit = false;
    // The layers have all been shown, a while after they were last made again, so a later failure starts the attempts
    // over. Devices that are lost again soon after are made again only after a wait, and only a few times.
    auto recovered_recently = s_last_recovery.has_value() && MonotonicTime::now() - s_last_recovery.value() < AK::Duration::from_milliseconds(recovery_retry_delay_ms);
    if (!s_layers_need_recovery && !recovered_recently)
        s_recovery_attempts = 0;
    for (auto& update : updates_alongside_layers) {
        if (update.widget)
            update.callback(LayerUpdateStage::AfterLayers);
    }
}

FloatingSurfaceLayer* FloatingSurfaceLayer::of(QWidget& widget)
{
    return static_cast<FloatingSurfaceLayer*>(widget.property(layer_property).value<QObject*>());
}

void FloatingSurfaceLayer::set_shadow(QWidget* shadow)
{
    if (m_shadow == shadow)
        return;
    if (m_shadow)
        m_shadow->setProperty(layer_property, {});
    m_shadow = shadow;
    if (shadow && m_visual) {
        shadow->setProperty(layer_property, QVariant::fromValue<QObject*>(this));
        watch(*shadow);
    }
    schedule_redraw();
}

void FloatingSurfaceLayer::set_corner_radius(qreal corner_radius)
{
    if (m_corner_radius == corner_radius)
        return;
    m_corner_radius = corner_radius;
    if (corner_radius > 0)
        update_mask();
    else if (m_surface)
        m_surface->clearMask();
}

// Qt gives a widget only the input over the part of it that its mask covers. The mask does not show, as the layer draws
// the surface without it.
void FloatingSurfaceLayer::update_mask()
{
    if (!m_surface || m_corner_radius <= 0)
        return;
    QPainterPath path;
    path.addRoundedRect(QRectF { m_surface->rect() }, m_corner_radius, m_corner_radius);
    m_surface->setMask(QRegion { path.toFillPolygon().toPolygon() });
}

void FloatingSurfaceLayer::set_opacity(qreal opacity)
{
    if (m_opacity == opacity)
        return;
    m_opacity = opacity;
    schedule_update();
}

// The layer covers the shadow while it shows, as the surface lies within it.
QWidget& FloatingSurfaceLayer::extent() const
{
    if (m_shadow && m_shadow->isVisible() && m_shadow->parentWidget() == m_surface->parentWidget())
        return *m_shadow;
    return *m_surface;
}

bool FloatingSurfaceLayer::draw(QRect pixels_to_draw, QPoint origin, qreal device_pixel_ratio)
{
    auto pixel_size = m_visual->content_size;
    if (m_image.size() != pixel_size || m_image.devicePixelRatio() != device_pixel_ratio) {
        m_image = QImage { pixel_size, QImage::Format_ARGB32_Premultiplied };
        m_image.setDevicePixelRatio(device_pixel_ratio);
    }
    if (m_image.isNull())
        return false;

    // The whole logical pixels that cover the pixels to draw are drawn again, and only the pixels to draw are uploaded.
    auto area_to_draw = QRectF { QPointF { pixels_to_draw.topLeft() } / device_pixel_ratio, QSizeF { pixels_to_draw.size() } / device_pixel_ratio }.toAlignedRect();
    {
        QPainter painter { &m_image };
        painter.setCompositionMode(QPainter::CompositionMode_Source);
        painter.fillRect(area_to_draw, Qt::transparent);
    }
    {
        TemporaryChange rendering { m_is_rendering, true };
        // A widget renders the part of itself that is asked for where the target offset says that part goes.
        // Rendering through a painter of our own would draw any child that has a graphics effect at twice its offset.
        auto draw_widget = [&](QWidget& widget) {
            auto widget_origin = widget.mapTo(widget.window(), QPoint {}) - origin;
            auto part = area_to_draw.translated(-widget_origin) & widget.rect();
            if (!part.isEmpty())
                widget.render(&m_image, widget_origin + part.topLeft(), part, QWidget::DrawChildren | QWidget::IgnoreMask);
        };
        if (auto& extent = this->extent(); &extent != m_surface.data())
            draw_widget(extent);
        draw_widget(*m_surface);
    }

    ComPtr<ID3D11Texture2D> texture;
    POINT offset {};
    RECT rect { pixels_to_draw.left(), pixels_to_draw.top(), pixels_to_draw.right() + 1, pixels_to_draw.bottom() + 1 };
    if (auto hr = m_visual->content->BeginDraw(&rect, IID_PPV_ARGS(&texture), &offset); FAILED(hr)) {
        dbgln("Unable to draw into the surface of a layer over the page: {}", Error::from_windows_error(hr));
        return false;
    }
    D3D11_BOX box {
        .left = static_cast<UINT>(offset.x),
        .top = static_cast<UINT>(offset.y),
        .front = 0,
        .right = static_cast<UINT>(offset.x + pixels_to_draw.width()),
        .bottom = static_cast<UINT>(offset.y + pixels_to_draw.height()),
        .back = 1,
    };
    auto const* pixels = m_image.constScanLine(pixels_to_draw.y()) + (pixels_to_draw.x() * sizeof(u32));
    auto* devices = composition_devices();
    devices->d3d11_context->UpdateSubresource(texture.Get(), 0, &box, pixels, static_cast<UINT>(m_image.bytesPerLine()), 0);
    if (auto hr = m_visual->content->EndDraw(); FAILED(hr)) {
        dbgln("Unable to draw into the surface of a layer over the page: {}", Error::from_windows_error(hr));
        return false;
    }
    return true;
}

// The color is a single pixel, stretched over the surface.
bool FloatingSurfaceLayer::fill(QRect pixels)
{
    if (!m_visual->content) {
        auto* devices = composition_devices();
        auto hr = devices->composition_device->CreateSurface(1, 1, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED, &m_visual->content);
        ComPtr<ID3D11Texture2D> texture;
        POINT offset {};
        RECT rect { 0, 0, 1, 1 };
        if (SUCCEEDED(hr))
            hr = m_visual->content->BeginDraw(&rect, IID_PPV_ARGS(&texture), &offset);
        if (FAILED(hr)) {
            dbgln("Unable to fill the surface of a layer over the page: {}", Error::from_windows_error(hr));
            m_visual->content = nullptr;
            return false;
        }
        D3D11_BOX box {
            .left = static_cast<UINT>(offset.x),
            .top = static_cast<UINT>(offset.y),
            .front = 0,
            .right = static_cast<UINT>(offset.x + 1),
            .bottom = static_cast<UINT>(offset.y + 1),
            .back = 1,
        };
        auto pixel = static_cast<u32>(qPremultiply(m_fill_color->rgba()));
        devices->d3d11_context->UpdateSubresource(texture.Get(), 0, &box, &pixel, sizeof(pixel), 0);
        if (hr = m_visual->content->EndDraw(); FAILED(hr)) {
            dbgln("Unable to fill the surface of a layer over the page: {}", Error::from_windows_error(hr));
            m_visual->content = nullptr;
            return false;
        }
        m_visual->visual->SetContent(m_visual->content.Get());
    }
    D2D_MATRIX_3X2_F transform {};
    transform._11 = static_cast<float>(pixels.width());
    transform._22 = static_cast<float>(pixels.height());
    transform._31 = static_cast<float>(pixels.x());
    transform._32 = static_cast<float>(pixels.y());
    m_visual->visual->SetTransform(transform);
    return true;
}

void FloatingSurfaceLayer::update()
{
    auto* devices = composition_devices();
    if (!m_visual || !m_visual->visual || !devices || m_is_rendering)
        return;

    if (!m_surface || !m_surface->isVisible()) {
        m_visual->detach();
        return;
    }

    auto* window = m_surface->window();
    auto device_pixel_ratio = window->devicePixelRatioF();
    auto& extent = this->extent();
    auto origin = extent.mapTo(window, QPoint { 0, 0 });
    auto pixel_size = QSize { static_cast<int>(AK::ceil(extent.width() * device_pixel_ratio)), static_cast<int>(AK::ceil(extent.height() * device_pixel_ratio)) };
    if (pixel_size.isEmpty()) {
        m_visual->detach();
        return;
    }

    if (m_fill_color.has_value()) {
        auto device_origin = QPoint { static_cast<int>(AK::round(origin.x() * device_pixel_ratio)), static_cast<int>(AK::round(origin.y() * device_pixel_ratio)) };
        if (!fill(QRect { device_origin, pixel_size })) {
            schedule_recovery();
            return;
        }
        m_visual->effect_group->SetOpacity(static_cast<float>(m_opacity));
        if (!m_visual->attach(reinterpret_cast<HWND>(window->winId())))
            schedule_recovery();
        return;
    }

    // The content of a layer whose surface changes size as it animates is kept while the surface fits in it, so that
    // the layer does not take new memory at each step. It is clipped to the surface's size, and replaced once it is too
    // small or much too large.
    static constexpr int content_size_step = 128;
    auto content_size = QSize { round_up_to_power_of_two(pixel_size.width(), content_size_step), round_up_to_power_of_two(pixel_size.height(), content_size_step) };
    auto content_fits = m_visual->content && pixel_size.width() <= m_visual->content_size.width() && pixel_size.height() <= m_visual->content_size.height()
        && content_size.width() * content_size.height() * 4 >= m_visual->content_size.width() * m_visual->content_size.height();
    auto needs_new_content = !content_fits;
    auto changes_size = needs_new_content || m_visual->shown_size != pixel_size;
    auto shown_pixels = QRect { {}, pixel_size };
    auto pixels_to_draw = shown_pixels;
    if (!m_needs_redraw && !changes_size) {
        QRectF damage { m_damage.boundingRect() };
        pixels_to_draw = QRectF { damage.topLeft() * device_pixel_ratio, damage.size() * device_pixel_ratio }.toAlignedRect() & shown_pixels;
    }
    m_needs_redraw = false;
    m_damage = {};

    if (needs_new_content) {
        m_visual->content = nullptr;
        auto hr = devices->composition_device->CreateSurface(content_size.width(), content_size.height(), DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED, &m_visual->content);
        if (FAILED(hr)) {
            dbgln("Unable to create the surface of a layer over the page: {}", Error::from_windows_error(hr));
            m_visual->detach();
            schedule_recovery();
            return;
        }
        m_visual->content_size = content_size;
        m_visual->visual->SetContent(m_visual->content.Get());
        // The first drawing into a surface has to cover all of it.
        pixels_to_draw = QRect { {}, content_size };
    }
    if (changes_size) {
        m_visual->shown_size = pixel_size;
        m_visual->visual->SetClip(D2D_RECT_F { 0, 0, static_cast<float>(pixel_size.width()), static_cast<float>(pixel_size.height()) });
    }

    if (!pixels_to_draw.isEmpty() && !draw(pixels_to_draw, origin, device_pixel_ratio)) {
        // The surface may never have been drawn into in full, so the next update starts over with a new one.
        m_visual->content = nullptr;
        schedule_recovery();
        return;
    }

    m_visual->effect_group->SetOpacity(static_cast<float>(m_opacity));
    m_visual->visual->SetOffsetX(static_cast<float>(AK::round(origin.x() * device_pixel_ratio)));
    m_visual->visual->SetOffsetY(static_cast<float>(AK::round(origin.y() * device_pixel_ratio)));

    if (!m_visual->attach(reinterpret_cast<HWND>(window->winId())))
        schedule_recovery();
}

}
