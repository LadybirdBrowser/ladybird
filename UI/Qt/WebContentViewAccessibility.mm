/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "WebContentViewAccessibility.h"
#include "WebContentView.h"

#include <AK/WeakPtr.h>
#include <LibWebView/AccessibilityTreeManager.h>
#include <LibWebView/StringConversionsMacOS.h>
#include <UI/Qt/MacWindow.h>

#import <AppKit/AppKit.h>
#import <objc/message.h>
#import <objc/runtime.h>

#import "LadybirdAccessibilityElement.h"
#import "LadybirdAccessibilityViewProtocol.h"

#import <QAccessibleInterface>
#import <QAccessibleWidget>
#import <QPointer>
#import <QWidget>

using namespace Qt::StringLiterals;

// ARC is enabled via CMake compile options

extern "C" void NSAccessibilityHandleFocusChanged();

@interface WebContentAccessibilityView : NSView <LadybirdAccessibilityView>

@property (nonatomic, readonly) WebView::AccessibilityTreeManager* manager;
@property (nonatomic, strong) NSMutableDictionary<NSNumber*, LadybirdAccessibilityElement*>* elements;

- (void)detach;

@end

@implementation WebContentAccessibilityView
{
    // Weak, since AppKit can keep the overlay and its elements longer than the view and its tree.
    WeakPtr<WebView::AccessibilityTreeManager> _manager;
    QPointer<Ladybird::WebContentView> _webContentView;
}

- (instancetype)initWithFrame:(NSRect)frame
                      manager:(WebView::AccessibilityTreeManager*)manager
               webContentView:(Ladybird::WebContentView*)webContentView
{
    self = [super initWithFrame:frame];
    if (self) {
        _manager = manager;
        _webContentView = webContentView;
        _elements = [NSMutableDictionary dictionary];
        self.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    }
    return self;
}

- (void)dealloc
{
    [self detach];
}

// The elements this overlay vended hold raw pointers into the view's accessibility tree, and an assistive technology
// can hold them longer than the overlay, the view, and the tree. So once the overlay goes away, or its view does, they
// are all invalidated, and the overlay itself reaches into neither the view nor the tree again.
- (void)detach
{
    for (LadybirdAccessibilityElement* element in _elements.allValues)
        [element invalidate];
    [_elements removeAllObjects];
    _manager = nullptr;
    _webContentView = nullptr;
}

- (WebView::AccessibilityTreeManager*)manager
{
    return _manager.ptr();
}

- (NSView*)hitTest:(NSPoint)point
{
    return nil;
}

- (BOOL)acceptsFirstResponder
{
    return NO;
}

- (BOOL)isFlipped
{
    return YES;
}

// LadybirdAccessibilityView protocol

- (id)accessibilityElementForNodeID:(int64_t)nodeID
{
    NSNumber* key = @(nodeID);
    LadybirdAccessibilityElement* existing = _elements[key];
    if (existing)
        return existing;

    if (!_manager)
        return nil;
    auto const* data = _manager->node(nodeID);
    if (!data)
        return nil;

    auto* element = [[LadybirdAccessibilityElement alloc] initWithNodeID:nodeID
                                                                 manager:_manager
                                                                    view:self];
    _elements[key] = element;
    return element;
}

- (NSRect)accessibilityScreenRectForViewRect:(NSRect)viewRect
{
    // The bounds from WebContent are in CSS pixels, and the view shows the page at its zoom level: WebContent folds
    // zoom into its device scale, the way Gecko does (nsPresContext::SetFullZoom() refreshes the app-units-per-device-
    // pixel ratio that LocalAccessible::Bounds() converts with), so a CSS pixel is zoom_level() points. No device-
    // pixel-ratio scaling on top of that — convertRect works in points. (Blink and WebKit zoom in layout instead, so
    // their AX bounds come out zoomed already.)
    if (!_webContentView)
        return NSZeroRect;
    auto zoom = _webContentView->zoom_level();
    NSRect zoomed_rect = NSMakeRect(viewRect.origin.x * zoom, viewRect.origin.y * zoom, viewRect.size.width * zoom, viewRect.size.height * zoom);
    NSRect window_rect = [self convertRect:zoomed_rect toView:nil];
    return [self.window convertRectToScreen:window_rect];
}

