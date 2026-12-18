/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"

#import "LadybirdAccessibilityElement.h"

#include <AK/NumericLimits.h>
#include <AK/Optional.h>
#include <AK/Utf8View.h>
#include <AK/WeakPtr.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebView/AccessibilityTreeManager.h>
#include <LibWebView/StringConversionsMacOS.h>

#include <ApplicationServices/ApplicationServices.h>

extern "C" void NSAccessibilityUnregisterUniqueIdForUIElement(id element);

// Text marker: encodes a node ID and character offset for cursor-level text navigation.
struct TextMarkerData {
    i64 node_id { -1 };
    i32 offset { 0 };
};

static AXTextMarkerRef createTextMarker(i64 node_id, i32 offset = 0)
{
    TextMarkerData data { node_id, offset };
    return AXTextMarkerCreate(kCFAllocatorDefault, reinterpret_cast<UInt8 const*>(&data), sizeof(data));
}

static TextMarkerData dataFromTextMarker(AXTextMarkerRef marker)
{
    if (!marker)
        return {};
    auto length = AXTextMarkerGetLength(marker);
    if (length == sizeof(TextMarkerData)) {
        TextMarkerData data;
        memcpy(&data, AXTextMarkerGetBytePtr(marker), sizeof(data));
        return data;
    }
    // Handle old-format markers (just node ID, no offset).
    if (length == sizeof(i64)) {
        i64 node_id;
        memcpy(&node_id, AXTextMarkerGetBytePtr(marker), sizeof(node_id));
        return { node_id, 0 };
    }
    return {};
}

// Text-marker offsets are Unicode code-point offsets (VoiceOver navigates character by character), while a leaf's
// name is UTF-8, so its byte length is not its character count for non-ASCII text.
static i32 codePointCount(StringView text)
{
    return static_cast<i32>(Utf8View { text }.length());
}

// An ARIA grid or treegrid is a table to VoiceOver, as a table element is: WebKit and Blink both give the two
// NSAccessibilityTableRole (AXCoreObjectCocoa.mm, ax_platform_node_cocoa.mm), and count their rows the same way.
static bool is_table_container_role(Utf16View role)
{
    return role == "table"sv || role == "grid"sv || role == "treegrid"sv;
}

// Whitespace-only text is nothing for VoiceOver to stop on, so it's ignored whether it renders or not — as WebKit
// ignores every whitespace-only RenderText (AccessibilityRenderObject::computeIsIgnored()). The text markers still walk
// it, so the space between two inline siblings stays in the text they read out.
static bool is_ignored_role(Utf16View role, String const& name)
{
    return (role == "generic"sv && name.is_empty())
        || (role == "paragraph"sv && name.is_empty())
        || (role == "text leaf"sv && name.bytes_as_string_view().is_whitespace());
}

static bool is_navigation_leaf_role(Utf16View role)
{
    return role == "link"sv || role == "button"sv
        || role == "heading"sv || role == "menuitem"sv
        || role == "tab"sv || role == "radio"sv
        || role == "checkbox"sv || role == "img"sv
        || role == "image"sv || role == "text leaf"sv;
}

static NSAccessibilityRole aria_role_to_ns_role(Utf16View role)
{
    if (role == "button"sv)
        return NSAccessibilityButtonRole;
    if (role == "link"sv)
        return NSAccessibilityLinkRole;
    if (role == "heading"sv)
        return @"AXHeading";
    if (role == "textbox"sv)
        return NSAccessibilityTextFieldRole;
    if (role == "checkbox"sv)
        return NSAccessibilityCheckBoxRole;
    if (role == "radio"sv)
        return NSAccessibilityRadioButtonRole;
    if (role == "combobox"sv)
        return NSAccessibilityComboBoxRole;
    if (role == "list"sv)
        return NSAccessibilityListRole;
    if (role == "listitem"sv)
        return @"AXGroup";
    if (is_table_container_role(role))
        return NSAccessibilityTableRole;
    if (role == "row"sv)
        return NSAccessibilityRowRole;
    // A header cell is a cell to VoiceOver, as WebKit (AXCoreObjectCocoa.mm maps ColumnHeader and RowHeader to
    // NSAccessibilityCellRole), Blink (AXPlatformNodeCocoa, kColumnHeader and kRowHeader) and Gecko (RoleMap.inc,
    // COLUMNHEADER and ROWHEADER) expose it; the table's AXHeader and the cells' index ranges tell the headers apart.
    if (role == "cell"sv || role == "gridcell"sv || role == "columnheader"sv || role == "rowheader"sv)
        return NSAccessibilityCellRole;
    if (role == "img"sv || role == "image"sv)
        return NSAccessibilityImageRole;
    if (role == "navigation"sv || role == "main"sv || role == "banner"sv
        || role == "complementary"sv || role == "contentinfo"sv || role == "search"sv
        || role == "form"sv || role == "region"sv)
        return NSAccessibilityGroupRole;
    if (role == "dialog"sv || role == "alertdialog"sv)
        return NSAccessibilityGroupRole;
    if (role == "progressbar"sv)
        return NSAccessibilityProgressIndicatorRole;
    if (role == "slider"sv)
        return NSAccessibilitySliderRole;
    if (role == "tab"sv)
        return NSAccessibilityRadioButtonRole;
    if (role == "tablist"sv)
        return NSAccessibilityTabGroupRole;
    if (role == "tabpanel"sv)
        return NSAccessibilityGroupRole;
    if (role == "menu"sv)
        return NSAccessibilityMenuRole;
    if (role == "menuitem"sv)
        return NSAccessibilityMenuItemRole;
    if (role == "menubar"sv)
        return NSAccessibilityMenuBarRole;
    if (role == "separator"sv)
        return NSAccessibilitySplitterRole;
    if (role == "alert"sv || role == "status"sv || role == "log"sv)
        return NSAccessibilityGroupRole;
    if (role == "text leaf"sv)
        return NSAccessibilityStaticTextRole;
    // A frame is a group, as Blink exposes it (AXPlatformNodeCocoa maps Role::kIframe to NSAccessibilityGroupRole).
    // Gecko (NSAccessibilityScrollAreaRole for roles::INTERNAL_FRAME) and WebKit (an AccessibilityScrollView under the
    // frame's object) expose the child document's scroll view instead — which this tree doesn't carry yet.
    if (role == "iframe"sv)
        return NSAccessibilityGroupRole;
    if (role == "document"sv)
        return @"AXWebArea";
    if (role == "generic"sv)
        return NSAccessibilityGroupRole;
    return NSAccessibilityGroupRole;
}

static NSAccessibilitySubrole aria_role_to_ns_subrole(Utf16View role)
{
    if (role == "dialog"sv || role == "alertdialog"sv)
        return NSAccessibilityDialogSubrole;
    if (role == "navigation"sv)
        return @"AXLandmarkNavigation";
    if (role == "main"sv)
        return @"AXLandmarkMain";
    if (role == "banner"sv)
        return @"AXLandmarkBanner";
    if (role == "complementary"sv)
        return @"AXLandmarkComplementary";
    if (role == "contentinfo"sv)
        return @"AXLandmarkContentInfo";
    if (role == "search"sv)
        return @"AXLandmarkSearch";
    if (role == "form"sv)
        return @"AXLandmarkForm";
    if (role == "region"sv)
        return @"AXLandmarkRegion";
    return nil;
}

