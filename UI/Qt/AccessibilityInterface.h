/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/kmalloc.h>
#include <LibWebCommon/WebView/AccessibilityNodeData.h>
#include <LibWebView/AccessibilityTreeManager.h>

#include <QAccessible>
#include <QAccessibleInterface>
#include <QAccessibleWidget>
#include <QRect>
#include <QString>
#include <QWidget>

namespace Ladybird {

class WebContentView;

QAccessibleInterface* accessibility_factory(QString const& class_name, QObject* object);

// Bridges WebContentView into Qt's accessibility hierarchy; its one child is the document root AccessibilityInterface.
class WebContentViewAccessible : public QAccessibleWidget {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit WebContentViewAccessible(WebContentView* view);

    virtual int childCount() const override;
    virtual QAccessibleInterface* child(int index) const override;
    virtual QAccessibleInterface* focusChild() const override;
    virtual int indexOfChild(QAccessibleInterface const*) const override;
    virtual QAccessible::Role role() const override;
#if defined(Q_OS_WIN)
    virtual QAccessibleInterface* childAt(int x, int y) const override;
#endif
};

class AccessibilityInterface
    : public QAccessibleInterface
    , public QAccessibleValueInterface
    , public QAccessibleActionInterface
    , public QAccessibleTextInterface
    , public QAccessibleTableInterface
    , public QAccessibleTableCellInterface
#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
    , public QAccessibleAttributesInterface
#endif
{
public:
    AK_ALLOC_WITH_KMALLOC;

    AccessibilityInterface(i64 node_id, WebView::AccessibilityTreeManager const* manager, WebContentView* view);
    virtual ~AccessibilityInterface() override;

    i64 node_id() const { return m_node_id; }
    WebView::AccessibilityTreeManager const* accessibility_manager() const { return m_manager; }
    WebView::AccessibilityNodeData const* node_data() const;

    // QAccessibleInterface
    virtual bool isValid() const override;
    virtual QObject* object() const override;
    virtual QAccessibleInterface* childAt(int x, int y) const override;
    virtual void* interface_cast(QAccessible::InterfaceType type) override;

    virtual QAccessibleInterface* parent() const override;
    virtual QAccessibleInterface* child(int index) const override;
    virtual QAccessibleInterface* focusChild() const override;
    virtual int childCount() const override;
    virtual int indexOfChild(QAccessibleInterface const*) const override;

    virtual QString text(QAccessible::Text t) const override;
    virtual void setText(QAccessible::Text t, QString const& text) override;
    virtual QRect rect() const override;
    virtual QAccessible::Role role() const override;
    virtual QAccessible::State state() const override;

    // QAccessibleValueInterface
    virtual QVariant currentValue() const override;
    virtual QVariant minimumValue() const override;
    virtual QVariant maximumValue() const override;
    virtual QVariant minimumStepSize() const override;
    virtual void setCurrentValue(QVariant const&) override;

    // QAccessibleActionInterface
    virtual QStringList actionNames() const override;
    virtual void doAction(QString const& actionName) override;
    virtual QStringList keyBindingsForAction(QString const& actionName) const override;

    // QAccessibleTextInterface
    virtual void addSelection(int startOffset, int endOffset) override;
    virtual QString attributes(int offset, int* startOffset, int* endOffset) const override;
    virtual int cursorPosition() const override;
    virtual QRect characterRect(int offset) const override;
    virtual int selectionCount() const override;
    virtual int offsetAtPoint(QPoint const& point) const override;
    virtual void selection(int selectionIndex, int* startOffset, int* endOffset) const override;
    virtual QString text(int startOffset, int endOffset) const override;
    virtual void removeSelection(int selectionIndex) override;
    virtual void setCursorPosition(int position) override;
    virtual void setSelection(int selectionIndex, int startOffset, int endOffset) override;
    virtual int characterCount() const override;
    virtual void scrollToSubstring(int startIndex, int endIndex) override;
    virtual QString textAtOffset(int offset, QAccessible::TextBoundaryType boundaryType,
        int* startOffset, int* endOffset) const override;
    virtual QString textBeforeOffset(int offset, QAccessible::TextBoundaryType boundaryType,
        int* startOffset, int* endOffset) const override;
    virtual QString textAfterOffset(int offset, QAccessible::TextBoundaryType boundaryType,
        int* startOffset, int* endOffset) const override;

    // QAccessibleTableInterface
    virtual QAccessibleInterface* caption() const override;
    virtual QAccessibleInterface* summary() const override { return nullptr; }
    virtual QAccessibleInterface* cellAt(int row, int column) const override;
    virtual int rowCount() const override;
    virtual int columnCount() const override;
    virtual QString rowDescription(int row) const override;
    virtual QString columnDescription(int column) const override;
    virtual QList<QAccessibleInterface*> selectedCells() const override { return {}; }
    virtual int selectedCellCount() const override { return 0; }
    virtual QList<int> selectedRows() const override { return {}; }
    virtual QList<int> selectedColumns() const override { return {}; }
    virtual int selectedRowCount() const override { return 0; }
    virtual int selectedColumnCount() const override { return 0; }
    virtual bool isRowSelected(int) const override { return false; }
    virtual bool isColumnSelected(int) const override { return false; }
    virtual bool selectRow(int) override { return false; }
    virtual bool selectColumn(int) override { return false; }
    virtual bool unselectRow(int) override { return false; }
    virtual bool unselectColumn(int) override { return false; }
    virtual void modelChange(QAccessibleTableModelChangeEvent*) override { }

    // QAccessibleTableCellInterface
    virtual int columnExtent() const override;
    virtual QList<QAccessibleInterface*> columnHeaderCells() const override;
    virtual int columnIndex() const override;
    virtual int rowExtent() const override;
    virtual QList<QAccessibleInterface*> rowHeaderCells() const override;
    virtual int rowIndex() const override;
    virtual bool isSelected() const override;
    virtual QAccessibleInterface* table() const override;

#if QT_VERSION >= QT_VERSION_CHECK(6, 8, 0)
    // QAccessibleAttributesInterface
    virtual QList<QAccessible::Attribute> attributeKeys() const override;
    virtual QVariant attributeValue(QAccessible::Attribute key) const override;
#endif

    // Whether a node has an object of its own. An unnamed generic container doesn't: Its children's objects are its
    // parent's children. Nor does a text leaf, whose text belongs to its parent's object.
    static bool is_exposed(WebView::AccessibilityNodeData const*);
    static bool is_unnamed_container(WebView::AccessibilityNodeData const&);
#if defined(Q_OS_WIN)
    static bool is_exposed_text_leaf(WebView::AccessibilityTreeManager const&, WebView::AccessibilityNodeData const&);
#endif

private:
    enum class TextPosition {
        Before,
        At,
        After,
    };

    QAccessible::Role map_role() const;
    QString text_relative_to_offset(int, QAccessible::TextBoundaryType, int* start, int* end, TextPosition) const;
    QString build_hypertext() const;
    bool hypertext_has_real_text() const;
    QString flatten_descendant_text(i64 node_id) const;
    void collect_unignored_children(i64 node_id, QList<i64>& out) const;
    void collect_exposed_children(i64 node_id, QList<i64>& out) const;
    QList<i64> const& exposed_children() const;
    i64 find_unignored_parent(i64 node_id) const;
    bool is_ignored(WebView::AccessibilityNodeData const* data) const;

    i64 m_node_id;
    WebView::AccessibilityTreeManager const* m_manager;
    WebContentView* m_view;
    QAccessible::Id m_id = 0;
    QObject* m_object = nullptr;

    // The children this interface exposes, as of the tree generation they were collected at: Qt's bridge asks for
    // children and indexes one at a time, and collecting them anew for every question makes a walk quadratic.
    mutable QList<i64> m_exposed_children;
    mutable QHash<i64, int> m_exposed_child_indexes;
    mutable Optional<u64> m_exposed_children_generation;
};

}
