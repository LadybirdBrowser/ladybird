/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <UI/Qt/Menu.h>

#include <QAction>
#include <QMenu>
#include <qpa/qplatformmenu.h>

#import <AppKit/AppKit.h>

// AppKit lays out a menu's own items, and has no API to ask where it puts their titles. These match its layout.
static constexpr CGFloat ITEM_HEIGHT = 24;
// The titles move right to leave a column for check marks and images while any item shows one.
static constexpr CGFloat TITLE_INSET = 14.5;
static constexpr CGFloat TITLE_INSET_AFTER_LEADING_COLUMN = 22.5;
static constexpr CGFloat TRAILING_INSET = 14;
static constexpr CGFloat HIGHLIGHT_INSET = 5.5;
static constexpr CGFloat HIGHLIGHT_RADIUS = 6;
static constexpr CGFloat SPACING = 8;
static constexpr CGFloat SLIDER_WIDTH = 140;

static constexpr unsigned short LEFT_ARROW_KEY_CODE = 123;
static constexpr unsigned short RIGHT_ARROW_KEY_CODE = 124;

@interface LadybirdPlaybackSpeedSlider : NSSlider
@property (nonatomic, readonly) BOOL isPointerDown;
@end

@implementation LadybirdPlaybackSpeedSlider
- (void)mouseDown:(NSEvent*)event
{
    // NSSlider tracks the pointer until it is released before it returns, and sends its action as the pointer moves.
    _isPointerDown = YES;
    [super mouseDown:event];
    _isPointerDown = NO;
}
@end

@interface LadybirdPlaybackSpeedMenuItemView : NSView
- (instancetype)initWithPlaybackSpeed:(double)playback_speed onChange:(Function<void(double)>)on_change;
- (void)setMenuHasLeadingColumn:(BOOL)menu_has_leading_column;
@end

@implementation LadybirdPlaybackSpeedMenuItemView
{
    NSVisualEffectView* m_highlight;
    NSTextField* m_title;
    LadybirdPlaybackSpeedSlider* m_slider;
    NSTextField* m_speed_label;
    Function<void(double)> m_on_change;
    double m_playback_speed;
    CGFloat m_title_inset;
}

- (instancetype)initWithPlaybackSpeed:(double)playback_speed onChange:(Function<void(double)>)on_change
{
    auto title_font = [NSFont menuFontOfSize:0];
    auto speed_font = [NSFont monospacedDigitSystemFontOfSize:title_font.pointSize weight:NSFontWeightRegular];

    auto title_width = ceil([@"Speed" sizeWithAttributes:@{ NSFontAttributeName : title_font }].width);
    auto speed_width = ceil([Ladybird::format_playback_speed(Ladybird::MINIMUM_PLAYBACK_SPEED).toNSString() sizeWithAttributes:@{ NSFontAttributeName : speed_font }].width);
    auto width = TITLE_INSET_AFTER_LEADING_COLUMN + title_width + SPACING + SLIDER_WIDTH + SPACING + speed_width + TRAILING_INSET;

    if (!(self = [super initWithFrame:NSMakeRect(0, 0, width, ITEM_HEIGHT)]))
        return nil;

    m_on_change = move(on_change);
    m_title_inset = TITLE_INSET;
    m_playback_speed = playback_speed;
    self.autoresizingMask = NSViewWidthSizable;

    m_highlight = [[NSVisualEffectView alloc] initWithFrame:self.bounds];
    m_highlight.material = NSVisualEffectMaterialSelection;
    m_highlight.state = NSVisualEffectStateActive;
    m_highlight.emphasized = YES;
    m_highlight.wantsLayer = YES;
    m_highlight.layer.cornerRadius = HIGHLIGHT_RADIUS;
    m_highlight.layer.masksToBounds = YES;
    [self addSubview:m_highlight];

    m_title = [NSTextField labelWithString:@"Speed"];
    m_title.font = title_font;
    [self addSubview:m_title];

    m_slider = [LadybirdPlaybackSpeedSlider sliderWithValue:clamp(playback_speed, Ladybird::MINIMUM_PLAYBACK_SPEED, Ladybird::MAXIMUM_PLAYBACK_SPEED) minValue:Ladybird::MINIMUM_PLAYBACK_SPEED maxValue:Ladybird::MAXIMUM_PLAYBACK_SPEED target:self action:@selector(sliderChanged:)];
    m_slider.controlSize = NSControlSizeSmall;
    m_slider.continuous = YES;
    [self addSubview:m_slider];

    m_speed_label = [NSTextField labelWithString:Ladybird::format_playback_speed(playback_speed).toNSString()];
    m_speed_label.font = speed_font;
    m_speed_label.alignment = NSTextAlignmentRight;
    [self addSubview:m_speed_label];

    [self updateHighlight];
    return self;
}