static NSString* nsStringFromAK(String const& string)
{
    if (string.is_empty())
        return nil;
    return [[NSString alloc] initWithBytes:string.bytes().data()
                                    length:string.bytes().size()
                                  encoding:NSUTF8StringEncoding];
}

static Optional<NSRange> textRange(id value, NSUInteger length)
{
    if (![value isKindOfClass:[NSValue class]] || strcmp([value objCType], @encode(NSRange)) != 0)
        return {};
    auto range = [value rangeValue];
    if (range.location > length || range.length > length - range.location)
        return {};
    return range;
}

@implementation LadybirdAccessibilityElement
{
    int64_t _nodeID;
    // Weak, since an assistive technology can hold this element longer than the view keeps its tree.
    WeakPtr<WebView::AccessibilityTreeManager> _manager;
    __weak id<LadybirdAccessibilityView> _view;
    BOOL _invalidated;
}

- (instancetype)initWithNodeID:(int64_t)nodeID
                       manager:(WebView::AccessibilityTreeManager const*)manager
                          view:(id<LadybirdAccessibilityView>)view
{
    self = [super init];
    if (self) {
        _nodeID = nodeID;
        _manager = manager;
        _view = view;
    }
    return self;
}

- (int64_t)nodeID
{
    return _nodeID;
}

- (WebView::AccessibilityNodeData const*)nodeData
{
    if (!_manager)
        return nullptr;
    return _manager->node(_nodeID);
}

- (void)dealloc
{
    // An element the tree dropped gave up its id then (invalidate); one that goes with its view gives it up here.
    if (!_invalidated)
        NSAccessibilityUnregisterUniqueIdForUIElement(self);
}

- (void)invalidate
{
    // AppKit's table of ids doesn't retain the elements, so give up the id while this element is still alive — and an
    // AT holding this element learns that it's gone.
    NSAccessibilityUnregisterUniqueIdForUIElement(self);
    _invalidated = YES;
    _manager = nullptr;
    _view = nil;
}

// Without a unique id, AppKit identifies an element to an AT by its path of child indices from the window. So every
// request resolves that path again, computing the AXChildren of each ancestor on the way down — and the AXWebArea's
// children skip through every unnamed div and paragraph in the page. And a handle the AT holds then names a position,
// not an element: Once a sibling is inserted before the element, it resolves to whatever moved into its place.
- (BOOL)accessibilityShouldUseUniqueId
{
    return YES;
}

#pragma mark - NSAccessibility informal protocol

- (BOOL)shouldGroupAccessibilityChildren
{
    return NO;
}

- (BOOL)accessibilityIsIgnored
{
    auto const* data = [self nodeData];
    if (!data)
        return YES;

    auto role = data->role.view();

    // Generic elements (div, span, body) are transparent to assistive technology unless they have a name. Their
    // children get promoted to the parent.
    if (role == "generic"sv && data->name.is_empty())
        return YES;

    // Paragraph containers are transparent — VoiceOver navigates to the text content inside them directly.
    if (role == "paragraph"sv && data->name.is_empty())
        return YES;

    // Whitespace-only text: see is_ignored_role().
    if (role == "text leaf"sv && data->name.bytes_as_string_view().is_whitespace())
        return YES;

    return NO;
}

- (NSArray*)accessibilityAttributeNames
{
    static NSArray* baseAttributes = @[
        NSAccessibilityRoleAttribute,
        NSAccessibilitySubroleAttribute,
        NSAccessibilityRoleDescriptionAttribute,
        NSAccessibilityTitleAttribute,
        NSAccessibilityDescriptionAttribute,
        NSAccessibilityValueAttribute,
        NSAccessibilityHelpAttribute,
        NSAccessibilityParentAttribute,
        NSAccessibilityChildrenAttribute,
        NSAccessibilityWindowAttribute,
        NSAccessibilityTopLevelUIElementAttribute,
        NSAccessibilityPositionAttribute,
        NSAccessibilitySizeAttribute,
        NSAccessibilityFocusedAttribute,
        NSAccessibilityEnabledAttribute,
        @"AXElementBusy",
        @"AXSelected",
        @"AXVisited",
        @"AXBlockQuoteLevel",
        @"AXChildrenInNavigationOrder",
        NSAccessibilityURLAttribute,
    ];

    // Text markers and loading attributes belong only on the document root element — not on structural containers.
    static NSArray* documentAttributes = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        documentAttributes = [baseAttributes arrayByAddingObjectsFromArray:@[
            @"AXStartTextMarker",
            @"AXEndTextMarker",
            @"AXLoaded",
            @"AXLoadingProgress",
        ]];
    });

    static NSArray* tableAttributes = nil;
    static NSArray* rowAttributes = nil;
    static NSArray* cellAttributes = nil;
    static dispatch_once_t tableOnce;
    dispatch_once(&tableOnce, ^{
        tableAttributes = [baseAttributes arrayByAddingObjectsFromArray:@[
            NSAccessibilityRowsAttribute,
            NSAccessibilityColumnsAttribute,
            NSAccessibilityVisibleRowsAttribute,
            NSAccessibilityVisibleColumnsAttribute,
            NSAccessibilityHeaderAttribute,
            @"AXColumnCount",
            @"AXRowCount",
        ]];
        rowAttributes = [baseAttributes arrayByAddingObjectsFromArray:@[
            NSAccessibilityIndexAttribute,
        ]];
        cellAttributes = [baseAttributes arrayByAddingObjectsFromArray:@[
            @"AXRowIndexRange",
            @"AXColumnIndexRange",
        ]];
    });

    auto const* data = [self nodeData];
    if (!data)
        return baseAttributes;
    auto role_sv = data->role.view();
    if (data->details->text_control_selection_utf16.has_value()) {
        return [baseAttributes arrayByAddingObjectsFromArray:@[
            NSAccessibilitySelectedTextAttribute,
            NSAccessibilitySelectedTextRangeAttribute,
            NSAccessibilityNumberOfCharactersAttribute,
            NSAccessibilityVisibleCharacterRangeAttribute,
        ]];
    }
    NSArray* attributes = baseAttributes;
    if (role_sv == "document"sv)
        attributes = documentAttributes;
    else if (is_table_container_role(role_sv))
        attributes = tableAttributes;
    else if (role_sv == "row"sv)
        attributes = rowAttributes;
    else if (role_sv == "cell"sv || role_sv == "gridcell"sv || role_sv == "columnheader"sv || role_sv == "rowheader"sv)
        attributes = cellAttributes;
    // A row or tree item whose depth is known advertises it, as WebKit's outline rows and Blink's rows and tree items
    // do — and only then, so a depth nobody authored never reads as 0.
    if ((role_sv == "row"sv || role_sv == "treeitem"sv) && data->hierarchical_level > 0)
        return [attributes arrayByAddingObject:NSAccessibilityDisclosureLevelAttribute];
    return attributes;
}