- (NSRect)accessibilityViewRectForScreenPoint:(NSPoint)screenPoint
{
    // The inverse: a screen point to CSS pixels, so points divided by the zoom level.
    if (!_webContentView)
        return NSZeroRect;
    NSRect screen_rect = NSMakeRect(screenPoint.x, screenPoint.y, 0, 0);
    NSRect window_rect = [self.window convertRectFromScreen:screen_rect];
    NSPoint view_point = [self convertPoint:window_rect.origin fromView:nil];
    auto zoom = _webContentView->zoom_level();
    return NSMakeRect(view_point.x / zoom, view_point.y / zoom, 0, 0);
}

- (void)performAccessibilityAction:(NSString*)action forNodeID:(int64_t)nodeID
{
    [self performAccessibilityAction:action forNodeID:nodeID value:WebView::AccessibilityActionValue {}];
}

- (void)performAccessibilityAction:(NSString*)action forNodeID:(int64_t)nodeID value:(WebView::AccessibilityActionValue)value
{
    // An assistive technology that moves the focus into the page moves the keyboard focus there too, as a click does.
    // Otherwise, keys would go to the location editor, for example, while VoiceOver reports a text field in the page as
    // focused. VoiceOver also sets the focus on what its cursor moves to when the keyboard focus follows that cursor,
    // the AXWebArea first as the cursor enters the page. Leave the focus alone if the view or a child of it, such as
    // the crash overlay's buttons, already has it.
    if (!_webContentView)
        return;
    auto& view = *_webContentView;
    auto* focus_widget = view.window()->focusWidget();
    auto focus_is_in_view = focus_widget && (focus_widget == &view || view.isAncestorOf(focus_widget));
    if (([action isEqualToString:@"focus"] || !value.has<Empty>()) && view.isVisible() && !focus_is_in_view) {
        Ladybird::make_appkit_window_first_responder(view);
        view.setFocus(Qt::OtherFocusReason);
    }

    auto action_string = MUST(String::from_utf8(StringView { [action UTF8String], strlen([action UTF8String]) }));
    if (_webContentView)
        _webContentView->perform_accessibility_action(nodeID, AK::move(action_string), AK::move(value));
}

- (NSURL*)accessibilityPageURL
{
    if (!_webContentView)
        return nil;
    auto const& url = _webContentView->url();
    if (url.scheme().is_empty())
        return nil;
    auto serialized = url.serialize();
    auto* ns_string = [[NSString alloc] initWithBytes:serialized.bytes().data()
                                               length:serialized.bytes().size()
                                             encoding:NSUTF8StringEncoding];
    if (ns_string == nil)
        return nil;
    return [NSURL URLWithString:ns_string];
}

// NSAccessibility: scroll area containing the web content root

- (BOOL)isAccessibilityElement
{
    return YES;
}

- (NSAccessibilityRole)accessibilityRole
{
    return NSAccessibilityScrollAreaRole;
}

- (NSArray*)accessibilityChildren
{
    if (!_manager || _manager->is_empty())
        return @[];

    auto const* root = _manager->root();
    if (!root)
        return @[];

    id root_element = [self accessibilityElementForNodeID:root->id];
    if (!root_element)
        return @[];

    return @[ root_element ];
}

- (NSArray*)accessibilityChildrenInNavigationOrder
{
    return [self accessibilityChildren];
}

- (id)accessibilityFocusedUIElement
{
    if (!_manager || _manager->is_empty())
        return self;

    auto const* root = _manager->root();
    if (!root)
        return self;

    // The focused DOM element, if there is one (an input the user clicked into, e.g.).
    if (auto focused_id = _manager->focused_node_id(); focused_id.has_value()) {
        if (id element = [self accessibilityElementForNodeID:*focused_id])
            return element;
    }

    // No DOM focus: the AXWebArea. On page load, VoiceOver expects the focused element to be the web area, so it can
    // move its cursor into the document and read from the top; a leaf instead makes VoiceOver think the user already
    // navigated to that element, and it skips that read.
    if (id element = [self accessibilityElementForNodeID:root->id])
        return element;
    return self;
}

