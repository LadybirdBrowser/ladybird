/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include "AccessibilityInterface.h"
#include "StringUtils.h"
#include "WebContentView.h"

#include <AK/AllOf.h>
#include <AK/Utf16View.h>
#include <AK/Utf8View.h>
#include <AK/Vector.h>

#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebView/AccessibilityTreeManager.h>

#include <QAccessible>
#include <QWidget>

namespace Ladybird {

// Factory function — Qt calls this to get the accessible interface for any QObject.
QAccessibleInterface* accessibility_factory(QString const& class_name, QObject* object)
{
    if (class_name == QStringLiteral("Ladybird::WebContentView")) {
        if (auto* view = qobject_cast<WebContentView*>(object))
            return new WebContentViewAccessible(view);
    }
    return nullptr;
}

// WebContentViewAccessible bridges WebContentView into the Qt accessibility tree.

WebContentViewAccessible::WebContentViewAccessible(WebContentView* view)
    : QAccessibleWidget(view, QAccessible::Grouping)
{
}

int WebContentViewAccessible::childCount() const
{
    auto* view = static_cast<WebContentView*>(widget());
    if (!view || !view->m_accessibility_manager || view->m_accessibility_manager->is_empty())
        return 0;
    return 1; // The document root.
}

QAccessibleInterface* WebContentViewAccessible::child(int index) const
{
    if (index != 0)
        return nullptr;
    auto* view = static_cast<WebContentView*>(widget());
    if (!view || !view->m_accessibility_manager)
        return nullptr;
    auto const* root = view->m_accessibility_manager->root();
    if (!root)
        return nullptr;
    return view->accessibility_interface_for_node(root->id);
}

QAccessibleInterface* WebContentViewAccessible::focusChild() const
{
    auto* root_child = child(0);
    if (!root_child)
        return nullptr;
    return root_child->focusChild();
}

int WebContentViewAccessible::indexOfChild(QAccessibleInterface const* iface) const
{
    auto* root_child = child(0);
    if (root_child && root_child == iface)
        return 0;
    return -1;
}

QAccessible::Role WebContentViewAccessible::role() const
{
    return QAccessible::Grouping;
}

#if defined(Q_OS_WIN)
QAccessibleInterface* WebContentViewAccessible::childAt(int x, int y) const
{
    auto* view = static_cast<WebContentView*>(widget());
    if (!view || !view->m_accessibility_manager || view->m_accessibility_manager->is_empty())
        return nullptr;

    auto const& manager = *view->m_accessibility_manager;
    auto position = view->mapFromGlobal(QPoint(x, y));
    auto zoom = view->zoom_level();
    auto const* node = manager.hit_test({ qRound(position.x() / zoom), qRound(position.y() / zoom) });
    while (node && node->parent_id != -1 && !AccessibilityInterface::is_exposed(node) && !AccessibilityInterface::is_exposed_text_leaf(manager, *node))
        node = manager.node(node->parent_id);
    if (!node)
        node = manager.root();
    if (!node)
        return nullptr;
    return view->accessibility_interface_for_node(node->id);
}
#endif

static bool is_ignored_role(Utf16View role, String const& name)
{
    // Generic containers without a name (div, span, etc.) add no meaning — and cluttering Orca's tree with them hurts
    // navigation. Paragraphs must *not* be ignored: Orca relies on the PARAGRAPH role being present in the AT-SPI2 tree
    // for is_text_block_element() and for sentence-extension logic during Say All. If we ignore paragraphs, their
    // text-leaf children bubble up and Orca sees them as Role.LABEL — which isn't a text_block_element — and sentence
    // extension then walks across paragraph boundaries undesirably pulling in everything up to the nearest heading.
    return role == "generic"sv && name.is_empty();
}

// An ARIA grid or treegrid is a table to the AT, as a table element is: Blink's IsTableLike() and WebKit's
// isTableRole() take grid and treegrid along with table, and Gecko's role map types both eTable. Qt has no tree-table
// role (QAccessible::Role), so a treegrid is a Table here too, where WebKit and Gecko give AT-SPI a tree table.
static bool is_table_container_role(Utf16View role)
{
    return role == "table"sv || role == "grid"sv || role == "treegrid"sv;
}

// A text control holds its own text (its value) rather than text-leaf children: an input or a textarea (role textbox
// or searchbox), a password field, or a combobox the user can type into.
static bool is_text_control(WebView::AccessibilityNodeData const& data)
{
    auto role = data.role.view();
    return role == "textbox"sv || role == "searchbox"sv || data.is_password
        || (role == "combobox"sv && data.is_editable);
}

// This gets roles that Orca (and other AT-SPI2 clients) read as whole units via Atspi.Text. When the container has
// embedded children (e.g. a link inside a list item), Atspi.Text by itself only carries U+FFFC object-replacement
// markers; expanding those requires the Atspi.Hypertext interface, which Qt's built-in AT-SPI2 bridge doesn't
// implement. So, to keep screen-reader speech complete for those container-as-unit reads, we flatten descendant text
// directly into the returned string. Finer-grained hypertext navigation (arrow-key caret movement across a paragraph
// with a link, etc.) still runs on the general code path that preserves the U+FFFCs.
static bool is_leaf_like_container_role(Utf16View role)
{
    return role == "link"sv
        || role == "button"sv
        || role == "heading"sv
        || role == "img"sv
        || role == "image"sv
        || role == "menuitem"sv
        || role == "tab"sv
        || role == "checkbox"sv
        || role == "radio"sv
        || role == "listitem"sv;
}

AccessibilityInterface::AccessibilityInterface(i64 node_id, WebView::AccessibilityTreeManager const* manager, WebContentView* view)
    : m_node_id(node_id)
    , m_manager(manager)
    , m_view(view)
{
    // Qt's bridge requires a non-null QObject* from object(). This interface owns it outright (no parent), so
    // ~AccessibilityInterface deletes it and it never leaks as a child of the view.
    m_object = new QObject;

    m_id = QAccessible::registerAccessibleInterface(this);
}

AccessibilityInterface::~AccessibilityInterface()
{
    delete m_object;
}

WebView::AccessibilityNodeData const* AccessibilityInterface::node_data() const
{
    return m_manager->node(m_node_id);
}

bool AccessibilityInterface::is_ignored(WebView::AccessibilityNodeData const* data) const
{
    if (!data)
        return true;
    return is_ignored_role(data->role.view(), data->name);
}

// The ordered unignored children of node_id, with ignored generic containers flattened recursively so their unignored
// descendants are promoted to this level. This single traversal defines the hypertext offset space: build_hypertext(),
// characterRect(), and append_offset_ys() all walk it, so their offsets stay aligned.
static void gather_unignored_children(WebView::AccessibilityTreeManager const* manager, i64 node_id, QList<i64>& out)
{
    auto const* data = manager->node(node_id);
    if (!data)
        return;

    for (auto child_id : data->child_ids) {
        auto const* child_data = manager->node(child_id);
        if (!child_data)
            continue;

        if (is_ignored_role(child_data->role.view(), child_data->name))
            gather_unignored_children(manager, child_id, out);
        else
            out.append(child_id);
    }
}

void AccessibilityInterface::collect_unignored_children(i64 node_id, QList<i64>& out) const
{
    gather_unignored_children(m_manager, node_id, out);
}

// Hide text-leaf children from AT-SPI2 — matching Firefox's EmbeddedObjCollector pattern.
//
// We expose two kinds of containers:
//
//   - Leaf-like containers (listitem, link, heading, button, etc.) flatten descendant text into their own Atspi.Text
//     via flatten_descendant_text() - so text-leaf children are already reachable through the parent's text content.
//
//   - Hypertext-exposing containers (paragraph, section, etc.) expose the descendant text interleaved with U+FFFC
//     markers for embedded objects via build_hypertext() — so text-leaf children are likewise reachable through the
//     parent's own Atspi.Text.
//
// In both cases, re-exposing text-leaves as AT-SPI2 children makes AT clients (Orca's flat review in particular) walk
// in and produce duplicate zones covering text already covered by the parent's own zones. So we hide text-leaf children
// and keep embedded objects (links, images, etc.). Those remain reachable for structural navigation and DOM focus.
void AccessibilityInterface::collect_exposed_children(i64 node_id, QList<i64>& out) const
{
    QList<i64> raw;
    collect_unignored_children(node_id, raw);

    for (auto child_id : raw) {
        auto const* child_data = m_manager->node(child_id);
        if (!child_data)
            continue;
        if (child_data->role.view() == "text leaf"sv) {
#if defined(Q_OS_WIN)
            if (is_exposed_text_leaf(*m_manager, *child_data))
                out.append(child_id);
#endif
            continue;
        }
        out.append(child_id);
    }
}

QList<i64> const& AccessibilityInterface::exposed_children() const
{
    if (m_exposed_children_generation != m_manager->generation()) {
        m_exposed_children.clear();
        m_exposed_child_indexes.clear();
        collect_exposed_children(m_node_id, m_exposed_children);
        m_exposed_children_generation = m_manager->generation();
    }
    return m_exposed_children;
}

i64 AccessibilityInterface::find_unignored_parent(i64 node_id) const
{
    auto const* data = m_manager->node(node_id);
    if (!data)
        return -1;

    i64 parent_id = data->parent_id;
    while (parent_id != -1) {
        auto const* parent_data = m_manager->node(parent_id);
        if (!parent_data)
            return -1;
        if (!is_ignored(parent_data))
            return parent_id;
        parent_id = parent_data->parent_id;
    }
    return -1;
}

bool AccessibilityInterface::is_exposed(WebView::AccessibilityNodeData const* data)
{
    return data && !is_unnamed_container(*data) && data->role.view() != "text leaf"sv;
}

bool AccessibilityInterface::is_unnamed_container(WebView::AccessibilityNodeData const& data)
{
    return is_ignored_role(data.role.view(), data.name);
}

#if defined(Q_OS_WIN)
bool AccessibilityInterface::is_exposed_text_leaf(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& data)
{
    if (data.role.view() != "text leaf"sv || data.name.bytes_as_string_view().is_whitespace())
        return false;
    auto const* container = manager.node(data.parent_id);
    while (container && is_unnamed_container(*container))
        container = manager.node(container->parent_id);
    if (!container || is_text_control(*container))
        return false;
    return !is_leaf_like_container_role(container->role.view()) || container->name.is_empty();
}
#endif

// QAccessibleInterface

bool AccessibilityInterface::isValid() const
{
    return m_manager && node_data() != nullptr;
}

QObject* AccessibilityInterface::object() const
{
    return m_object;
}

QAccessibleInterface* AccessibilityInterface::childAt(int x, int y) const
{
    for (int i = 0; i < childCount(); ++i) {
        auto* iface = child(i);
        if (iface && iface->rect().contains(x, y))
            return iface;
    }
    return nullptr;
}

void* AccessibilityInterface::interface_cast(QAccessible::InterfaceType type)
{
    switch (type) {
    case QAccessible::ValueInterface: {
        auto const* data = node_data();
        if (data && data->role == "slider"sv && data->details->value_numeric.has_value())
            return static_cast<QAccessibleValueInterface*>(this);
        break;
    }
    case QAccessible::ActionInterface: {
        // Every node advertises setFocus (see actionNames), so every node must expose the Action interface — not just
        // the press-able roles — or Qt can't reach the advertised action.
        if (!node_data())
            break;
        return static_cast<QAccessibleActionInterface*>(this);
    }
    case QAccessible::TextInterface: {
        auto const* data = node_data();
        if (!data)
            break;
        auto role = data->role.view();
        // Important: We deliberately exclude the list role (the container, not the list items) from any of the
        // conditions we check below — because it actually must *not* have a Text interface. Otherwise, Orca will skip
        // the list entirely during Say All iteration. That's because (1) the Text would be just U+FFFC per listitem,
        // and (2) Orca can't expand that without a Hypertext interface — *which Qt's AT-SPI2 bridge doesn't give us*.
        // And so when Orca sees that, it'll treat find_next_caret_in_order on the list as "text object with
        // unexpandable markers" — and that's what leads to Orca skipping the list entirely during Say All iteration.
        if (role == "text leaf"sv)
            return static_cast<QAccessibleTextInterface*>(this); // Text leaves always have Text.
        // A text control always has Text, whatever it holds. An unlabeled field that's still empty has no name and no
        // hypertext, so the checks below would leave it without the interface until the user typed into it, and Orca
        // would have no text object for caret tracking or typing echo on the first keystrokes — while Gecko (every
        // HyperTextAccessible gets MAI_INTERFACE_TEXT, an entry included) and Blink (AXPlatformNodeAuraLinux::
        // GetGTypeInterfaceMask() gives a text field AtkText from its role) expose it unconditionally.
        if (is_text_control(*data))
            return static_cast<QAccessibleTextInterface*>(this);
        if (role == "link"sv || role == "button"sv || role == "heading"sv
            || role == "img"sv || role == "image"sv || role == "menuitem"sv
            || role == "tab"sv || role == "checkbox"sv || role == "radio"sv
            || role == "listitem"sv)
            return static_cast<QAccessibleTextInterface*>(this);
        // Text block containers need a Text interface so that Orca's is_text_block_element heuristic matches;
        // otherwise, supports_text() returns False — and its sentence-contents extension walks across paragraph
        // boundaries looking for a text-block-element to stop at. Unlike leaf-like containers, these are *not* in
        // is_leaf_like_container_role — so build_hypertext uses the general code path (text-leaf children inline;
        // embedded objects as U+FFFC).
        if (role == "paragraph"sv)
            return static_cast<QAccessibleTextInterface*>(this);
        // Any other named elements with no children.
        if (!data->name.is_empty() && childCount() == 0)
            return static_cast<QAccessibleTextInterface*>(this);
        // An unnamed container such as an article or blockquote with direct text matches none of the conditions above,
        // yet collect_exposed_children strips its text-leaf children (they stay reachable through this node's own
        // hypertext). Without a Text interface, that text would be exposed nowhere. Grant Text when build_hypertext()
        // carries real textual content — but never when it holds only U+FFFC embedded-object markers (a list of
        // listitems, a row of links). That's for the same reason the list role is excluded above: Orca skips a
        // marker-only text object it can't expand.
        if (hypertext_has_real_text())
            return static_cast<QAccessibleTextInterface*>(this);
        break;
    }
    case QAccessible::TableInterface: {
        auto const* data = node_data();
        if (data && is_table_container_role(data->role.view()))
            return static_cast<QAccessibleTableInterface*>(this);
        break;
    }
    case QAccessible::TableCellInterface: {
        auto mapped_role = role();
        if (mapped_role == QAccessible::Cell || mapped_role == QAccessible::ColumnHeader || mapped_role == QAccessible::RowHeader)
            return static_cast<QAccessibleTableCellInterface*>(this);
        break;
    }
#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
    case QAccessible::AttributesInterface:
        return static_cast<QAccessibleAttributesInterface*>(this);
#endif
    default:
        break;
    }
    return nullptr;
}

QAccessibleInterface* AccessibilityInterface::parent() const
{
    auto const* data = node_data();
    if (!data || data->parent_id == -1)
        return QAccessible::queryAccessibleInterface(m_view);

    i64 parent_id = find_unignored_parent(m_node_id);
    if (parent_id == -1)
        return QAccessible::queryAccessibleInterface(m_view);

    return m_view->accessibility_interface_for_node(parent_id);
}

QAccessibleInterface* AccessibilityInterface::child(int index) const
{
    auto const& children = exposed_children();
    if (index < 0 || index >= children.size())
        return nullptr;
    return m_view->accessibility_interface_for_node(children[index]);
}

// Qt's UIA and Cocoa bridges ask an interface for its focused descendant; the AT-SPI adaptor never does (it follows
// the Focus events WebContentView posts). The tree records which node has focus, so walk up from that node to this one
// rather than down thru every child — child() rebuilds the exposed-children list and registers an interface for each
// node it visits, which on a big page is thousands of interfaces for one question.
QAccessibleInterface* AccessibilityInterface::focusChild() const
{
    auto const* data = node_data();
    if (data && data->is_focused)
        return const_cast<AccessibilityInterface*>(this);

    auto focused_id = m_manager->focused_node_id();
    if (!focused_id.has_value())
        return nullptr;

    for (auto const* node = m_manager->node(*focused_id); node && node->parent_id != -1; node = m_manager->node(node->parent_id)) {
        if (node->parent_id == m_node_id)
            return m_view->accessibility_interface_for_node(*focused_id);
    }
    return nullptr;
}

int AccessibilityInterface::childCount() const
{
    return exposed_children().size();
}

int AccessibilityInterface::indexOfChild(QAccessibleInterface const* iface) const
{
    // Qt may pass any interface here, and expects -1 for one that isn't a child of this one.
    auto node_id = m_view->accessibility_node_id_of(iface);
    if (!node_id.has_value())
        return -1;
    auto const& children = exposed_children();
    if (m_exposed_child_indexes.isEmpty()) {
        for (int index = 0; index < children.size(); ++index)
            m_exposed_child_indexes.insert(children[index], index);
    }
    return m_exposed_child_indexes.value(*node_id, -1);
}

QString AccessibilityInterface::text(QAccessible::Text t) const
{
    auto const* data = node_data();
    if (!data)
        return {};

    auto to_qstring = [](String const& s) -> QString {
        if (s.is_empty())
            return {};
        return QString::fromUtf8(reinterpret_cast<char const*>(s.bytes().data()), s.bytes().size());
    };

    switch (t) {
    case QAccessible::Name:
        return to_qstring(data->name);
    case QAccessible::Description:
        return to_qstring(data->details->description);
    case QAccessible::Value:
        if (!data->details->value.is_empty())
            return to_qstring(data->details->value);
        if (data->heading_level > 0)
            return QString::number(data->heading_level);
        return {};
    default:
        return {};
    }
}

void AccessibilityInterface::setText(QAccessible::Text, QString const&)
{
}

// The node data's geometry is in CSS pixels, and the view shows the page at its zoom level: WebContent folds zoom
// into its device scale, the way Gecko does (nsPresContext::SetFullZoom() refreshes the app-units-per-device-pixel
// ratio that LocalAccessible::Bounds() converts with), so a CSS-pixel rect is zoom_level() times as large on the
// widget. Blink and WebKit zoom in layout instead, so their AX bounds come out zoomed already.
static QRect css_rect_to_global(WebContentView const& view, QRect css_rect)
{
    auto zoom = view.zoom_level();
    QRect local(qRound(css_rect.x() * zoom), qRound(css_rect.y() * zoom),
        qRound(css_rect.width() * zoom), qRound(css_rect.height() * zoom));
    auto global_pos = view.mapToGlobal(QPoint(local.x(), local.y()));
    return QRect(global_pos.x(), global_pos.y(), local.width(), local.height());
}

QRect AccessibilityInterface::rect() const
{
    auto const* data = node_data();
    if (!data)
        return {};

    auto bounds = m_manager->bounds_in_viewport(*data);
    return css_rect_to_global(*m_view, QRect(bounds.x(), bounds.y(), bounds.width(), bounds.height()));
}

QAccessible::Role AccessibilityInterface::map_role() const
{
    auto const* data = node_data();
    if (!data)
        return QAccessible::NoRole;

    auto role = data->role.view();

    // A password field has no ARIA role (HTML-AAM gives it none), but it's a text field to the platform: EditableText
    // with the passwordEdit state, which Qt's AT-SPI adaptor reports as ATSPI_ROLE_PASSWORD_TEXT (AtSpiAdaptor::
    // getRole) — the role Gecko (HTMLTextFieldAccessible::NativeRole), WebKit (AccessibilityObjectAtspi::effectiveRole)
    // and Blink (AXPlatformNodeAuraLinux, a protected kTextField) give it.
    if (data->is_password)
        return QAccessible::EditableText;

    if (role == "document"sv)
        return QAccessible::WebDocument;
    if (role == "button"sv)
        return QAccessible::Button;
    if (role == "link"sv)
        return QAccessible::Link;
    if (role == "heading"sv)
        return QAccessible::Heading;
    if (role == "textbox"sv)
        return QAccessible::EditableText;
    if (role == "checkbox"sv)
        return QAccessible::CheckBox;
    if (role == "radio"sv)
        return QAccessible::RadioButton;
    if (role == "combobox"sv)
        return QAccessible::ComboBox;
    if (role == "list"sv)
        return QAccessible::List;
    if (role == "listitem"sv)
        return QAccessible::ListItem;
    if (is_table_container_role(role))
        return QAccessible::Table;
    if (role == "row"sv)
        return QAccessible::Row;
    if (role == "cell"sv || role == "gridcell"sv)
        return QAccessible::Cell;
    if (role == "columnheader"sv)
        return QAccessible::ColumnHeader;
    if (role == "rowheader"sv)
        return QAccessible::RowHeader;
    if (role == "img"sv || role == "image"sv)
        return QAccessible::Graphic;
    if (role == "navigation"sv)
        return QAccessible::Section;
    if (role == "main"sv)
        return QAccessible::Section;
    if (role == "banner"sv)
        return QAccessible::Section;
    if (role == "complementary"sv)
        return QAccessible::Section;
    if (role == "contentinfo"sv)
        return QAccessible::Footer;
    if (role == "search"sv)
        return QAccessible::Section;
    if (role == "form"sv)
        return QAccessible::Form;
    if (role == "region"sv)
        return QAccessible::Section;
    if (role == "dialog"sv || role == "alertdialog"sv)
        return QAccessible::Dialog;
    if (role == "progressbar"sv)
        return QAccessible::ProgressBar;
    if (role == "slider"sv)
        return QAccessible::Slider;
    if (role == "tab"sv)
        return QAccessible::PageTab;
    if (role == "tablist"sv)
        return QAccessible::PageTabList;
    if (role == "tabpanel"sv)
        return QAccessible::Pane;
    if (role == "menu"sv)
        return QAccessible::PopupMenu;
    if (role == "menuitem"sv)
        return QAccessible::MenuItem;
    if (role == "menubar"sv)
        return QAccessible::MenuBar;
    if (role == "separator"sv)
        return QAccessible::Separator;
    if (role == "alert"sv)
        return QAccessible::AlertMessage;
    if (role == "status"sv)
        return QAccessible::StatusBar;
    if (role == "log"sv)
        return QAccessible::Section;
    // Qt has no internal-frame role (the ATK_ROLE_INTERNAL_FRAME of Gecko's OuterDocAccessible and Blink's
    // Role::kIframe), so a frame is a section: ATSPI_ROLE_SECTION, per QSpiAccessibleBridge::namesForRole().
    if (role == "iframe"sv)
        return QAccessible::Section;
    if (role == "text leaf"sv)
        return QAccessible::StaticText;
    if (role == "generic"sv)
        return QAccessible::Section;
    if (role == "article"sv)
        return QAccessible::Section;
    if (role == "figure"sv)
        return QAccessible::Section;
    if (role == "group"sv)
        return QAccessible::Grouping;
    if (role == "searchbox"sv)
        return QAccessible::EditableText;
    if (role == "paragraph"sv)
        return QAccessible::Paragraph;
    if (role == "spinbutton"sv)
        return QAccessible::SpinBox;
    if (role == "switch"sv)
        return QAccessible::CheckBox;
    if (role == "treeitem"sv)
        return QAccessible::TreeItem;
    if (role == "option"sv)
        return QAccessible::ListItem;
    if (role == "menuitemcheckbox"sv)
        return QAccessible::CheckBox;
    if (role == "menuitemradio"sv)
        return QAccessible::RadioButton;

    return QAccessible::Section;
}

QAccessible::Role AccessibilityInterface::role() const
{
    auto role = map_role();
#if defined(Q_OS_WIN)
    if (role == QAccessible::Section || role == QAccessible::Footer || role == QAccessible::Form || role == QAccessible::Row)
        return QAccessible::Grouping;
#endif
    return role;
}

QAccessible::State AccessibilityInterface::state() const
{
    QAccessible::State accessible_state;
    auto const* data = node_data();
    if (!data)
        return accessible_state;

    auto role = data->role.view();

    // Only report focusable for roles that really are keyboard-focusable. Reporting it on non-interactive elements
    // (headings, paragraphs, lists, list items, generic containers) breaks Orca heuristics; is_text_block_element
    // returns False for any focusable object — which causes sentence-contents extension to run past paragraph
    // boundaries and pull in the *entire* document.
    bool role_is_focusable = role == "button"sv
        || role == "link"sv
        || role == "textbox"sv
        || role == "searchbox"sv
        || role == "checkbox"sv
        || role == "radio"sv
        || role == "combobox"sv
        || role == "slider"sv
        || role == "spinbutton"sv
        || role == "menuitem"sv
        || role == "menuitemcheckbox"sv
        || role == "menuitemradio"sv
        || role == "tab"sv
        || role == "treeitem"sv
        || role == "option"sv
        || role == "switch"sv;
    if (role_is_focusable || data->is_editable || data->is_focused)
        accessible_state.focusable = true;
#if defined(Q_OS_WIN)
    if (data->is_focused && m_view && m_view->hasFocus())
        accessible_state.focused = true;
#else
    if (data->is_focused)
        accessible_state.focused = true;
#endif
    if (data->is_disabled)
        accessible_state.disabled = true;
    if (data->is_password)
        accessible_state.passwordEdit = true;
    // The text-editing bits Qt's AT-SPI adaptor turns into EDITABLE, READ_ONLY, MULTI_LINE and MULTISELECTABLE
    // (spiStatesFromQState()) — the states Gecko (nsStateMap.h) and Blink (AXPlatformNodeAuraLinux::GetAtkStateSet())
    // put on their entries and listboxes, and the ones Orca reads to treat a text object as an editable field: focus
    // mode, typing echo, and a read-only field announced as one. Gecko leaves read-only to the absence of EDITABLE,
    // which holds here too, since is_read_only clears is_editable.
    if (data->is_editable)
        accessible_state.editable = true;
    if (data->is_read_only)
        accessible_state.readOnly = true;
    if (data->is_multi_line)
        accessible_state.multiLine = true;
    if (data->is_multi_selectable)
        accessible_state.multiSelectable = true;

    // Only report visible/showing for the *active* tab's elements. Elements from *inactive* tabs *must* be hidden from
    // AT-SPI2 — so that Orca doesn't try to navigate to them during Say All.
    if (m_view && m_view->isVisible()) {
        accessible_state.invisible = false;
    } else {
        accessible_state.invisible = true;
        accessible_state.offscreen = true;
    }

    if (role == "link"sv)
        accessible_state.linked = true;
    if (role == "text leaf"sv)
        accessible_state.readOnly = true;

    // The node data carries these, and without them AT-SPI2 clients can't tell a ticked checkbox from an unticked one,
    // or an open disclosure from a closed one. NotApplicable means the element has no such state — so leave the
    // corresponding bits alone, rather than reporting a false negative.
    if (data->is_selected) {
        accessible_state.selected = true;
        accessible_state.selectable = true;
    }

    switch (data->checked_state) {
    case WebView::AccessibilityNodeData::CheckedState::Unchecked:
        accessible_state.checkable = true;
        break;
    case WebView::AccessibilityNodeData::CheckedState::Checked:
        accessible_state.checkable = true;
        accessible_state.checked = true;
        break;
    case WebView::AccessibilityNodeData::CheckedState::Mixed:
        accessible_state.checkable = true;
        accessible_state.checkStateMixed = true;
        break;
    case WebView::AccessibilityNodeData::CheckedState::NotApplicable:
        break;
    }

    switch (data->expanded_state) {
    case WebView::AccessibilityNodeData::ExpandedState::Collapsed:
        accessible_state.expandable = true;
        accessible_state.collapsed = true;
        break;
    case WebView::AccessibilityNodeData::ExpandedState::Expanded:
        accessible_state.expandable = true;
        accessible_state.expanded = true;
        break;
    case WebView::AccessibilityNodeData::ExpandedState::NotApplicable:
        break;
    }

    // Qt has no tri-state for pressed, so Mixed reports pressed as the closer of the two.
    switch (data->pressed_state) {
    case WebView::AccessibilityNodeData::PressedState::Pressed:
    case WebView::AccessibilityNodeData::PressedState::Mixed:
        accessible_state.pressed = true;
        break;
    case WebView::AccessibilityNodeData::PressedState::NotPressed:
    case WebView::AccessibilityNodeData::PressedState::NotApplicable:
        break;
    }

    return accessible_state;
}

// QAccessibleValueInterface

QVariant AccessibilityInterface::currentValue() const
{
    auto const* data = node_data();
    if (data && data->details->value_numeric.has_value())
        return *data->details->value_numeric;
    return {};
}

QVariant AccessibilityInterface::minimumValue() const
{
    auto const* data = node_data();
    if (data && data->details->value_minimum.has_value())
        return *data->details->value_minimum;
    return {};
}

QVariant AccessibilityInterface::maximumValue() const
{
    auto const* data = node_data();
    if (data && data->details->value_maximum.has_value())
        return *data->details->value_maximum;
    return {};
}

QVariant AccessibilityInterface::minimumStepSize() const
{
    auto const* data = node_data();
    if (data)
        return data->details->value_step.value_or(0.0);
    return {};
}

void AccessibilityInterface::setCurrentValue(QVariant const& value)
{
    bool ok = false;
    auto number = value.toDouble(&ok);
    if (ok && qIsFinite(number))
        m_view->perform_accessibility_action(m_node_id, "set_value"_string, number);
}

// QAccessibleActionInterface

QStringList AccessibilityInterface::actionNames() const
{
    auto const* data = node_data();
    if (!data)
        return {};

    QStringList actions;
    auto role = data->role.view();
    if (role == "button"sv || role == "link"sv || role == "checkbox"sv
        || role == "radio"sv || role == "menuitem"sv || role == "tab"sv
        || role == "switch"sv || role == "menuitemcheckbox"sv || role == "menuitemradio"sv)
        actions << QAccessibleActionInterface::pressAction();

    // All elements support setFocus so that Orca's GrabFocus (AT-SPI2 Component interface) can move DOM focus there —
    // which triggers the CSS :focus-visible focus ring during screen-reader navigation.
    actions << QAccessibleActionInterface::setFocusAction();

    return actions;
}

void AccessibilityInterface::doAction(QString const& actionName)
{
    if (actionName == QAccessibleActionInterface::pressAction()
        || actionName == QAccessibleActionInterface::toggleAction()
        || actionName == QAccessibleActionInterface::showMenuAction()) {
        m_view->perform_accessibility_action(m_node_id, "press"_string);
    } else if (actionName == QAccessibleActionInterface::setFocusAction()) {
#if defined(Q_OS_WIN)
        m_view->setFocus(Qt::OtherFocusReason);
#endif
        m_view->perform_accessibility_action(m_node_id, "focus"_string);
    }
}

QStringList AccessibilityInterface::keyBindingsForAction(QString const&) const
{
    return {};
}

// QAccessibleTextInterface

void AccessibilityInterface::addSelection(int, int) { }

QString AccessibilityInterface::attributes(int offset, int* startOffset, int* endOffset) const
{
    *startOffset = 0;
    *endOffset = characterCount();
    if (*endOffset <= 0)
        *endOffset = offset + 1;
    // Return a minimal valid attribute string — so Qt's bridge produces a non-empty a{ss} dict. Orca otherwise crashes
    // when the attributes dict is None (empty response from AT-SPI2).
    return QStringLiteral("direction:ltr");
}

int AccessibilityInterface::cursorPosition() const
{
    auto const* data = node_data();
    return data ? data->caret_offset : -1;
}

// For a text leaf, return the rect of the character at 'offset' using per-character layout offsets. Per-character data
// is populated by LibWeb from the text's rendered visual lines and correctly places each character on its own line —
// even when the text wraps. Coordinates are widget-local.
static QRect leaf_character_rect_local(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const* leaf_data, int offset)
{
    if (!leaf_data)
        return {};
    auto bounds = manager.bounds_in_viewport(*leaf_data);
    auto local_full = QRect(bounds.x(), bounds.y(), bounds.width(), bounds.height());
    auto const& geometry = *leaf_data->text_geometry;
    if (geometry.character_count() == 0 || offset < 0)
        return local_full;

    // Return empty rect for out-of-range offsets. Qt's AT-SPI2 bridge implementation of GetRangeExtents iterates
    // characterRect over [startOffset..endOffset] *inclusive* — while callers pass endOffset as *exclusive*; returning
    // an empty rect for the extra past-end offset keeps the union confined to the requested range.
    if (offset >= static_cast<int>(geometry.character_count()))
        return {};

    auto char_pt = geometry.character_offset(offset);
    int line_index = 0;
    for (size_t i = 0; i < geometry.line_break_character_offsets().size(); ++i) {
        if (geometry.line_break_character_offsets()[i] <= offset)
            line_index = static_cast<int>(i);
    }
    int line_height = (line_index < static_cast<int>(geometry.line_heights().size()))
        ? geometry.line_heights()[line_index]
        : bounds.height();

    int char_width = line_height / 2;
    int next_offset = offset + 1;
    if (next_offset < static_cast<int>(geometry.character_count())) {
        auto next_pt = geometry.character_offset(next_offset);
        if (next_pt.y() == char_pt.y())
            char_width = next_pt.x() - char_pt.x();
    }

    return QRect(bounds.x() + char_pt.x(),
        bounds.y() + char_pt.y(),
        char_width,
        line_height);
}

static void append_offset_ys(WebView::AccessibilityTreeManager const* manager, i64 node_id, Vector<i32>& out);
static int representative_line_height(WebView::AccessibilityTreeManager const* manager, i64 node_id);

// Return the rect of the character at offset in this interface's Atspi.Text. Text leaves: use per-character layout
// data. General containers exposing hypertext (paragraphs, sections, etc.): walk the unignored children concatenated
// by build_hypertext(). Text-leaf children contribute per-character rects from their own layout data; embedded-object
// children contribute their bounding rect at their U+FFFC position. That all makes per-character rects match the visual
// line each character is actually on — which is what Orca's flat review depends on to cluster zones by line.
QRect AccessibilityInterface::characterRect(int offset) const
{
    auto const* data = node_data();
    if (!data)
        return {};

    auto to_global = [this](QRect css_rect) {
        return css_rect_to_global(*m_view, css_rect);
    };

    auto role = data->role.view();
    if (role == "text leaf"sv)
        return to_global(leaf_character_rect_local(*m_manager, data, offset));

    if (is_leaf_like_container_role(role))
        return rect();

    // Qt's AT-SPI2 bridge GetRangeExtents iterates characterRect over [startOffset..endOffset] *inclusive* — while
    // callers (including Orca) pass endOffset as exclusive. For a range that ends at the start of the next visual line,
    // the inclusive iteration picks up a character from the next line, and the union rect spans two lines — which
    // breaks Orca's flat-review line clustering (5px middle-y tolerance). Compensate by returning an empty rect when
    // that offset begins a new visual line. Qt's operator| treats isNull() rects as no-ops — so the union stays
    // confined to the intended line.
    if (offset > 0) {
        // Compare the y of offset-1 and offset; if y jumps, treat offset as a line start and return empty.
        Vector<i32> ys;
        append_offset_ys(m_manager, m_node_id, ys);
        // Same tolerance compute_visual_line_starts() applies: only a jump of more than half a line means a new
        // visual line. A bare inequality would report no extents for a character merely shifted off the baseline
        // (a superscript, or text beside an inline image), dropping it from the union rect GetRangeExtents builds.
        int const line_tolerance = representative_line_height(m_manager, m_node_id) / 2;
        if (static_cast<size_t>(offset) < ys.size() && qAbs(ys[offset] - ys[offset - 1]) > line_tolerance)
            return {};
    }

    QList<i64> children;
    collect_unignored_children(m_node_id, children);
    int cumulative = 0;
    for (auto child_id : children) {
        auto const* child_data = m_manager->node(child_id);
        if (!child_data)
            continue;
        auto child_role = child_data->role.view();
        if (child_role == "text leaf"sv) {
            int leaf_len = child_data->name.code_points().length();
            if (offset < cumulative + leaf_len)
                return to_global(leaf_character_rect_local(*m_manager, child_data, offset - cumulative));
            cumulative += leaf_len;
        } else {
            if (offset == cumulative) {
                auto bounds = m_manager->bounds_in_viewport(*child_data);
                auto local = QRect(bounds.x(), bounds.y(), bounds.width(), bounds.height());
                return to_global(local);
            }
            cumulative += 1;
        }
    }

    // Past-end offset: return empty rect (see comment in leaf_character_rect_local).
    return {};
}

int AccessibilityInterface::selectionCount() const { return 0; }

int AccessibilityInterface::offsetAtPoint(QPoint const&) const { return 0; }

void AccessibilityInterface::selection(int, int* startOffset, int* endOffset) const
{
    *startOffset = 0;
    *endOffset = 0;
}

// This builds hypertext-aware text for this node. Text-leaf children contribute their text content; non-text children
// contribute U+FFFC (object replacement character) as embedded objects — except for leaf-like container roles
// (listitem, heading, link, button, etc.), where we flatten the full descendant text directly. That's because Qt's
// bridge doesn't expose AtkHypertext — and AT clients therefore can't expand the U+FFFC markers into child content.
QString AccessibilityInterface::build_hypertext() const
{
    auto const* data = node_data();
    if (!data)
        return {};

    auto role = data->role.view();

    // Text leaves just return their own name.
    if (role == "text leaf"sv)
        return QString::fromUtf8(reinterpret_cast<char const*>(data->name.bytes().data()), data->name.bytes().size());

    // A text control's text is what it holds (its value), not its name: an input or textarea has no text-leaf children
    // in the tree, and its name is its label. Qt's own QAccessibleLineEdit hands out the field's display text the same
    // way, and it's this text Orca reads back for typing echo and caret navigation — against the same offsets the
    // caret, selection and editable-text plumbing use.
    if (is_text_control(*data))
        return QString::fromUtf8(reinterpret_cast<char const*>(data->details->value.bytes().data()), data->details->value.bytes().size());

    // Leaf-like containers: flatten all descendant text so the whole unit speaks as one string.
    if (is_leaf_like_container_role(role))
        return flatten_descendant_text(m_node_id);

    // General containers: text-leaf children inline, other children become U+FFFC.
    QList<i64> children;
    collect_unignored_children(m_node_id, children);
    if (children.isEmpty()) {
        // No children — return the node's own name (e.g. for img[alt]).
        return QString::fromUtf8(reinterpret_cast<char const*>(data->name.bytes().data()), data->name.bytes().size());
    }

    QString result;
    for (auto child_id : children) {
        auto const* child_data = m_manager->node(child_id);
        if (!child_data)
            continue;
        if (child_data->role.view() == "text leaf"sv) {
            result += QString::fromUtf8(
                reinterpret_cast<char const*>(child_data->name.bytes().data()),
                child_data->name.bytes().size());
        } else {
            result += QChar(0xFFFC); // Embedded-object marker.
        }
    }
    return result;
}

// Real text means at least one character that is neither an embedded-object marker (U+FFFC) nor whitespace. A container
// whose hypertext is only markers must not advertise Text: Orca treats it as an unexpandable text object and skips it
// during Say All, and the Qt bridge exposes no Hypertext interface to expand the markers. Incidental whitespace between
// markers doesn't make the content readable, so it doesn't count.
bool AccessibilityInterface::hypertext_has_real_text() const
{
    auto const hypertext = build_hypertext();
    for (QChar const ch : hypertext) {
        if (ch != QChar(0xFFFC) && !ch.isSpace())
            return true;
    }
    return false;
}

// This is used for leaf-like containers whose children's text must be inlined (see build_hypertext). Text leaves
// contribute their name; every other node recurses into its unignored children – and, if that yields nothing, falls
// back to the node's own name.
QString AccessibilityInterface::flatten_descendant_text(i64 node_id) const
{
    auto const* data = m_manager->node(node_id);
    if (!data)
        return {};

    auto role = data->role.view();
    if (role == "text leaf"sv)
        return QString::fromUtf8(reinterpret_cast<char const*>(data->name.bytes().data()), data->name.bytes().size());

    QString result;
    QList<i64> children;
    collect_unignored_children(node_id, children);
    for (auto child_id : children)
        result += flatten_descendant_text(child_id);

    if (result.isEmpty() && !data->name.is_empty())
        result = QString::fromUtf8(reinterpret_cast<char const*>(data->name.bytes().data()), data->name.bytes().size());

    return result;
}

static Utf16View utf16_view(QStringView text)
{
    if (text.isEmpty())
        return {};
    return { text.utf16(), static_cast<size_t>(text.size()) };
}

static QString text_in_character_range(QString const& text, int start, int end)
{
    auto view = utf16_view(text);
    auto length = static_cast<int>(view.length_in_code_points());
    if (end == -1)
        end = length;
    end = min(end, length);
    if (start < 0 || start >= end)
        return {};
    if (start == 0 && end == length)
        return text;
    auto substring = view.unicode_substring_view(start, end - start);
    return QString::fromUtf16(substring.utf16_span().data(), substring.length_in_code_units());
}

QString AccessibilityInterface::text(int startOffset, int endOffset) const
{
    return text_in_character_range(build_hypertext(), startOffset, endOffset);
}

void AccessibilityInterface::removeSelection(int) { }
void AccessibilityInterface::setCursorPosition(int) { }
void AccessibilityInterface::setSelection(int, int, int) { }

int AccessibilityInterface::characterCount() const
{
    return utf16_view(build_hypertext()).length_in_code_points();
}

void AccessibilityInterface::scrollToSubstring(int, int)
{
    // Orca calls scrollToSubstring when its browse-mode cursor moves to an element. To get the accessibility focus ring
    // painted, we use the "scroll_into_view" action to scroll the element into view and mark it as the document's
    // accessibility focus target — all without moving DOM focus. But Orca may hold stale references to inactive tab
    // objects and send scrollToSubstring to them — so, we only do this if this view is visible.
    if (m_view && m_view->isVisible())
        m_view->perform_accessibility_action(m_node_id, "scroll_into_view"_string);
}

// Visual-line bounds in CSS pixels.
struct OffsetLineExtent {
    i32 y { 0 };
    i32 height { 0 };
    // An embedded object with no text of its own (an <img>, e.g.): its y starts as its top edge and is settled onto a
    // neighbor's line by settle_textless_objects() once every entry is known.
    bool is_textless_object { false };
};

// The y of the first text character inside a node, and that character's line height.
static Optional<OffsetLineExtent> first_text_leaf_extent(WebView::AccessibilityTreeManager const* manager, i64 node_id)
{
    auto const* data = manager->node(node_id);
    if (!data)
        return {};
    if (data->role.view() == "text leaf"sv) {
        if (data->name.is_empty())
            return {};
        auto const& geometry = *data->text_geometry;
        i32 y = manager->bounds_in_viewport(*data).y();
        if (geometry.character_count() > 0)
            y += geometry.character_offset(0).y();
        i32 height = geometry.line_heights().is_empty() ? data->bounds.height() : geometry.line_heights().first();
        return OffsetLineExtent { y, height, false };
    }
    for (auto child_id : data->child_ids) {
        if (auto extent = first_text_leaf_extent(manager, child_id); extent.has_value())
            return extent;
    }
    return {};
}

// Each text leaf contributes one extent per code point, and each embedded object contributes one for its U+FFFC.
static void gather_offset_line_extents(WebView::AccessibilityTreeManager const* manager, i64 node_id, Vector<OffsetLineExtent>& out)
{
    auto const* data = manager->node(node_id);
    if (!data)
        return;

    if (data->role.view() == "text leaf"sv) {
        auto const& geometry = *data->text_geometry;
        auto top = manager->bounds_in_viewport(*data).y();
        size_t line_index = 0;
        auto length = data->name.code_points().length();
        for (size_t code_point_index = 0; code_point_index < length; ++code_point_index) {
            // line_break_character_offsets is ascending, so the line a code point is on only ever advances.
            while (line_index + 1 < geometry.line_break_character_offsets().size()
                && static_cast<size_t>(geometry.line_break_character_offsets()[line_index + 1]) <= code_point_index)
                ++line_index;
            i32 y = top;
            if (geometry.character_count() > 0)
                y += geometry.character_offset(min(code_point_index, geometry.character_count() - 1)).y();
            i32 height = line_index < geometry.line_heights().size()
                ? geometry.line_heights()[line_index]
                : data->bounds.height();
            out.append({ y, height, false });
        }
        return;
    }

    QList<i64> children;
    gather_unignored_children(manager, node_id, children);
    for (auto child_id : children) {
        auto const* child = manager->node(child_id);
        if (!child)
            continue;
        if (child->role.view() == "text leaf"sv) {
            gather_offset_line_extents(manager, child_id, out);
        } else if (auto extent = first_text_leaf_extent(manager, child_id); extent.has_value()) {
            // An object with text sits on the line its first character is on — so a link that wraps onto a second line
            // stays anchored to the line it starts on.
            out.append(*extent);
        } else {
            out.append({ manager->bounds_in_viewport(*child).y(), child->bounds.height(), true });
        }
    }
}

// Puts each textless embedded object on the line of the text beside it: the nearest text character before it whose
// line the object's box overlaps vertically, else the nearest one after it. A text character's y is the top of the
// text's box on that line, while an inline image's is its own top edge — for a tall image, well above the text's on
// the same line, and far enough for compute_visual_line_starts() to read a line break before the image and another
// after it. Overlap is what marks the shared line, whatever the image's vertical-align, since every inline box is
// inside its line box. An object with no text beside it on its line (one alone on a line, e.g.) keeps its top edge.
static void settle_textless_objects(Vector<OffsetLineExtent>& extents)
{
    auto overlaps = [](OffsetLineExtent const& object, OffsetLineExtent const& text) {
        return !text.is_textless_object && object.y < text.y + text.height && text.y < object.y + object.height;
    };
    for (size_t i = 0; i < extents.size(); ++i) {
        if (!extents[i].is_textless_object)
            continue;
        Optional<i32> line_y;
        for (size_t j = i; j-- > 0;) {
            if (extents[j].is_textless_object)
                continue;
            if (overlaps(extents[i], extents[j]))
                line_y = extents[j].y;
            break;
        }
        for (size_t j = i + 1; !line_y.has_value() && j < extents.size(); ++j) {
            if (extents[j].is_textless_object)
                continue;
            if (overlaps(extents[i], extents[j]))
                line_y = extents[j].y;
            break;
        }
        if (line_y.has_value())
            extents[i].y = *line_y;
    }
}

static void append_offset_ys(WebView::AccessibilityTreeManager const* manager, i64 node_id, Vector<i32>& out)
{
    Vector<OffsetLineExtent> extents;
    gather_offset_line_extents(manager, node_id, extents);
    settle_textless_objects(extents);
    out.ensure_capacity(out.size() + extents.size());
    for (auto const& extent : extents)
        out.unchecked_append(extent.y);
}

// A representative line height (CSS px) for the node's text, used as the same-line y tolerance below. line_heights is
// populated on text leaves — so descend to the first one.
static int representative_line_height(WebView::AccessibilityTreeManager const* manager, i64 node_id)
{
    auto const* data = manager->node(node_id);
    if (!data)
        return 0;
    if (data->role.view() == "text leaf"sv) {
        if (!data->text_geometry->line_heights().is_empty())
            return data->text_geometry->line_heights().first();
        return data->bounds.height();
    }
    for (auto child_id : data->child_ids) {
        if (int height = representative_line_height(manager, child_id); height > 0)
            return height;
    }
    return 0;
}

// Compute the character offsets where each visual line starts — from the per-character y that append_offset_ys()
// gathers. The last entry is char_count as an end sentinel. Robust against small y-jitter by only treating a change in
// y as a new line when the jump is larger than half the current line height.
static QList<int> compute_visual_line_starts(AccessibilityInterface const& iface, int char_count)
{
    QList<int> starts;
    starts.append(0);
    if (char_count <= 0) {
        starts.append(0);
        return starts;
    }
    auto* manager = iface.accessibility_manager();
    auto node_id = iface.node_id();
    // Only treat a y change as a new visual line when the jump exceeds half the line height, so intra-line
    // baseline shifts (superscripts, inline images) don't split one visual line into several.
    int const tolerance = representative_line_height(manager, node_id) / 2;
    Vector<i32> ys;
    append_offset_ys(manager, node_id, ys);
    i32 prev_y = ys.is_empty() ? 0 : ys[0];
    int const known = min(char_count, static_cast<int>(ys.size()));
    for (int i = 1; i < known; ++i) {
        if (qAbs(ys[i] - prev_y) > tolerance) {
            starts.append(i);
            prev_y = ys[i];
        }
    }
    starts.append(char_count);
    return starts;
}

// We want visual-line boundary iteration for *text-block* containers (paragraphs, sections), whose inline content can
// wrap across multiple visual lines — so Orca's flat review clusters zones by line, and line-by-line navigation walks
// the wrapped lines. But we do *not* want it for *leaf-like* containers (listitem, link, heading, button, image,
// menuitem, tab, checkbox, radio) — because those are *atomic units* whose full flattened text is one presentation
// unit. Orca's _generate_text_line (reached via structural navigation's I key for list items, H for headings, etc.)
// calls get_string_at_offset(obj, 0, LINE). And for an atomic unit, that's supposed to be the *whole* text — not the
// first visual sub-line. Falling through to Qt's default textAtOffset here matches what the base does (split on \n) —
// which gives the full flattened text for leaf-like containers whose content has no embedded \n.
static bool should_use_visual_line_boundary(AccessibilityInterface const& iface)
{
    auto const* data = iface.node_data();
    if (!data)
        return false;
    return !is_text_control(*data) && !is_leaf_like_container_role(data->role.view());
}

QString AccessibilityInterface::text_relative_to_offset(int offset, QAccessible::TextBoundaryType boundary, int* start, int* end, TextPosition position) const
{
    auto text = build_hypertext();
    auto view = utf16_view(text);
    auto length = static_cast<int>(view.length_in_code_points());
    if (offset == -1)
        offset = length;
    *start = *end = -1;
    if (offset < 0 || offset > length)
        return {};

    if (boundary == QAccessible::CharBoundary) {
        if (position == TextPosition::Before)
            --offset;
        else if (position == TextPosition::After) {
            if (offset >= length)
                return {};
            ++offset;
        }
        if (offset < 0 || offset >= length)
            return {};
        *start = offset;
        *end = offset + 1;
        return text_in_character_range(text, *start, *end);
    }

    if (boundary == QAccessible::LineBoundary && should_use_visual_line_boundary(*this)) {
        auto lines = compute_visual_line_starts(*this, length);
        int line = 0;
        while (line + 2 < lines.size() && lines[line + 1] <= offset)
            ++line;
        if (position == TextPosition::Before)
            --line;
        else if (position == TextPosition::After)
            ++line;
        if (line < 0 || line + 1 >= lines.size())
            return {};
        *start = lines[line];
        *end = lines[line + 1];
        return text_in_character_range(text, *start, *end);
    }

    // Qt finds boundaries in a QString, while AT-SPI addresses the same text in Unicode code points.
    int unit_offset = view.code_unit_offset_of(offset);
    QString result;
    switch (position) {
    case TextPosition::Before:
        result = QAccessibleTextInterface::textBeforeOffset(unit_offset, boundary, start, end);
        break;
    case TextPosition::At:
        result = QAccessibleTextInterface::textAtOffset(unit_offset, boundary, start, end);
        break;
    case TextPosition::After:
        result = QAccessibleTextInterface::textAfterOffset(unit_offset, boundary, start, end);
        break;
    }
    if (*start >= 0)
        *start = view.code_point_offset_of(*start);
    if (*end >= 0)
        *end = view.code_point_offset_of(*end);
    return result;
}

QString AccessibilityInterface::textAtOffset(int offset, QAccessible::TextBoundaryType boundaryType, int* startOffset, int* endOffset) const
{
    return text_relative_to_offset(offset, boundaryType, startOffset, endOffset, TextPosition::At);
}

QString AccessibilityInterface::textBeforeOffset(int offset, QAccessible::TextBoundaryType boundaryType, int* startOffset, int* endOffset) const
{
    return text_relative_to_offset(offset, boundaryType, startOffset, endOffset, TextPosition::Before);
}

QString AccessibilityInterface::textAfterOffset(int offset, QAccessible::TextBoundaryType boundaryType, int* startOffset, int* endOffset) const
{
    return text_relative_to_offset(offset, boundaryType, startOffset, endOffset, TextPosition::After);
}

#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
// QAccessibleAttributesInterface

QList<QAccessible::Attribute> AccessibilityInterface::attributeKeys() const
{
    return { QAccessible::Attribute::Custom };
}

QVariant AccessibilityInterface::attributeValue(QAccessible::Attribute key) const
{
    if (key != QAccessible::Attribute::Custom)
        return {};

    auto const* data = node_data();
    if (!data)
        return {};

    QHash<QString, QString> attrs;

    auto role = data->role.view();

    // "tag" attribute: Orca's web script uses this to identify web elements (is_web_element checks for it), so
    // synthesize one from the role.
    if (role == "document"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("body");
    else if (role == "heading"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("h%1").arg(data->heading_level > 0 ? data->heading_level : 1);
    else if (role == "link"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("a");
    else if (role == "img"sv || role == "image"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("img");
    else if (role == "list"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("ul");
    else if (role == "listitem"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("li");
    else if (role == "table"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("table");
    else if (role == "row"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("tr");
    else if (role == "cell"sv || role == "gridcell"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("td");
    else if (role == "columnheader"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("th");
    else if (role == "button"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("button");
    else if (role == "textbox"sv || role == "searchbox"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("input");
    else if (role == "form"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("form");
    else if (role == "navigation"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("nav");
    else if (role == "main"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("main");
    else if (role == "banner"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("header");
    else if (role == "contentinfo"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("footer");
    else if (role == "complementary"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("aside");
    else if (role == "search"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("search");
    else if (role == "region"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("section");
    else if (role == "paragraph"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("p");
    else if (role == "separator"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("hr");
    else if (role == "article"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("article");
    else if (role == "blockquote"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("blockquote");
    else if (role == "text leaf"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("#text");
    else if (role == "generic"sv)
        attrs[QStringLiteral("tag")] = QStringLiteral("div");
    else if (!role.is_empty())
        attrs[QStringLiteral("tag")] = QStringLiteral("div");

    // "display": Browse modes in the NVDA family start a new line at an object only where this says it's a block.
    if (!data->display.is_empty())
        attrs[QStringLiteral("display")] = qstring_from_utf16_string(data->display);

    // "xml-roles": Orca uses this to distinguish landmark types.
    if (!role.is_empty() && role != "text leaf"sv) {
        attrs[QStringLiteral("xml-roles")] = qstring_from_utf16_string(data->role);
    }

    // "level": a heading's level, or a treeitem's, row's or listitem's depth — the object attribute that Gecko
    // (GroupPosition) and Blink (AXPlatformNodeAuraLinux, from kHierarchicalLevel) export for both, and the one
    // Orca reads for tree items.
    if (data->heading_level > 0)
        attrs[QStringLiteral("level")] = QString::number(data->heading_level);
    else if (data->hierarchical_level > 0)
        attrs[QStringLiteral("level")] = QString::number(data->hierarchical_level);

    return QVariant::fromValue(attrs);
}

#endif

// QAccessibleTableCellInterface

static WebView::AccessibilityNodeData const* table_ancestor(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& data)
{
    for (auto ancestor_id = data.parent_id; ancestor_id != -1;) {
        auto const* ancestor = manager.node(ancestor_id);
        if (!ancestor)
            return nullptr;
        if (is_table_container_role(ancestor->role.view()))
            return ancestor;
        ancestor_id = ancestor->parent_id;
    }
    return nullptr;
}

struct TableCellPlacement {
    i64 id { -1 };
    Utf16View role;
    // The cell's first row and the number of rows it covers, counting the rows of the accessibility tree.
    int row { 0 };
    int row_span { 1 };
    // The same rows in the row positions the spans are measured in, which count rows left out of the tree.
    int first_row_position { 0 };
    int end_row_position { 1 };
    int column { 0 };
    int column_span { 1 };
};

static QList<i64> unignored_children(WebView::AccessibilityTreeManager const& manager, i64 node_id)
{
    QList<i64> children;
    gather_unignored_children(&manager, node_id, children);
    return children;
}

static Vector<Vector<WebView::AccessibilityNodeData const*>> table_row_groups(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& table)
{
    // NB: Consecutive rows that are children of the table form a row group of their own.
    Vector<Vector<WebView::AccessibilityNodeData const*>> row_groups;
    bool previous_child_was_row = false;
    for (auto child_id : unignored_children(manager, table.id)) {
        auto const* child = manager.node(child_id);
        if (!child)
            continue;
        auto role = child->role.view();
        if (role == "row"sv) {
            if (!previous_child_was_row)
                row_groups.append({});
            row_groups.last().append(child);
            previous_child_was_row = true;
        } else if (role == "rowgroup"sv) {
            Vector<WebView::AccessibilityNodeData const*> rows;
            for (auto row_id : unignored_children(manager, child->id)) {
                if (auto const* row = manager.node(row_id); row && row->role.view() == "row"sv)
                    rows.append(row);
            }
            row_groups.append(move(rows));
            previous_child_was_row = false;
        }
    }

    return row_groups;
}

// NB: The spans come from the WebContent process, so bound them, and the width of the table, before they size anything.
//     HTML caps colspan at 1000 and rowspan at 65534.
static constexpr int max_column_span = 1000;
static constexpr int max_row_span = 65534;
static constexpr int max_column_count = 10'000;
// NB: Row indices come from there too, and a row span is added to them.
static constexpr int max_row_index = 1'000'000;

// The cells of a table and the slots they cover, with the rows counted in tree order: the table's rows and the rows of
// its row groups, looking through ignored generic containers as the rest of the bridge does.
//
// LibWeb gives the cells and rows of an HTML table their slots in the table model of HTML, which counts the cells and
// rows the accessibility tree leaves out, so those are used as they are, with the row spans measured in the indices of
// the rows in the table. In an ARIA grid, a cell takes the first column of its row that no cell of an earlier row
// spans down into, and a row span of 0, or one that reaches past the end of the row group, spans the rest of the group,
// as in the HTML table model.
// https://html.spec.whatwg.org/multipage/tables.html#forming-a-table
static Vector<TableCellPlacement> table_cell_placements(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& table)
{
    auto row_groups = table_row_groups(manager, table);
    auto every_row_has_table_index = all_of(row_groups, [](auto const& rows) {
        return all_of(rows, [](auto* row) {
            return row->details->table_row_index >= 0 && row->details->table_row_index <= max_row_index;
        });
    });
    Vector<TableCellPlacement> placements;
    int first_row_of_group = 0;
    for (auto const& rows : row_groups) {
        int row_count = static_cast<int>(rows.size());
        // The position of each row of the group: its index in the table where every row has one (an HTML table), and
        // its index in the tree otherwise (an ARIA grid).
        Vector<int> row_positions;
        for (int row_in_group = 0; row_in_group < row_count; ++row_in_group)
            row_positions.append(every_row_has_table_index ? rows[row_in_group]->details->table_row_index : first_row_of_group + row_in_group);
        int end_of_group = row_count > 0 ? row_positions.last() + 1 : 0;

        // The row position up to which each column is spanned by a cell of an earlier row.
        Vector<int> column_spanned_until;
        for (int row_in_group = 0; row_in_group < row_count; ++row_in_group) {
            auto row_position = row_positions[row_in_group];
            int column = 0;
            for (auto cell_id : unignored_children(manager, rows[row_in_group]->id)) {
                auto const* cell = manager.node(cell_id);
                if (!cell)
                    continue;
                auto role = cell->role.view();
                if (role != "cell"sv && role != "gridcell"sv && role != "columnheader"sv && role != "rowheader"sv)
                    continue;
                if (every_row_has_table_index && cell->details->cell_column_index >= 0) {
                    column = min(cell->details->cell_column_index, max_column_count);
                } else {
                    while (column < static_cast<int>(column_spanned_until.size()) && column_spanned_until[column] > row_position)
                        ++column;
                }
                auto column_span = clamp(cell->details->column_span, 1, max_column_span);
                if (column + column_span > max_column_count)
                    break;

                auto row_span = cell->details->row_span;
                auto end_row_position = row_span <= 0 ? end_of_group : row_position + min(row_span, max_row_span);
                end_row_position = clamp(end_row_position, row_position + 1, max(end_of_group, row_position + 1));
                int covered_rows = 0;
                for (int other_row = row_in_group; other_row < row_count && row_positions[other_row] < end_row_position; ++other_row)
                    ++covered_rows;

                placements.append({ cell->id, role, first_row_of_group + row_in_group, max(covered_rows, 1), row_position, end_row_position, column, column_span });
                if (static_cast<int>(column_spanned_until.size()) < column + column_span)
                    column_spanned_until.resize(column + column_span);
                for (int spanned_column = column; spanned_column < column + column_span; ++spanned_column)
                    column_spanned_until[spanned_column] = end_row_position;
                column += column_span;
            }
        }
        first_row_of_group += row_count;
    }
    return placements;
}

QAccessibleInterface* AccessibilityInterface::caption() const
{
    auto const* data = node_data();
    if (!data || data->details->table_caption_id < 0)
        return nullptr;
    return m_view->accessibility_interface_for_node(data->details->table_caption_id);
}

int AccessibilityInterface::rowCount() const
{
    auto const* data = node_data();
    if (!data)
        return 0;
    int count = 0;
    for (auto const& rows : table_row_groups(*m_manager, *data))
        count += rows.size();
    return count;
}

int AccessibilityInterface::columnCount() const
{
    auto const* data = node_data();
    if (!data)
        return 0;
    if (data->details->table_column_count >= 0)
        return data->details->table_column_count;
    int columns = 0;
    for (auto const& cell : table_cell_placements(*m_manager, *data))
        columns = max(columns, cell.column + cell.column_span);
    return columns;
}

QAccessibleInterface* AccessibilityInterface::cellAt(int row, int column) const
{
    auto const* data = node_data();
    if (!data || row < 0 || column < 0)
        return nullptr;
    for (auto const& cell : table_cell_placements(*m_manager, *data)) {
        if (row >= cell.row && row - cell.row < cell.row_span && column >= cell.column && column - cell.column < cell.column_span)
            return m_view->accessibility_interface_for_node(cell.id);
    }
    return nullptr;
}

static QString table_header_description(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const* table, StringView role, int index)
{
    if (!table || index < 0)
        return {};
    QStringList names;
    for (auto const& cell : table_cell_placements(manager, *table)) {
        if (cell.role != role)
            continue;
        auto start = role == "rowheader"sv ? cell.row : cell.column;
        auto span = role == "rowheader"sv ? cell.row_span : cell.column_span;
        if (index >= start && index - start < span) {
            auto const& name = manager.node(cell.id)->name;
            if (!name.is_empty())
                names.append(QString::fromUtf8(reinterpret_cast<char const*>(name.bytes().data()), name.bytes().size()));
        }
    }
    return names.join(' ');
}

QString AccessibilityInterface::rowDescription(int row) const
{
    return table_header_description(*m_manager, node_data(), "rowheader"sv, row);
}

QString AccessibilityInterface::columnDescription(int column) const
{
    return table_header_description(*m_manager, node_data(), "columnheader"sv, column);
}

static Optional<TableCellPlacement> table_cell_placement(WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& cell_data)
{
    auto const* table = table_ancestor(manager, cell_data);
    if (!table)
        return {};
    auto placements = table_cell_placements(manager, *table);
    auto placement = placements.first_matching([&](auto const& placement) { return placement.id == cell_data.id; });
    if (!placement.has_value())
        return {};
    return *placement;
}

enum class HeaderAxis {
    Column,
    Row,
};

// The header cells of a cell are the column headers in the columns it spans, or the row headers in the rows it spans,
// as Blink (AXTableCell's column and row header lookups) and Gecko (CachedTableCellAccessible) give them.
static QList<QAccessibleInterface*> header_cells_of(WebContentView& view, WebView::AccessibilityTreeManager const& manager, WebView::AccessibilityNodeData const& cell_data, HeaderAxis axis)
{
    auto const* table = table_ancestor(manager, cell_data);
    if (!table)
        return {};

    auto placements = table_cell_placements(manager, *table);
    auto cell = placements.first_matching([&](auto const& placement) { return placement.id == cell_data.id; });
    if (!cell.has_value())
        return {};

    auto header_role = axis == HeaderAxis::Column ? "columnheader"sv : "rowheader"sv;
    auto overlaps = [](int start, int span, int other_start, int other_span) {
        return start < other_start + other_span && other_start < start + span;
    };

    QList<QAccessibleInterface*> headers;
    for (auto const& placement : placements) {
        if (placement.id == cell->id || placement.role != header_role)
            continue;
        bool applies = axis == HeaderAxis::Column
            ? overlaps(placement.column, placement.column_span, cell->column, cell->column_span)
            : overlaps(placement.first_row_position, placement.end_row_position - placement.first_row_position, cell->first_row_position, cell->end_row_position - cell->first_row_position);
        if (!applies)
            continue;
        if (auto* header = view.accessibility_interface_for_node(placement.id))
            headers.append(header);
    }
    return headers;
}

int AccessibilityInterface::columnExtent() const
{
    auto const* data = node_data();
    return data ? data->details->column_span : 1;
}

QList<QAccessibleInterface*> AccessibilityInterface::columnHeaderCells() const
{
    auto const* data = node_data();
    if (!data)
        return {};
    return header_cells_of(*m_view, *m_manager, *data, HeaderAxis::Column);
}

int AccessibilityInterface::columnIndex() const
{
    auto const* data = node_data();
    if (!data)
        return 0;

    // The column of the cell's slot, which accounts for the column and row spans of the cells before it.
    if (auto placement = table_cell_placement(*m_manager, *data); placement.has_value())
        return placement->column;

    auto const* row = m_manager->node(data->parent_id);
    if (!row)
        return 0;

    int column = 0;
    for (auto sibling_id : row->child_ids) {
        if (sibling_id == m_node_id)
            return column;
        column++;
    }
    return 0;
}

int AccessibilityInterface::rowExtent() const
{
    auto const* data = node_data();
    if (!data)
        return 1;
    // NB: A rowspan of 0 spans the rest of the row group.
    if (auto placement = table_cell_placement(*m_manager, *data); placement.has_value())
        return placement->row_span;
    return max(data->details->row_span, 1);
}

QList<QAccessibleInterface*> AccessibilityInterface::rowHeaderCells() const
{
    auto const* data = node_data();
    if (!data)
        return {};
    return header_cells_of(*m_view, *m_manager, *data, HeaderAxis::Row);
}

int AccessibilityInterface::rowIndex() const
{
    auto const* data = node_data();
    if (!data)
        return 0;

    if (auto placement = table_cell_placement(*m_manager, *data); placement.has_value())
        return placement->row;

    i64 table_id = -1;
    i64 ancestor_id = data->parent_id;
    while (ancestor_id != -1) {
        auto const* ancestor = m_manager->node(ancestor_id);
        if (!ancestor)
            break;
        if (is_table_container_role(ancestor->role.view())) {
            table_id = ancestor_id;
            break;
        }
        ancestor_id = ancestor->parent_id;
    }

    if (table_id == -1)
        return 0;

    auto const* table = m_manager->node(table_id);
    if (!table)
        return 0;

    int index = 0;
    for (auto child_id : table->child_ids) {
        auto const* child = m_manager->node(child_id);
        if (!child)
            continue;
        if (child->role.view() == "row"sv) {
            if (child->id == data->parent_id)
                return index;
            index++;
        } else if (child->role.view() == "rowgroup"sv) {
            for (auto gc_id : child->child_ids) {
                auto const* gc = m_manager->node(gc_id);
                if (gc && gc->role.view() == "row"sv) {
                    if (gc->id == data->parent_id)
                        return index;
                    index++;
                }
            }
        }
    }
    return 0;
}

bool AccessibilityInterface::isSelected() const
{
    return false;
}

QAccessibleInterface* AccessibilityInterface::table() const
{
    auto const* data = node_data();
    if (!data)
        return nullptr;

    i64 ancestor_id = data->parent_id;
    while (ancestor_id != -1) {
        auto const* ancestor = m_manager->node(ancestor_id);
        if (!ancestor)
            return nullptr;
        if (is_table_container_role(ancestor->role.view()))
            return m_view->accessibility_interface_for_node(ancestor_id);
        ancestor_id = ancestor->parent_id;
    }
    return nullptr;
}

}