- (id)accessibilityAttributeValue:(NSString*)attribute
{
    auto const* data = [self nodeData];
    if ([attribute isEqualToString:NSAccessibilityRoleAttribute]) {
        if (!data)
            return NSAccessibilityGroupRole;
        // A password field has no ARIA role (HTML-AAM gives it none), but it's a text field to the platform, with the
        // secure subrole below — as WebKit (AccessibilityObject::subrolePlatformString() for isSecureField()), Blink
        // (AXPlatformNodeCocoa, a protected kTextField) and Gecko (mozTextAccessible, roles::PASSWORD_TEXT) expose it.
        if (data->is_password)
            return NSAccessibilityTextFieldRole;
        if (data->role.view() == "textbox"sv && data->is_multi_line)
            return NSAccessibilityTextAreaRole;
        if (data->role.view() == "searchbox"sv)
            return NSAccessibilityTextFieldRole;
        return aria_role_to_ns_role(data->role.view());
    }

    if ([attribute isEqualToString:NSAccessibilitySubroleAttribute]) {
        if (!data)
            return nil;
        if (data->is_password)
            return NSAccessibilitySecureTextFieldSubrole;
        return aria_role_to_ns_subrole(data->role.view());
    }

    if ([attribute isEqualToString:NSAccessibilityRoleDescriptionAttribute]) {
        if (!data)
            return NSAccessibilityRoleDescription(NSAccessibilityGroupRole, nil);

        auto role_sv = data->role.view();
        // Landmarks need custom role descriptions because NSAccessibilityRoleDescription doesn't recognize the
        // AXLandmark* subrole strings.
        if (role_sv == "document"sv)
            return @"HTML content";
        if (role_sv == "heading"sv)
            return @"heading";
        if (role_sv == "banner"sv)
            return @"banner";
        if (role_sv == "navigation"sv)
            return @"navigation";
        if (role_sv == "main"sv)
            return @"main";
        if (role_sv == "complementary"sv)
            return @"complementary";
        if (role_sv == "contentinfo"sv)
            return @"content information";
        if (role_sv == "search"sv)
            return @"search";
        if (role_sv == "form"sv)
            return @"form";
        if (role_sv == "region"sv)
            return @"region";

        NSAccessibilityRole nsRole = [self accessibilityAttributeValue:NSAccessibilityRoleAttribute];
        NSAccessibilitySubrole nsSubrole = [self accessibilityAttributeValue:NSAccessibilitySubroleAttribute];
        return NSAccessibilityRoleDescription(nsRole, nsSubrole);
    }

    if ([attribute isEqualToString:NSAccessibilityTitleAttribute]) {
        if (!data)
            return nil;
        // Text leaf content is in AXValue, not AXTitle.
        if (data->role.view() == "text leaf"sv)
            return nil;
        return nsStringFromAK(data->name);
    }

    if ([attribute isEqualToString:NSAccessibilityDescriptionAttribute]) {
        if (!data)
            return nil;
        if (data->role.view() == "text leaf"sv)
            return nil;
        return nsStringFromAK(data->name);
    }

    if ([attribute isEqualToString:NSAccessibilityHelpAttribute]) {
        if (!data)
            return nil;
        return nsStringFromAK(data->details->description);
    }

    if (data && data->details->text_control_selection_utf16.has_value()) {
        auto const& selection = *data->details->text_control_selection_utf16;
        if (selection.start > selection.end)
            return nil;
        if ([attribute isEqualToString:NSAccessibilitySelectedTextRangeAttribute])
            return [NSValue valueWithRange:NSMakeRange(selection.start, selection.end - selection.start)];
        if ([attribute isEqualToString:NSAccessibilityNumberOfCharactersAttribute]
            || [attribute isEqualToString:NSAccessibilityVisibleCharacterRangeAttribute]
            || [attribute isEqualToString:NSAccessibilitySelectedTextAttribute]) {
            NSString* text = nsStringFromAK(data->details->value) ?: @"";
            if ([attribute isEqualToString:NSAccessibilityNumberOfCharactersAttribute])
                return @(text.length);
            if ([attribute isEqualToString:NSAccessibilityVisibleCharacterRangeAttribute])
                return [NSValue valueWithRange:NSMakeRange(0, text.length)];
            if (selection.end > text.length)
                return nil;
            return [text substringWithRange:NSMakeRange(selection.start, selection.end - selection.start)];
        }
    }

    if ([attribute isEqualToString:NSAccessibilityValueAttribute]) {
        if (!data)
            return nil;
        if (data->heading_level > 0)
            return @(data->heading_level);
        // A tab is an AXRadioButton whose value is whether it's the selected one, as Blink's AXPlatformNodeCocoa
        // AXValue returns AXSelected for a tab.
        if (data->role.view() == "tab"sv)
            return @(data->is_selected);
        // A checkable control's value is its checked state as 0, 1 or 2: WebKit's AXCoreObject::value() hands out
        // checkboxOrRadioValue() (AccessibilityButtonState Off/On/Mixed) for every role with a checked state,
        // Gecko's mozCheckboxAccessible moxValue and Blink's AXValue return the same numbers, and VoiceOver reads
        // the value back as the state.
        using CheckedState = WebView::AccessibilityNodeData::CheckedState;
        switch (data->checked_state) {
        case CheckedState::Unchecked:
            return @0;
        case CheckedState::Checked:
            return @1;
        case CheckedState::Mixed:
            return @2;
        case CheckedState::NotApplicable:
            break;
        }
        if (data->role.view() == "text leaf"sv)
            return nsStringFromAK(data->name);
        if (data->details->text_control_selection_utf16.has_value())
            return nsStringFromAK(data->details->value) ?: @"";
        if (!data->details->value.is_empty())
            return nsStringFromAK(data->details->value);
        return nil;
    }

    if ([attribute isEqualToString:NSAccessibilityParentAttribute]) {
        if (!data || data->parent_id == -1)
            return _view;

        // Walk up past ignored ancestors to find the nearest visible parent.
        i64 parent_id = data->parent_id;
        while (parent_id != -1) {
            auto const* parent_data = _manager->node(parent_id);
            if (!parent_data)
                return _view;

            if (!is_ignored_role(parent_data->role.view(), parent_data->name))
                return [_view accessibilityElementForNodeID:parent_id];

            parent_id = parent_data->parent_id;
        }
        return _view;
    }

    if ([attribute isEqualToString:NSAccessibilityChildrenAttribute]) {
        if (!data)
            return @[];
        NSMutableArray* children = [NSMutableArray array];
        [self collectUnignoredChildren:children];
        return children;
    }

    if ([attribute isEqualToString:NSAccessibilityWindowAttribute])
        return [_view window];

    if ([attribute isEqualToString:NSAccessibilityTopLevelUIElementAttribute])
        return [_view window];

    if ([attribute isEqualToString:NSAccessibilityPositionAttribute]) {
        if (!data)
            return [NSValue valueWithPoint:NSZeroPoint];
        auto bounds = _manager->bounds_in_viewport(*data);
        NSRect viewRect = NSMakeRect(bounds.x(), bounds.y(), bounds.width(), bounds.height());
        NSRect screenRect = [_view accessibilityScreenRectForViewRect:viewRect];
        return [NSValue valueWithPoint:screenRect.origin];
    }

    if ([attribute isEqualToString:NSAccessibilitySizeAttribute]) {
        if (!data)
            return [NSValue valueWithSize:NSZeroSize];
        auto bounds = _manager->bounds_in_viewport(*data);
        NSRect viewRect = NSMakeRect(bounds.x(), bounds.y(), bounds.width(), bounds.height());
        NSRect screenRect = [_view accessibilityScreenRectForViewRect:viewRect];
        return [NSValue valueWithSize:screenRect.size];
    }

    if ([attribute isEqualToString:NSAccessibilityFocusedAttribute]) {
        if (!data)
            return @NO;
        // The document AXWebArea is focused exactly when it's the page's focused UI element: when nothing in the page
        // has the focus. VoiceOver expects the element reported as focused to say so itself — and when it doesn't,
        // VoiceOver sets AXFocused on it, and again after every tree update, announcing the web area each time.
        if (data->role.view() == "document"sv)
            return [_view accessibilityFocusedUIElement] == self ? @YES : @NO;
        return data->is_focused ? @YES : @NO;
    }

    if ([attribute isEqualToString:@"AXChildrenInNavigationOrder"])
        return [self accessibilityAttributeValue:NSAccessibilityChildrenAttribute];

    if ([attribute isEqualToString:NSAccessibilityURLAttribute]) {
        if (data && data->role.view() == "document"sv)
            return [_view accessibilityPageURL];
        return nil;
    }

    if ([attribute isEqualToString:@"AXStartTextMarker"]) {
        if (!data)
            return nil;
        auto leaves = _manager->text_leaves_in_order();
        if (!leaves.is_empty())
            return CFBridgingRelease(createTextMarker(leaves.first(), 0));
        return CFBridgingRelease(createTextMarker(data->id, 0));
    }
    if ([attribute isEqualToString:@"AXEndTextMarker"]) {
        if (!data)
            return nil;
        auto leaves = _manager->text_leaves_in_order();
        if (!leaves.is_empty()) {
            auto const* last = _manager->node(leaves.last());
            i32 len = last ? codePointCount(last->name.bytes_as_string_view()) : 0;
            return CFBridgingRelease(createTextMarker(leaves.last(), len));
        }
        return CFBridgingRelease(createTextMarker(data->id, 0));
    }
    if ([attribute isEqualToString:@"AXElementBusy"])
        return @NO;
    // An option's, tab's, row's or cell's selection, as WebKit (handleSelectedAttribute), Blink (accessibilitySelected)
    // and Gecko (mozSelectableChildAccessible moxSelected) report it.
    if ([attribute isEqualToString:@"AXSelected"])
        return @(data && data->is_selected);
    if ([attribute isEqualToString:@"AXVisited"])
        return @NO;
    if ([attribute isEqualToString:@"AXBlockQuoteLevel"])
        return @0;

    if ([attribute isEqualToString:@"AXLoaded"]) {
        if (data && data->role.view() == "document"sv)
            return @YES;
        return nil;
    }

    if ([attribute isEqualToString:@"AXLoadingProgress"]) {
        if (data && data->role.view() == "document"sv)
            return @1.0;
        return nil;
    }

    if ([attribute isEqualToString:NSAccessibilityEnabledAttribute]) {
        if (!data)
            return @YES;
        return data->is_disabled ? @NO : @YES;
    }

    // Table attributes
    if ([attribute isEqualToString:@"AXColumnCount"] || [attribute isEqualToString:@"AXRowCount"]
        || [attribute isEqualToString:NSAccessibilityRowsAttribute]
        || [attribute isEqualToString:NSAccessibilityColumnsAttribute]
        || [attribute isEqualToString:NSAccessibilityVisibleRowsAttribute]
        || [attribute isEqualToString:NSAccessibilityVisibleColumnsAttribute]
        || [attribute isEqualToString:NSAccessibilityHeaderAttribute]) {
        if (!data || !is_table_container_role(data->role.view()))
            return nil;
        return [self tableAttributeValue:attribute];
    }

    if ([attribute isEqualToString:NSAccessibilityDisclosureLevelAttribute]) {
        // 0-based, the way WebKit (handleDisclosureLevelAttribute) and Blink (accessibilityDisclosureLevel) both
        // convert the 1-based aria-level.
        if (!data || data->hierarchical_level <= 0)
            return nil;
        return @(data->hierarchical_level - 1);
    }

    if ([attribute isEqualToString:NSAccessibilityIndexAttribute]) {
        if (!data || data->role.view() != "row"sv)
            return nil;
        return [self rowIndex];
    }

    if ([attribute isEqualToString:@"AXRowIndexRange"] || [attribute isEqualToString:@"AXColumnIndexRange"]) {
        if (!data)
            return nil;
        auto role_sv = data->role.view();
        if (role_sv != "cell"sv && role_sv != "gridcell"sv && role_sv != "columnheader"sv && role_sv != "rowheader"sv)
            return nil;
        return [self cellAttributeValue:attribute];
    }

    return nil;
}