- (id)accessibilityHitTest:(NSPoint)point
{
    if (!_manager || _manager->is_empty())
        return self;

    NSRect view_rect = [self accessibilityViewRectForScreenPoint:point];
    auto content_point = Gfx::IntPoint {
        static_cast<int>(view_rect.origin.x),
        static_cast<int>(view_rect.origin.y)
    };

    auto const* hit = _manager->hit_test(content_point);
    if (!hit)
        return self;

    while (hit) {
        auto role = hit->role.view();
        bool ignored = (role == "generic"sv && hit->name.is_empty())
            || (role == "paragraph"sv && hit->name.is_empty());
        if (!ignored)
            break;
        if (hit->parent_id == -1)
            return self;
        hit = _manager->node(hit->parent_id);
    }

    if (hit)
        return [self accessibilityElementForNodeID:hit->id];
    return self;
}

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"

- (NSArray*)accessibilityParameterizedAttributeNames
{
    return @[
        @"AXUIElementsForSearchPredicate",
        @"AXUIElementCountForSearchPredicate",
        @"AXIndexForChildUIElement",
    ];
}

- (id)accessibilityAttributeValue:(NSString*)attribute forParameter:(id)parameter
{
    if ([attribute isEqualToString:@"AXIndexForChildUIElement"]) {
        NSArray* children = [self accessibilityChildren];
        NSUInteger idx = [children indexOfObjectIdenticalTo:parameter];
        if (idx != NSNotFound)
            return @(idx);
        return nil;
    }

    auto const* root = _manager ? _manager->root() : nullptr;
    if (!root)
        return nil;

    id root_element = [self accessibilityElementForNodeID:root->id];
    if ([root_element respondsToSelector:@selector(accessibilityAttributeValue:forParameter:)])
        return [root_element accessibilityAttributeValue:attribute forParameter:parameter];

    return nil;
}

#pragma clang diagnostic pop

@end

static QAccessibleInterface* get_qt_interface(id element)
{
    SEL sel = NSSelectorFromString(@"qtInterface");
    if ([element respondsToSelector:sel]) {
        using QtIfaceGetter = QAccessibleInterface* (*)(id, SEL);
        return ((QtIfaceGetter)objc_msgSend)(element, sel);
    }
    return nullptr;
}

static WebContentAccessibilityView* find_overlay_for_element(id element)
{
    auto* iface = get_qt_interface(element);
    if (!iface)
        return nil;
    auto* widget = qobject_cast<Ladybird::WebContentView*>(iface->object());
    if (!widget)
        return nil;
    NSView* ns_view = Ladybird::appkit_view_of(*widget);
    if (!ns_view)
        return nil;
    for (NSView* subview in ns_view.subviews) {
        if ([subview isKindOfClass:[WebContentAccessibilityView class]])
            return (WebContentAccessibilityView*)subview;
    }
    return nil;
}

static IMP s_original_role = nullptr;
static IMP s_original_children = nullptr;
static IMP s_original_focused = nullptr;
static IMP s_original_view_focused = nullptr;

static NSString* swizzled_role(id self, SEL _cmd)
{
    if (find_overlay_for_element(self))
        return @"AXWebArea";
    return reinterpret_cast<NSString* (*)(id, SEL)>(s_original_role)(self, _cmd);
}

static NSArray* swizzled_children(id self, SEL _cmd)
{
    auto* overlay = find_overlay_for_element(self);
    if (overlay)
        return @[ overlay ];
    return reinterpret_cast<NSArray* (*)(id, SEL)>(s_original_children)(self, _cmd);
}

static id swizzled_focused(id self, SEL _cmd)
{
    auto* overlay = find_overlay_for_element(self);
    if (overlay)
        return [overlay accessibilityFocusedUIElement];
    return reinterpret_cast<id (*)(id, SEL)>(s_original_focused)(self, _cmd);
}

// AppKit resolves the application's focused UI element through the key window's first responder, which for a Qt window
// is its QNSView — and Qt answers with the element of the widget that has the keyboard focus, never looking inside it. So
// when that widget is a web view, answer with what its overlay would: the focused DOM element, or the AXWebArea. That's
// the answer Chrome's RenderWidgetHostViewCocoa (also the first responder) gives from accessibilityFocusedUIElement.
static id into_web_content(id focused)
{
    if (auto* overlay = find_overlay_for_element(focused))
        return [overlay accessibilityFocusedUIElement];
    return focused;
}