- (void)layout
{
    [super layout];

    auto bounds = self.bounds;
    m_highlight.frame = NSInsetRect(bounds, HIGHLIGHT_INSET, 0);

    auto center_vertically = [&](NSView* view, CGFloat x, CGFloat width) {
        auto height = view.fittingSize.height;
        view.frame = NSMakeRect(x, floor((NSHeight(bounds) - height) / 2), width, height);
    };

    auto title_width = m_title.fittingSize.width;
    center_vertically(m_title, m_title_inset, title_width);

    auto speed_width = ceil([Ladybird::format_playback_speed(Ladybird::MINIMUM_PLAYBACK_SPEED).toNSString() sizeWithAttributes:@{ NSFontAttributeName : m_speed_label.font }].width);
    center_vertically(m_speed_label, NSWidth(bounds) - TRAILING_INSET - speed_width, speed_width);

    auto slider_x = m_title_inset + title_width + SPACING;
    center_vertically(m_slider, slider_x, NSWidth(bounds) - TRAILING_INSET - speed_width - SPACING - slider_x);
}

- (void)setMenuHasLeadingColumn:(BOOL)menu_has_leading_column
{
    m_title_inset = menu_has_leading_column ? TITLE_INSET_AFTER_LEADING_COLUMN : TITLE_INSET;
    self.needsLayout = YES;
}

- (void)viewWillDraw
{
    [self updateHighlight];
    [super viewWillDraw];
}

- (void)updateHighlight
{
    auto is_highlighted = self.enclosingMenuItem.isHighlighted;
    if (m_highlight.hidden == !is_highlighted)
        return;
    m_highlight.hidden = !is_highlighted;
    m_title.textColor = is_highlighted ? NSColor.selectedMenuItemTextColor : NSColor.labelColor;
    m_speed_label.textColor = is_highlighted ? NSColor.selectedMenuItemTextColor : NSColor.secondaryLabelColor;

    // Menu tracking handles the keys that move between items, and sends others to the menu window's first responder.
    if (is_highlighted)
        [self.window makeFirstResponder:self];
    else if (self.window.firstResponder == self)
        [self.window makeFirstResponder:nil];
}

- (BOOL)acceptsFirstResponder
{
    return YES;
}

- (void)keyDown:(NSEvent*)event
{
    if (![self handleKeyDown:event])
        [super keyDown:event];
}

- (BOOL)handleKeyDown:(NSEvent*)event
{
    if (!self.enclosingMenuItem.isHighlighted)
        return NO;
    if (event.keyCode != LEFT_ARROW_KEY_CODE && event.keyCode != RIGHT_ARROW_KEY_CODE)
        return NO;

    auto direction = event.keyCode == RIGHT_ARROW_KEY_CODE ? 1 : -1;
    if (self.userInterfaceLayoutDirection == NSUserInterfaceLayoutDirectionRightToLeft)
        direction = -direction;

    [self setPlaybackSpeed:Ladybird::playback_speed_after_key_step(m_slider.doubleValue, direction)];
    return YES;
}

- (void)sliderChanged:(LadybirdPlaybackSpeedSlider*)slider
{
    auto playback_speed = round(slider.doubleValue / Ladybird::PLAYBACK_SPEED_DRAG_STEP) * Ladybird::PLAYBACK_SPEED_DRAG_STEP;

    // Only the pointer snaps, so that small scrolls can still move off the normal speed.
    if (slider.isPointerDown) {
        auto travel = NSWidth(slider.bounds) - slider.knobThickness;
        if (travel > 0 && fabs(playback_speed - Ladybird::NORMAL_PLAYBACK_SPEED) * travel / (Ladybird::MAXIMUM_PLAYBACK_SPEED - Ladybird::MINIMUM_PLAYBACK_SPEED) <= Ladybird::PLAYBACK_SPEED_SNAP_DISTANCE)
            playback_speed = Ladybird::NORMAL_PLAYBACK_SPEED;
    }

    [self setPlaybackSpeed:playback_speed];
}

- (void)setPlaybackSpeed:(double)playback_speed
{
    m_slider.doubleValue = playback_speed;
    if (playback_speed == m_playback_speed)
        return;
    m_playback_speed = playback_speed;
    m_speed_label.stringValue = Ladybird::format_playback_speed(playback_speed).toNSString();
    m_on_change(playback_speed);
}
@end

namespace Ladybird {

void use_native_playback_speed_view(QMenu& menu, QAction& action, double playback_speed, Function<void(double)> on_change)
{
    if (!menu.toNSMenu())
        return;

    LadybirdPlaybackSpeedMenuItemView* view = [[LadybirdPlaybackSpeedMenuItemView alloc] initWithPlaybackSpeed:playback_speed onChange:move(on_change)];

    // Qt gives the native item of a QWidgetAction the widget's view as it syncs the menu before showing it. This runs
    // after that.
    QObject::connect(menu.platformMenu(), &QPlatformMenu::aboutToShow, &action, [&menu, &action, view] {
        // The native menu has an item for each action, separators included, in the same order.
        auto index = menu.actions().indexOf(&action);
        NSArray<NSMenuItem*>* items = menu.toNSMenu().itemArray;
        if (index < 0 || static_cast<NSUInteger>(index) >= items.count)
            return;
        items[index].view = view;

        auto menu_has_leading_column = false;
        for (NSMenuItem* item in items) {
            if (item.state != NSControlStateValueOff || (item.image && !item.hidden))
                menu_has_leading_column = true;
        }
        [view setMenuHasLeadingColumn:menu_has_leading_column];
    });
}

}