- (void)collectUnignoredChildren:(NSMutableArray*)result
{
    auto const* data = [self nodeData];
    if (!data)
        return;

    for (auto child_id : data->child_ids) {
        auto const* child_data = _manager->node(child_id);
        if (!child_data) {
            continue;
        }

        if (is_ignored_role(child_data->role.view(), child_data->name)) {
            // Promote this element's children directly.
            id child_element = [_view accessibilityElementForNodeID:child_id];
            if ([child_element isKindOfClass:[LadybirdAccessibilityElement class]])
                [(LadybirdAccessibilityElement*)child_element collectUnignoredChildren:result];
        } else {
            id child_element = [_view accessibilityElementForNodeID:child_id];
            if (child_element)
                [result addObject:child_element];
        }
    }
}

#pragma mark - Table helpers

- (id)tableAttributeValue:(NSString*)attribute
{
    auto const* data = [self nodeData];
    if (!data)
        return nil;

    // Collect rows from rowgroup children (or direct row children).
    NSMutableArray* rows = [NSMutableArray array];
    int max_columns = 0;

    for (auto child_id : data->child_ids) {
        auto const* child = _manager->node(child_id);
        if (!child)
            continue;
        auto child_role = child->role.view();
        if (child_role == "row"sv) {
            [rows addObject:[_view accessibilityElementForNodeID:child_id]];
            max_columns = MAX(max_columns, static_cast<int>(child->child_ids.size()));
        } else if (child_role == "rowgroup"sv) {
            for (auto gc_id : child->child_ids) {
                auto const* gc = _manager->node(gc_id);
                if (gc && gc->role.view() == "row"sv) {
                    [rows addObject:[_view accessibilityElementForNodeID:gc_id]];
                    max_columns = MAX(max_columns, static_cast<int>(gc->child_ids.size()));
                }
            }
        }
    }

    if ([attribute isEqualToString:@"AXRowCount"])
        return @([rows count]);
    if ([attribute isEqualToString:@"AXColumnCount"]) {
        // WebContent counts the columns with every cell's colspan (AccessibilityTreeNode's table_column_count), as
        // Gecko (HTMLTableAccessible::ColCount() reads the table frame's count), WebKit (AccessibilityNodeObject::
        // columnCount() counts its table's cell slots) and Blink (AXTableInfo takes the widest col_index + col_span)
        // do. The widest row's cell count stands in only for a table without one.
        return @(data->details->table_column_count >= 0 ? data->details->table_column_count : max_columns);
    }
    if ([attribute isEqualToString:NSAccessibilityRowsAttribute]
        || [attribute isEqualToString:NSAccessibilityVisibleRowsAttribute])
        return rows;
    if ([attribute isEqualToString:NSAccessibilityColumnsAttribute]
        || [attribute isEqualToString:NSAccessibilityVisibleColumnsAttribute])
        return @[];
    if ([attribute isEqualToString:NSAccessibilityHeaderAttribute]) {
        // Return the first rowgroup if it contains columnheaders.
        for (auto child_id : data->child_ids) {
            auto const* child = _manager->node(child_id);
            if (!child || child->role.view() != "rowgroup"sv)
                continue;
            for (auto gc_id : child->child_ids) {
                auto const* gc = _manager->node(gc_id);
                if (!gc || gc->role.view() != "row"sv)
                    continue;
                for (auto cell_id : gc->child_ids) {
                    auto const* cell = _manager->node(cell_id);
                    if (cell && cell->role.view() == "columnheader"sv)
                        return [_view accessibilityElementForNodeID:gc_id];
                }
            }
            break;
        }
        return nil;
    }
    return nil;
}