static id swizzled_view_focused(id self, SEL _cmd)
{
    return into_web_content(reinterpret_cast<id (*)(id, SEL)>(s_original_view_focused)(self, _cmd));
}

static void install_swizzles()
{
    static bool installed = false;
    if (installed)
        return;
    installed = true;

    if (Class view_class = NSClassFromString(@"QNSView")) {
        // Override on QNSView only: if Qt implements the method, wrap Qt's; if QNSView inherits NSView's, add an
        // override that falls through to it, rather than rewriting NSView's for every view in the process.
        SEL selector = @selector(accessibilityFocusedUIElement);
        Method own = class_getInstanceMethod(view_class, selector);
        Method inherited = class_getInstanceMethod([NSView class], selector);
        if (own && own != inherited) {
            s_original_view_focused = method_getImplementation(own);
            method_setImplementation(own, (IMP)swizzled_view_focused);
        } else if (inherited) {
            s_original_view_focused = method_getImplementation(inherited);
            class_addMethod(view_class, selector, (IMP)swizzled_view_focused, method_getTypeEncoding(inherited));
        }
    }

    Class cls = NSClassFromString(@"QMacAccessibilityElement");
    if (!cls)
        return;

    Method m;

    m = class_getInstanceMethod(cls, @selector(accessibilityRole));
    if (m) {
        s_original_role = method_getImplementation(m);
        method_setImplementation(m, (IMP)swizzled_role);
    }

    m = class_getInstanceMethod(cls, @selector(accessibilityChildren));
    if (m) {
        s_original_children = method_getImplementation(m);
        method_setImplementation(m, (IMP)swizzled_children);
    }

    m = class_getInstanceMethod(cls, @selector(accessibilityFocusedUIElement));
    if (m) {
        s_original_focused = method_getImplementation(m);
        method_setImplementation(m, (IMP)swizzled_focused);
    }
}

static WebContentAccessibilityView* get_overlay(QWidget* widget)
{
    NSView* view = Ladybird::appkit_view_of(*widget);
    if (!view)
        return nil;
    for (NSView* subview in view.subviews) {
        if ([subview isKindOfClass:[WebContentAccessibilityView class]])
            return (WebContentAccessibilityView*)subview;
    }
    return nil;
}