- (NSNumber*)rowIndex
{
    auto const* data = [self nodeData];
    if (!data)
        return @0;

    // Find this row among all rows in the parent-table walk-up to find the table.
    i64 table_id = -1;
    i64 ancestor_id = data->parent_id;
    while (ancestor_id != -1) {
        auto const* ancestor = _manager->node(ancestor_id);
        if (!ancestor)
            break;
        if (is_table_container_role(ancestor->role.view())) {
            table_id = ancestor_id;
            break;
        }
        ancestor_id = ancestor->parent_id;
    }

    if (table_id == -1)
        return @0;

    auto const* table = _manager->node(table_id);
    if (!table)
        return @0;

    int index = 0;
    for (auto child_id : table->child_ids) {
        auto const* child = _manager->node(child_id);
        if (!child)
            continue;
        if (child->role.view() == "row"sv) {
            if (child->id == data->id)
                return @(index);
            index++;
        } else if (child->role.view() == "rowgroup"sv) {
            for (auto gc_id : child->child_ids) {
                auto const* gc = _manager->node(gc_id);
                if (gc && gc->role.view() == "row"sv) {
                    if (gc->id == data->id)
                        return @(index);
                    index++;
                }
            }
        }
    }
    return @0;
}

- (id)cellAttributeValue:(NSString*)attribute
{
    auto const* data = [self nodeData];
    if (!data)
        return nil;

    auto const* row = _manager->node(data->parent_id);
    if (!row)
        return nil;

    // Prefer the colspan-aware column index WebContent serialized for the cell. Counting the cell's preceding siblings
    // one column each mis-reports every cell that follows a cell spanning more than one column, so that stays only as
    // the fallback for a cell that arrived without an index.
    int col_index = data->details->cell_column_index;
    if (col_index < 0) {
        col_index = 0;
        for (auto sibling_id : row->child_ids) {
            if (sibling_id == data->id)
                break;
            col_index++;
        }
    }

    if ([attribute isEqualToString:@"AXColumnIndexRange"])
        return [NSValue valueWithRange:NSMakeRange(col_index, MAX(1, data->details->column_span))];

    if ([attribute isEqualToString:@"AXRowIndexRange"]) {
        auto const* row_data = _manager->node(data->parent_id);
        if (!row_data)
            return [NSValue valueWithRange:NSMakeRange(0, MAX(1, data->details->row_span))];
        LadybirdAccessibilityElement* rowElement = [_view accessibilityElementForNodeID:row_data->id];
        int row_index = [[rowElement rowIndex] intValue];
        return [NSValue valueWithRange:NSMakeRange(row_index, MAX(1, data->details->row_span))];
    }

    return nil;
}

- (NSArray*)accessibilityParameterizedAttributeNames
{
    static NSArray* baseParamAttributes = @[
        @"AXUIElementsForSearchPredicate",
        @"AXUIElementCountForSearchPredicate",
        @"AXIndexForChildUIElement",
    ];

    // Text-marker parameterized attributes belong only on the document root element.
    static NSArray* documentParamAttributes = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        documentParamAttributes = [baseParamAttributes arrayByAddingObjectsFromArray:@[
            @"AXNextTextMarkerForTextMarker",
            @"AXPreviousTextMarkerForTextMarker",
            @"AXUIElementForTextMarker",
            @"AXTextMarkerRangeForUIElement",
            @"AXLengthForTextMarkerRange",
            @"AXStringForTextMarkerRange",
            @"AXAttributedStringForTextMarkerRange",
            @"AXTextMarkerForPosition",
        ]];
    });

    auto const* data = [self nodeData];
    if (data && data->role.view() == "document"sv)
        return documentParamAttributes;
    if (data && data->details->text_control_selection_utf16.has_value())
        return [baseParamAttributes arrayByAddingObjectsFromArray:@[ NSAccessibilityStringForRangeParameterizedAttribute, NSAccessibilityBoundsForRangeParameterizedAttribute ]];
    return baseParamAttributes;
}

- (NSValue*)boundsForRange:(NSRange)range text:(NSString*)text node:(WebView::AccessibilityNodeData const&)data
{
    auto const& geometry = *data.text_geometry;
    auto heights = geometry.line_heights();
    auto tops = geometry.line_tops();
    if (heights.is_empty() || geometry.line_end_x.size() != heights.size())
        return nil;

    auto value = WebView::ns_string_to_utf16_string(text);
    auto start = value.utf16_view().code_point_offset_of(range.location);
    auto end = value.utf16_view().code_point_offset_of(NSMaxRange(range));
    if (end > geometry.character_count())
        return nil;

    auto origin = _manager->bounds_in_viewport(data).location() + data.details->text_control_origin;
    NSRect bounds = NSZeroRect;
    for (auto offset = start;; ++offset) {
        auto line = geometry.line_of(offset);
        auto x = offset == geometry.character_count() ? geometry.line_end_x[line] : geometry.character_offset(offset).x();
        auto next_x = x;
        if (start != end) {
            next_x = offset + 1 < geometry.character_count() && geometry.line_of(offset + 1) == line
                ? geometry.character_offset(offset + 1).x()
                : geometry.line_end_x[line];
        }
        auto rect = NSMakeRect(origin.x() + static_cast<CGFloat>(min(x, next_x)), origin.y() + static_cast<CGFloat>(tops[line]),
            max(1.0, fabs(static_cast<CGFloat>(next_x) - x)), heights[line]);
        bounds = offset == start ? rect : NSUnionRect(bounds, rect);
        if (offset + 1 >= end)
            break;
    }
    return [NSValue valueWithRect:[_view accessibilityScreenRectForViewRect:bounds]];
}

- (id)accessibilityAttributeValue:(NSString*)attribute forParameter:(id)parameter
{
    if (!_manager)
        return nil;

    if ([attribute isEqualToString:NSAccessibilityStringForRangeParameterizedAttribute]
        || [attribute isEqualToString:NSAccessibilityBoundsForRangeParameterizedAttribute]) {
        auto const* data = [self nodeData];
        if (!data || !data->details->text_control_selection_utf16.has_value())
            return nil;
        NSString* text = nsStringFromAK(data->details->value) ?: @"";
        auto range = textRange(parameter, text.length);
        if (!range.has_value())
            return nil;
        if ([attribute isEqualToString:NSAccessibilityBoundsForRangeParameterizedAttribute])
            return [self boundsForRange:*range text:text node:*data];
        return [text substringWithRange:*range];
    }

    if ([attribute isEqualToString:@"AXUIElementsForSearchPredicate"] ||
        [attribute isEqualToString:@"AXUIElementCountForSearchPredicate"]) {
        // The count variant is "AXUIElementCountForSearchPredicate". Its name ends with "Predicate", not "Count" — so a
        // hasSuffix:@"Count" check (the obvious-looking shortcut) silently misses it, and the count branch never fires.
        // So, use isEqualToString explicitly.
        bool wantsCount = [attribute isEqualToString:@"AXUIElementCountForSearchPredicate"];

        if (![parameter isKindOfClass:[NSDictionary class]])
            return wantsCount ? @0 : @[];

        NSDictionary* pred = (NSDictionary*)parameter;
        NSString* directionStr = pred[@"AXDirection"];
        id startEl = pred[@"AXStartElement"];
        NSNumber* limitNum = pred[@"AXResultsLimit"];
        int limit = limitNum ? [limitNum intValue] : -1;
        bool forward = ![directionStr isEqualToString:@"AXDirectionPrevious"];

        // Build flat depth-first list of all non-ignored elements within this element's subtree.
        NSMutableArray* allElements = [NSMutableArray array];
        auto const* selfData = [self nodeData];
        if (!selfData)
            return wantsCount ? @0 : @[];

        // Depth-first traversal collecting non-ignored elements.
        Vector<i64> stack;
        // Push children in reverse, so first child is processed first.
        for (int i = static_cast<int>(selfData->child_ids.size()) - 1; i >= 0; --i)
            stack.append(selfData->child_ids[i]);

        while (!stack.is_empty()) {
            i64 nid = stack.take_last();
            auto const* node = _manager->node(nid);
            if (!node)
                continue;
            bool ignored = is_ignored_role(node->role.view(), node->name);
            if (!ignored)
                [allElements addObject:[_view accessibilityElementForNodeID:nid]];
            // Only descend into children of container elements. Leaf-like roles (links, buttons, headings) have their
            // text content in their accessible name already.
            auto node_role = node->role.view();
            if (ignored || !is_navigation_leaf_role(node_role)) {
                for (int i = static_cast<int>(node->child_ids.size()) - 1; i >= 0; --i)
                    stack.append(node->child_ids[i]);
            }
        }

        NSInteger startIdx = -1;
        if (startEl && [startEl isKindOfClass:[LadybirdAccessibilityElement class]]) {
            i64 startID = ((LadybirdAccessibilityElement*)startEl).nodeID;
            for (NSInteger i = 0; i < static_cast<NSInteger>([allElements count]); i++) {
                id el = allElements[i];
                if ([el isKindOfClass:[LadybirdAccessibilityElement class]]
                    && ((LadybirdAccessibilityElement*)el).nodeID == startID) {
                    startIdx = i;
                    break;
                }
            }
        }

        // When navigating forward past a container element, skip its descendants to avoid re-traversing them. In
        // pre-order DFS, descendants form a contiguous block right after their ancestor.
        NSInteger effectiveStart = startIdx;
        if (forward && startIdx >= 0
            && startEl && [startEl isKindOfClass:[LadybirdAccessibilityElement class]]) {
            i64 startID = ((LadybirdAccessibilityElement*)startEl).nodeID;
            for (NSInteger i = startIdx + 1; i < static_cast<NSInteger>([allElements count]); i++) {
                id el = allElements[i];
                if (![el isKindOfClass:[LadybirdAccessibilityElement class]])
                    break;
                i64 elID = ((LadybirdAccessibilityElement*)el).nodeID;
                // Walk up the parent chain to check if this is a descendant.
                bool descendant = false;
                auto const* n = _manager->node(elID);
                while (n && n->parent_id != -1) {
                    if (n->parent_id == startID) {
                        descendant = true;
                        break;
                    }
                    n = _manager->node(n->parent_id);
                }
                if (!descendant)
                    break;
                effectiveStart = i;
            }
        }

        NSMutableArray* results = [NSMutableArray array];
        if (forward) {
            for (NSInteger i = effectiveStart + 1;
                i < static_cast<NSInteger>([allElements count]) && (limit < 0 || static_cast<int>([results count]) < limit);
                i++)
                [results addObject:allElements[i]];
        } else {
            // With no start element (or one the tree no longer holds), startIdx is -1 and the search runs from the end,
            // as Blink (OneShotAccessibilityTreeSearch::SearchByIteratingOverChildren starts a BACKWARDS search at the
            // last child) and WebKit (AXSearchManager takes every child when no start object is given) do.
            NSInteger backwardStart = startIdx >= 0 ? startIdx - 1 : static_cast<NSInteger>([allElements count]) - 1;
            for (NSInteger i = backwardStart;
                i >= 0 && (limit < 0 || static_cast<int>([results count]) < limit);
                i--)
                [results addObject:allElements[i]];
        }

        if (wantsCount)
            return @([results count]);
        return results;
    }

    if ([attribute isEqualToString:@"AXIndexForChildUIElement"]) {
        NSArray* children = [self accessibilityAttributeValue:NSAccessibilityChildrenAttribute];
        NSUInteger idx = [children indexOfObjectIdenticalTo:parameter];
        if (idx != NSNotFound)
            return @(idx);
        return nil;
    }

    if ([attribute isEqualToString:@"AXUIElementForTextMarker"]) {
        auto md = dataFromTextMarker((__bridge AXTextMarkerRef)parameter);
        return md.node_id != -1 ? [_view accessibilityElementForNodeID:md.node_id] : nil;
    }

    if ([attribute isEqualToString:@"AXNextTextMarkerForTextMarker"]) {
        auto md = dataFromTextMarker((__bridge AXTextMarkerRef)parameter);
        if (md.node_id == -1)
            return nil;
        auto const* node = _manager->node(md.node_id);
        if (!node || node->role.view() != "text leaf"sv)
            return nil;

        i32 text_len = codePointCount(node->name.bytes_as_string_view());
        if (md.offset + 1 < text_len)
            return CFBridgingRelease(createTextMarker(md.node_id, md.offset + 1));

        // Move to the next text leaf.
        auto leaves = _manager->text_leaves_in_order();
        for (size_t i = 0; i < leaves.size(); i++) {
            if (leaves[i] == md.node_id && i + 1 < leaves.size())
                return CFBridgingRelease(createTextMarker(leaves[i + 1], 0));
        }
        return nil;
    }

    if ([attribute isEqualToString:@"AXPreviousTextMarkerForTextMarker"]) {
        auto md = dataFromTextMarker((__bridge AXTextMarkerRef)parameter);
        if (md.node_id == -1)
            return nil;

        if (md.offset > 0)
            return CFBridgingRelease(createTextMarker(md.node_id, md.offset - 1));

        // Move to the previous text leaf's last character.
        auto leaves = _manager->text_leaves_in_order();
        for (size_t i = 0; i < leaves.size(); i++) {
            if (leaves[i] == md.node_id && i > 0) {
                auto const* prev = _manager->node(leaves[i - 1]);
                if (prev) {
                    i32 len = codePointCount(prev->name.bytes_as_string_view());
                    return CFBridgingRelease(createTextMarker(leaves[i - 1], MAX(0, len - 1)));
                }
            }
        }
        return nil;
    }

    if ([attribute isEqualToString:@"AXTextMarkerRangeForUIElement"]) {
        auto const* data = [self nodeData];
        if (!data)
            return nil;

        auto leaves = _manager->text_leaves_in_order();
        i64 first_leaf = -1, last_leaf = -1;

        for (auto leaf_id : leaves) {
            // Check if this leaf is a descendant of the element.
            auto const* n = _manager->node(leaf_id);
            while (n) {
                if (n->id == data->id) {
                    if (first_leaf == -1)
                        first_leaf = leaf_id;
                    last_leaf = leaf_id;
                    break;
                }
                if (n->parent_id == -1)
                    break;
                n = _manager->node(n->parent_id);
            }
        }

        if (first_leaf == -1)
            first_leaf = last_leaf = data->id;

        auto start = createTextMarker(first_leaf, 0);
        i32 end_offset = 0;
        if (last_leaf != -1) {
            auto const* last = _manager->node(last_leaf);
            if (last)
                end_offset = codePointCount(last->name.bytes_as_string_view());
        }
        auto end = createTextMarker(last_leaf, end_offset);
        auto range = AXTextMarkerRangeCreate(kCFAllocatorDefault, start, end);
        CFRelease(start);
        CFRelease(end);
        return CFBridgingRelease(range);
    }

    if ([attribute isEqualToString:@"AXStringForTextMarkerRange"]
        || [attribute isEqualToString:@"AXAttributedStringForTextMarkerRange"]
        || [attribute isEqualToString:@"AXLengthForTextMarkerRange"]) {
        AXTextMarkerRangeRef range = (__bridge AXTextMarkerRangeRef)parameter;
        if (!range)
            return [attribute isEqualToString:@"AXLengthForTextMarkerRange"] ? @0 : @"";

        AXTextMarkerRef startMarker = AXTextMarkerRangeCopyStartMarker(range);
        AXTextMarkerRef endMarker = AXTextMarkerRangeCopyEndMarker(range);
        auto startData = dataFromTextMarker(startMarker);
        auto endData = dataFromTextMarker(endMarker);
        if (startMarker)
            CFRelease(startMarker);
        if (endMarker)
            CFRelease(endMarker);

        if (startData.node_id == -1 || endData.node_id == -1)
            return [attribute isEqualToString:@"AXLengthForTextMarkerRange"] ? @0 : @"";

        // Collect text between start and end markers.
        NSMutableString* result = [NSMutableString string];
        // The length answer counts code points, the unit every marker offset is in. [result length] would count UTF-16
        // code units instead, one more per character outside the BMP than the markers step through.
        i32 code_point_count = 0;
        auto leaves = _manager->text_leaves_in_order();
        bool collecting = false;

        // Append the [start_char, end_char) code-point sub-range of a UTF-8 leaf, converting to a byte range first.
        // Slicing on raw code-point offsets would split a multi-byte character (e.g. in "caf\u00e9" or an emoji) and
        // produce invalid UTF-8, making initWithBytes return nil and appendString: throw. The AT-supplied offsets may
        // be reversed or out of range, so order and clamp them; an omitted end means "to the end of the leaf".
        auto appendSlice = [result, &code_point_count](StringView text, i32 start_char, Optional<i32> end_char_opt = {}) {
            auto view = Utf8View { text };
            auto char_count = static_cast<i32>(view.length());
            auto start = clamp(start_char, 0, char_count);
            auto end = clamp(end_char_opt.value_or(char_count), 0, char_count);
            if (end < start)
                swap(start, end);
            auto byte_start = view.byte_offset_of(start);
            auto byte_end = view.byte_offset_of(end);
            auto slice = text.substring_view(byte_start, byte_end - byte_start);
            NSString* ns = [[NSString alloc] initWithBytes:slice.characters_without_null_termination()
                                                    length:slice.length()
                                                  encoding:NSUTF8StringEncoding];
            if (ns) {
                [result appendString:ns];
                code_point_count += end - start;
            }
        };

        for (auto leaf_id : leaves) {
            auto const* leaf = _manager->node(leaf_id);
            if (!leaf)
                continue;

            auto text = leaf->name.bytes_as_string_view();
            if (leaf_id == startData.node_id && leaf_id == endData.node_id) {
                appendSlice(text, startData.offset, endData.offset);
                break;
            }

            if (leaf_id == startData.node_id) {
                collecting = true;
                appendSlice(text, startData.offset);
                continue;
            }

            if (leaf_id == endData.node_id) {
                appendSlice(text, 0, endData.offset);
                break;
            }

            if (collecting)
                appendSlice(text, 0);
        }

        if ([attribute isEqualToString:@"AXLengthForTextMarkerRange"])
            return @(code_point_count);
        if ([attribute isEqualToString:@"AXAttributedStringForTextMarkerRange"])
            return [[NSAttributedString alloc] initWithString:result];
        return result;
    }

    if ([attribute isEqualToString:@"AXTextMarkerForPosition"]) {
        if (![parameter isKindOfClass:[NSValue class]])
            return nil;
        NSPoint screenPoint = [parameter pointValue];
        NSRect viewRect = [_view accessibilityViewRectForScreenPoint:screenPoint];
        auto point = Gfx::IntPoint {
            static_cast<int>(viewRect.origin.x),
            static_cast<int>(viewRect.origin.y)
        };

        auto const* hit = _manager->hit_test(point);
        if (!hit)
            return nil;

        // Walk up past ignored elements.
        while (hit && is_ignored_role(hit->role.view(), hit->name)) {
            if (hit->parent_id == -1)
                return nil;
            hit = _manager->node(hit->parent_id);
        }

        if (hit && hit->role.view() == "text leaf"sv)
            return CFBridgingRelease(createTextMarker(hit->id, 0));

        // If we hit a non-text element, find its first text-leaf descendant.
        if (hit) {
            auto leaves = _manager->text_leaves_in_order();
            for (auto leaf_id : leaves) {
                auto const* leaf = _manager->node(leaf_id);
                if (!leaf)
                    continue;
                // Check if this leaf is a descendant of hit.
                auto const* n = leaf;
                while (n) {
                    if (n->id == hit->id)
                        return CFBridgingRelease(createTextMarker(leaf_id, 0));
                    if (n->parent_id == -1)
                        break;
                    n = _manager->node(n->parent_id);
                }
            }
        }
        return nil;
    }

    return nil;
}