namespace Ladybird {

// Minimal QAccessibleInterface – so Qt's bridge creates a QMacAccessibilityElement for the WebContentView widget.
class WebContentViewAccessible : public QAccessibleWidget {
public:
    explicit WebContentViewAccessible(QWidget* widget)
        : QAccessibleWidget(widget, QAccessible::Grouping)
    {
    }
    int childCount() const override { return 0; }
    QAccessibleInterface* child(int) const override { return nullptr; }
};

static QAccessibleInterface* accessibility_factory(QString const& class_name, QObject* object)
{
    if (class_name == "Ladybird::WebContentView"_L1) {
        if (auto* widget = qobject_cast<QWidget*>(object))
            return new WebContentViewAccessible(widget);
    }
    return nullptr;
}

void install_accessibility(WebContentView* view)
{
    static bool factory_installed = false;
    if (!factory_installed) {
        QAccessible::installFactory(accessibility_factory);
        factory_installed = true;
    }

    install_swizzles();

    NSView* ns_view = Ladybird::appkit_view_of(*view);
    if (!ns_view)
        return;

    // The overlay is a subview of the widget's NSView, and goes away with it when Qt drops that view, so this can be
    // called again for the view Qt makes in its place. A view that still has its overlay keeps it.
    if (get_overlay(view))
        return;

    auto* overlay = [[WebContentAccessibilityView alloc]
         initWithFrame:ns_view.bounds
               manager:view->m_accessibility_manager.ptr()
        webContentView:view];
    [ns_view addSubview:overlay];
}

// Whether the view holds the keyboard focus in the key window, which is when Chrome fires focus events too
// (RenderWidgetHostViewMac::AccessibilityHasFocus()). Only then may the page tell VoiceOver about its load or its
// focus: VoiceOver moves into the web content when it gets either, which would otherwise pull it out of the location
// editor of a new tab, or into a tab or window the user isn't in. And AppKit would re-post the focus of whatever else
// holds it. Qt's focus is the one to ask: the window's first responder is the top-level QNSView, whichever widget has
// the focus.
static bool view_holds_keyboard_focus(WebContentView* view, WebContentAccessibilityView* overlay)
{
    return overlay.window.isKeyWindow && view->hasFocus();
}

void update_accessibility_tree(WebContentView* view, bool announce_load, bool report_focus, Optional<Vector<i64>> const& removed_ids)
{
    auto* overlay = get_overlay(view);
    if (!overlay)
        return;

    NSView* ns_view = Ladybird::appkit_view_of(*view);

    // Keep the element of every node that is still in the tree, so a tree update only costs the elements of the nodes it
    // removed, rather than discarding and re-creating one for every node on every DOM mutation — and so the handles an
    // assistive technology holds stay good across a mutation. Elements of nodes that are gone get invalidated before
    // they leave the cache: they hold a raw pointer into the manager, and invalidating them makes sure nothing that
    // still references one can reach it through them.
    // After a change, those are the nodes it removed; after a whole new tree, every node no longer in it.
    NSMutableArray<NSNumber*>* stale_keys = [NSMutableArray array];
    if (removed_ids.has_value()) {
        // A node can come back before this runs (in a whole tree asked for meanwhile, e.g.), and its element stays.
        for (auto id : *removed_ids) {
            NSNumber* key = @(id);
            if (overlay.elements[key] && !overlay.manager->node(id))
                [stale_keys addObject:key];
        }
    } else {
        for (NSNumber* key in overlay.elements) {
            if (!overlay.manager->node([key longLongValue]))
                [stale_keys addObject:key];
        }
    }
    for (NSNumber* key in stale_keys) {
        [overlay.elements[key] invalidate];
        [overlay.elements removeObjectForKey:key];
    }
    // No notification for the update itself: VoiceOver answers an AXLayoutChanged on the overlay by moving its cursor
    // back to the AXWebArea inside it, announcing a "frame" — and by setting AXFocused there, which takes the focus
    // from whatever element in the page had it.

    // The rest is for a page's first tree only, the gate WebContentView puts on it: WebContent rebuilds the tree on DOM
    // mutations too, and announcing each of those would move VoiceOver's cursor back to the top of the page while the
    // user is reading it.
    if (!announce_load && !report_focus)
        return;
    if (!view_holds_keyboard_focus(view, overlay))
        return;

    // Have AppKit look the focus up again now that there's a tree to find it in, as a focus change does: A loaded page
    // has a new focused element, and an assistive technology that arrived mid-page got no focused element from its
    // first queries.
    if (announce_load)
        NSAccessibilityPostNotification(NSAccessibilityUnignoredAncestor(ns_view ?: (NSView*)overlay),
            @"AXLoadComplete");
    NSAccessibilityHandleFocusChanged();
}

void uninstall_accessibility(WebContentView* view)
{
    if (auto* overlay = get_overlay(view))
        [overlay detach];
}

Vector<TextControlChange> text_control_changes(WebView::AccessibilityTreeManager const& manager, ReadonlySpan<WebView::AccessibilityNodeData> nodes)
{
    Vector<TextControlChange> changes;
    for (auto const& node : nodes) {
        auto const& current = node.details->text_control_selection_utf16;
        if (!current.has_value())
            continue;
        auto const* old = manager.node(node.id);
        if (!old || !old->details->text_control_selection_utf16.has_value())
            continue;
        auto previous = *old->details->text_control_selection_utf16;
        if (previous != *current || old->details->value != node.details->value)
            changes.append({ node.id, previous, *current, old->details->value, node.details->value });
    }
    return changes;
}

static NSArray* text_edits(TextControlChange const& change)
{
    auto* before = WebView::string_to_ns_string(change.old_value);
    auto* after = WebView::string_to_ns_string(change.new_value);
    auto start = [before commonPrefixWithString:after options:NSLiteralSearch].length;
    if (start < before.length && CFStringIsSurrogateLowCharacter([before characterAtIndex:start]))
        --start;
    auto old_end = before.length;
    auto new_end = after.length;
    while (old_end > start && new_end > start && [before characterAtIndex:old_end - 1] == [after characterAtIndex:new_end - 1]) {
        --old_end;
        --new_end;
    }
    if (old_end < before.length && CFStringIsSurrogateLowCharacter([before characterAtIndex:old_end])) {
        ++old_end;
        ++new_end;
    }

    auto* edits = [NSMutableArray array];
    enum class Edit {
        Delete = 1,
        Insert = 2,
    };
    auto append = [&](Edit type, NSString* value, NSUInteger end) {
        if (end == start)
            return;
        auto range = NSMakeRange(start, end - start);
        [edits addObject:@{
            @"AXTextEditType" : @(to_underlying(type)),
            @"AXTextChangeValue" : [value substringWithRange:range],
            @"AXTextChangeValueLength" : @(range.length),
        }];
    };
    append(Edit::Delete, before, old_end);
    append(Edit::Insert, after, new_end);
    return edits;
}

void post_text_control_changes(WebContentView* view, ReadonlySpan<TextControlChange> changes)
{
    if (changes.is_empty() || !view->isVisible())
        return;
    auto* overlay = get_overlay(view);
    if (!overlay)
        return;

    enum class ChangeType {
        Edit = 1,
        Move = 2,
        Extend = 3,
    };
    enum class Direction {
        Unknown = 0,
        Previous = 3,
        Next = 4,
    };
    for (auto const& change : changes) {
        id element = [overlay accessibilityElementForNodeID:change.id];
        if (!element)
            continue;
        auto const& previous = change.previous;
        auto const& current = change.current;
        auto collapsed = current.start == current.end;
        auto type = collapsed ? ChangeType::Move : ChangeType::Extend;
        auto direction = Direction::Unknown;
        if (change.old_value != change.new_value) {
            type = ChangeType::Edit;
            NSAccessibilityPostNotificationWithUserInfo(
                element,
                NSAccessibilityValueChangedNotification,
                @{
                    @"AXTextChangeValues" : text_edits(change),
                    @"AXTextStateChangeType" : @(to_underlying(type)),
                    @"AXTextChangeElement" : element,
                });
        } else if (collapsed && previous.start == previous.end) {
            direction = current.start > previous.start ? Direction::Next : Direction::Previous;
        }
        if (current != previous) {
            NSAccessibilityPostNotificationWithUserInfo(
                element,
                NSAccessibilitySelectedTextChangedNotification,
                @{
                    @"AXTextStateChangeType" : @(to_underlying(type)),
                    @"AXTextChangeElement" : element,
                    @"AXTextSelectionDirection" : @(to_underlying(direction)),
                });
        }
    }
}

void post_accessibility_focus_changed(WebContentView* view, i64 node_id)
{
    auto* overlay = get_overlay(view);
    if (!overlay)
        return;
    // A page can call focus() at any time, from a timer for example. Once the view gets the keyboard focus, Qt's focus
    // change has AppKit look up the page's focused element. An assistive technology's focus action gives the view the
    // keyboard focus first (see performAccessibilityAction:forNodeID:), so the focus change it causes gets posted.
    if (!view_holds_keyboard_focus(view, overlay))
        return;

    id element = [overlay accessibilityElementForNodeID:node_id];
    if (!element)
        return;

    NSAccessibilityPostNotification(element,
        NSAccessibilityFocusedUIElementChangedNotification);
    NSAccessibilityHandleFocusChanged();
}

void post_accessibility_announcement(String const& text, String const& live_value)
{
    if (text.is_empty())
        return;

    NSString* announcement = [[NSString alloc]
        initWithBytes:text.bytes().data()
               length:text.bytes().size()
             encoding:NSUTF8StringEncoding];
    if (!announcement || [announcement length] == 0)
        return;

    NSAccessibilityPriorityLevel priority = (live_value == "assertive"sv)
        ? NSAccessibilityPriorityHigh
        : NSAccessibilityPriorityMedium;

    NSAccessibilityPostNotificationWithUserInfo(
        [NSApp mainWindow],
        NSAccessibilityAnnouncementRequestedNotification,
        @{
            NSAccessibilityAnnouncementKey : announcement,
            NSAccessibilityPriorityKey : @(priority),
        });
}

}