- (BOOL)accessibilityIsAttributeSettable:(NSString*)attribute
{
    if ([attribute isEqualToString:NSAccessibilityFocusedAttribute])
        return YES;
    auto const* data = [self nodeData];
    if (!data || !data->details->text_control_selection_utf16.has_value() || data->is_disabled)
        return NO;
    if ([attribute isEqualToString:NSAccessibilitySelectedTextRangeAttribute])
        return YES;
    return data->is_editable
        && ([attribute isEqualToString:NSAccessibilitySelectedTextAttribute] || [attribute isEqualToString:NSAccessibilityValueAttribute]);
}

- (void)accessibilitySetValue:(id)value forAttribute:(NSString*)attribute
{
    if (![self accessibilityIsAttributeSettable:attribute])
        return;
    if ([attribute isEqualToString:NSAccessibilityFocusedAttribute]) {
        if ([value boolValue])
            [_view performAccessibilityAction:@"focus" forNodeID:_nodeID];
    } else if ([attribute isEqualToString:NSAccessibilitySelectedTextRangeAttribute]) {
        NSString* text = nsStringFromAK([self nodeData]->details->value) ?: @"";
        auto range = textRange(value, text.length);
        if (!range.has_value() || NSMaxRange(*range) > NumericLimits<u32>::max())
            return;
        WebView::AccessibilityTextRange selection { static_cast<u32>(range->location), static_cast<u32>(NSMaxRange(*range)) };
        [_view performAccessibilityAction:@"set_text_selection" forNodeID:_nodeID value:selection];
    } else if ([value isKindOfClass:[NSString class]]) {
        auto* action = [attribute isEqualToString:NSAccessibilityValueAttribute] ? @"set_text" : @"replace_selected_text";
        [_view performAccessibilityAction:action forNodeID:_nodeID value:WebView::ns_string_to_utf16_string(value)];
    }
}

- (NSArray*)accessibilityActionNames
{
    auto const* data = [self nodeData];
    if (!data)
        return @[];

    auto role = data->role.view();
    if (role == "button"sv || role == "link"sv || role == "checkbox"sv
        || role == "radio"sv || role == "menuitem"sv || role == "tab"sv)
        return @[ NSAccessibilityPressAction ];

    return @[];
}

- (NSString*)accessibilityActionDescription:(NSString*)action
{
    return NSAccessibilityActionDescription(action);
}

- (void)accessibilityPerformAction:(NSString*)action
{
    if ([action isEqualToString:NSAccessibilityPressAction])
        [_view performAccessibilityAction:@"press" forNodeID:_nodeID];
}

- (id)accessibilityHitTest:(NSPoint)screenPoint
{
    if (!_manager)
        return nil;

    NSRect viewRect = [_view accessibilityViewRectForScreenPoint:screenPoint];
    auto point = Gfx::IntPoint { static_cast<int>(viewRect.origin.x), static_cast<int>(viewRect.origin.y) };

    auto const* hit = _manager->hit_test(point);
    if (!hit)
        return self;

    // Walk up past ignored elements to return a non-ignored one.
    while (hit && is_ignored_role(hit->role.view(), hit->name)) {
        if (hit->parent_id == -1)
            return self;
        hit = _manager->node(hit->parent_id);
    }

    if (hit)
        return [_view accessibilityElementForNodeID:hit->id];
    return self;
}

#pragma mark - Modern NSAccessibility property overrides

// The accessibility system may query via the "modern" property API rather than the "informal" protocol. These delegate
// to accessibilityAttributeValue.

- (NSAccessibilityRole)accessibilityRole
{
    return [self accessibilityAttributeValue:NSAccessibilityRoleAttribute];
}

- (NSAccessibilitySubrole)accessibilitySubrole
{
    return [self accessibilityAttributeValue:NSAccessibilitySubroleAttribute];
}

- (NSString*)accessibilityRoleDescription
{
    return [self accessibilityAttributeValue:NSAccessibilityRoleDescriptionAttribute];
}

- (NSString*)accessibilityLabel
{
    return [self accessibilityAttributeValue:NSAccessibilityDescriptionAttribute];
}

- (NSString*)accessibilityTitle
{
    return [self accessibilityAttributeValue:NSAccessibilityTitleAttribute];
}

- (id)accessibilityValue
{
    return [self accessibilityAttributeValue:NSAccessibilityValueAttribute];
}

- (NSString*)accessibilityHelp
{
    return [self accessibilityAttributeValue:NSAccessibilityHelpAttribute];
}

- (id)accessibilityParent
{
    return [self accessibilityAttributeValue:NSAccessibilityParentAttribute];
}

- (NSArray*)accessibilityChildren
{
    return [self accessibilityAttributeValue:NSAccessibilityChildrenAttribute];
}

- (NSRect)accessibilityFrame
{
    NSValue* pos = [self accessibilityAttributeValue:NSAccessibilityPositionAttribute];
    NSValue* size = [self accessibilityAttributeValue:NSAccessibilitySizeAttribute];
    if (!pos || !size)
        return NSZeroRect;
    return NSMakeRect([pos pointValue].x, [pos pointValue].y,
        [size sizeValue].width, [size sizeValue].height);
}

- (BOOL)isAccessibilityFocused
{
    return [[self accessibilityAttributeValue:NSAccessibilityFocusedAttribute] boolValue];
}

- (BOOL)isAccessibilitySelected
{
    return [[self accessibilityAttributeValue:@"AXSelected"] boolValue];
}

- (BOOL)isAccessibilityEnabled
{
    return [[self accessibilityAttributeValue:NSAccessibilityEnabledAttribute] boolValue];
}

- (NSArray*)accessibilityChildrenInNavigationOrder
{
    return [self accessibilityChildren];
}

- (BOOL)isAccessibilityElement
{
    return ![self accessibilityIsIgnored];
}

- (id)accessibilityWindow
{
    return [_view window];
}

- (id)accessibilityTopLevelUIElement
{
    return [_view window];
}

- (NSURL*)accessibilityURL
{
    return [self accessibilityAttributeValue:NSAccessibilityURLAttribute];
}

@end

#pragma clang diagnostic pop
