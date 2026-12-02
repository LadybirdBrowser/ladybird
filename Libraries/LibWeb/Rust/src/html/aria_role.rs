/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The default ARIA roles of HTML elements.
//! https://www.w3.org/TR/html-aria/#docconformance
//!
//! What an element's computed role, its accessible name and the role of a custom element's internal content attribute
//! map are, C++ answers through [`hooks::aria_step`].

use crate::dom::element_core::INPUT_TYPE_STATE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_CHECKBOX;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_IMAGE_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_NUMBER;
use crate::dom::element_core::INPUT_TYPE_STATE_RADIO_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_RANGE;
use crate::dom::element_core::INPUT_TYPE_STATE_RESET_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_SEARCH;
use crate::dom::element_core::INPUT_TYPE_STATE_SUBMIT_BUTTON;
use crate::dom::element_core::INPUT_TYPE_STATE_TELEPHONE;
use crate::dom::element_core::INPUT_TYPE_STATE_TEXT;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::hooks;
use crate::dom::hooks::ARIA_ROLE_NONE;
use crate::dom::hooks::ARIA_ROLE_NOT_IN_MAP;
use crate::dom::hooks::AriaStep;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_equal_ascii;
use crate::html::input_state::type_state;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// An ARIA role, as C++'s ARIA::Role has it.
/// https://w3c.github.io/aria/#role_definitions
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    non_camel_case_types,
    dead_code,
    reason = "the roles are named as C++ names them, which checks the order"
)]
pub enum AriaRole {
    alert,
    alertdialog,
    application,
    article,
    banner,
    blockquote,
    button,
    caption,
    cell,
    checkbox,
    code,
    columnheader,
    combobox,
    command,
    complementary,
    composite,
    contentinfo,
    definition,
    deletion,
    dialog,
    directory,
    document,
    emphasis,
    feed,
    figure,
    form,
    generic,
    graphicsdocument,
    graphicsobject,
    graphicssymbol,
    grid,
    gridcell,
    group,
    heading,
    image,
    img,
    input,
    insertion,
    landmark,
    link,
    list,
    listbox,
    listitem,
    log,
    main,
    mark,
    marquee,
    math,
    meter,
    menu,
    menubar,
    menuitem,
    menuitemcheckbox,
    menuitemradio,
    navigation,
    none,
    note,
    option,
    paragraph,
    presentation,
    progressbar,
    radio,
    radiogroup,
    range,
    region,
    roletype,
    row,
    rowgroup,
    rowheader,
    scrollbar,
    search,
    searchbox,
    section,
    sectionfooter,
    sectionhead,
    sectionheader,
    select,
    separator,
    slider,
    spinbutton,
    status,
    strong,
    structure,
    subscript,
    suggestion,
    superscript,
    switch_,
    tab,
    table,
    tablist,
    tabpanel,
    term,
    textbox,
    time,
    timer,
    toolbar,
    tooltip,
    tree,
    treegrid,
    treeitem,
    widget,
    window,
}

/// The default ARIA role of every element of the class `class_id`, for a class whose elements all have the same one.
fn default_role_of_class(class_id: NodeClassId) -> Option<AriaRole> {
    use AriaRole as Role;
    Some(match class_id {
        // https://www.w3.org/TR/html-aria/#el-body
        NodeClassId::HTMLBodyElement => Role::generic,
        // https://www.w3.org/TR/html-aria/#el-button
        NodeClassId::HTMLButtonElement => Role::button,
        // https://www.w3.org/TR/html-aria/#el-data
        NodeClassId::HTMLDataElement => Role::generic,
        NodeClassId::HTMLDataListElement => Role::listbox,
        // https://www.w3.org/TR/html-aria/#el-details
        NodeClassId::HTMLDetailsElement => Role::group,
        // https://www.w3.org/TR/html-aria/#el-dialog
        NodeClassId::HTMLDialogElement => Role::dialog,
        // https://www.w3.org/TR/html-aria/#el-div
        NodeClassId::HTMLDivElement => Role::generic,
        NodeClassId::HTMLFieldSetElement => Role::group,
        // https://www.w3.org/TR/html-aria/#el-form
        NodeClassId::HTMLFormElement => Role::form,
        // https://www.w3.org/TR/html-aria/#el-h1-h6
        NodeClassId::HTMLHeadingElement => Role::heading,
        // https://www.w3.org/TR/html-aria/#el-hr
        NodeClassId::HTMLHRElement => Role::separator,
        // https://www.w3.org/TR/html-aria/#el-html
        NodeClassId::HTMLHtmlElement => Role::document,
        // https://www.w3.org/TR/html-aria/#el-menu
        NodeClassId::HTMLMenuElement => Role::list,
        // https://www.w3.org/TR/html-aria/#el-meter
        NodeClassId::HTMLMeterElement => Role::meter,
        // https://www.w3.org/TR/html-aria/#el-ol
        NodeClassId::HTMLOListElement => Role::list,
        // https://www.w3.org/TR/html-aria/#el-optgroup
        NodeClassId::HTMLOptGroupElement => Role::group,
        // https://www.w3.org/TR/html-aria/#el-option
        // TODO: Only an option element that is in a list of options or that represents a suggestion in a datalist
        //       should return option.
        NodeClassId::HTMLOptionElement => Role::option,
        // https://www.w3.org/TR/html-aria/#el-output
        NodeClassId::HTMLOutputElement => Role::status,
        // https://www.w3.org/TR/html-aria/#el-p
        NodeClassId::HTMLParagraphElement => Role::paragraph,
        // https://www.w3.org/TR/html-aria/#el-pre
        NodeClassId::HTMLPreElement => Role::generic,
        // https://www.w3.org/TR/html-aria/#el-progress
        NodeClassId::HTMLProgressElement => Role::progressbar,
        // https://www.w3.org/TR/html-aria/#el-selectedcontent
        NodeClassId::HTMLSelectedContentElement => Role::generic,
        // https://www.w3.org/TR/html-aria/#el-span
        NodeClassId::HTMLSpanElement => Role::generic,
        // https://www.w3.org/TR/html-aria/#el-details
        NodeClassId::HTMLSummaryElement => Role::button,
        // https://www.w3.org/TR/html-aria/#el-caption
        NodeClassId::HTMLTableCaptionElement => Role::caption,
        // https://www.w3.org/TR/html-aria/#el-table
        NodeClassId::HTMLTableElement => Role::table,
        // https://www.w3.org/TR/html-aria/#el-tr
        NodeClassId::HTMLTableRowElement => Role::row,
        // https://www.w3.org/TR/html-aria/#el-tbody
        // https://www.w3.org/TR/html-aria/#el-tfoot
        // https://www.w3.org/TR/html-aria/#el-thead
        NodeClassId::HTMLTableSectionElement => Role::rowgroup,
        // https://www.w3.org/TR/html-aria/#el-textarea
        NodeClassId::HTMLTextAreaElement => Role::textbox,
        // https://www.w3.org/TR/html-aria/#el-time
        NodeClassId::HTMLTimeElement => Role::time,
        // https://www.w3.org/TR/html-aria/#el-ul
        NodeClassId::HTMLUListElement => Role::list,
        _ => return None,
    })
}

/// The default ARIA role of the elements whose local name is the one given, for the local names whose elements all
/// have the same one.
const DEFAULT_ROLES_OF_LOCAL_NAMES: [(&str, AriaRole); 30] = [
    // https://www.w3.org/TR/html-aria/#el-address
    ("address", AriaRole::group),
    // https://www.w3.org/TR/html-aria/#el-article
    ("article", AriaRole::article),
    // https://www.w3.org/TR/html-aria/#el-b
    ("b", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-bdi
    ("bdi", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-bdo
    ("bdo", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-blockquote
    ("blockquote", AriaRole::blockquote),
    // https://www.w3.org/TR/html-aria/#el-code
    ("code", AriaRole::code),
    // https://w3c.github.io/html-aam/#el-dd
    ("dd", AriaRole::definition),
    // https://www.w3.org/TR/html-aria/#el-del
    ("del", AriaRole::deletion),
    // https://wpt.fyi/results/html-aam/dir-role.tentative.html
    ("dir", AriaRole::list),
    // https://w3c.github.io/html-aam/#el-dt
    ("dt", AriaRole::term),
    // https://www.w3.org/TR/html-aria/#el-dfn
    ("dfn", AriaRole::term),
    // https://www.w3.org/TR/html-aria/#el-em
    ("em", AriaRole::emphasis),
    // https://www.w3.org/TR/html-aria/#el-figure
    ("figure", AriaRole::figure),
    // https://www.w3.org/TR/html-aria/#el-hgroup
    ("hgroup", AriaRole::group),
    // https://www.w3.org/TR/html-aria/#el-i
    ("i", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-ins
    ("ins", AriaRole::insertion),
    // https://www.w3.org/TR/html-aria/#el-main
    ("main", AriaRole::main),
    // https://www.w3.org/TR/html-aria/#el-mark
    ("mark", AriaRole::mark),
    // https://www.w3.org/TR/html-aria/#el-nav
    ("nav", AriaRole::navigation),
    // https://www.w3.org/TR/html-aria/#el-q
    ("q", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-s
    ("s", AriaRole::deletion),
    // https://www.w3.org/TR/html-aria/#el-samp
    ("samp", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-search
    ("search", AriaRole::search),
    // https://www.w3.org/TR/html-aria/#el-small
    ("small", AriaRole::generic),
    // https://www.w3.org/TR/html-aria/#el-strong
    ("strong", AriaRole::strong),
    // https://www.w3.org/TR/html-aria/#el-sub
    ("sub", AriaRole::subscript),
    // https://www.w3.org/TR/html-aria/#el-summary
    ("summary", AriaRole::button),
    // https://www.w3.org/TR/html-aria/#el-sup
    ("sup", AriaRole::superscript),
    // https://www.w3.org/TR/html-aria/#el-u
    ("u", AriaRole::generic),
];

fn has_local_name(main_thread: &MainThread<'_>, element: NodeRef, local_name: &str) -> bool {
    element
        .read(main_thread)
        .as_element()
        .is_some_and(|element| units_equal_ascii(element.local_name().units(), local_name))
}

fn has_one_of_local_names(main_thread: &MainThread<'_>, element: NodeRef, local_names: &[&str]) -> bool {
    local_names
        .iter()
        .any(|local_name| has_local_name(main_thread, element, local_name))
}

/// The parent of `node` where it is an element.
fn parent_element(node: NodeRef) -> Option<NodeRef> {
    node.parent().filter(|parent| parent.is_element())
}

fn ancestor_elements(element: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(parent_element(element), |&ancestor| parent_element(ancestor))
}

fn role_or_default(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AriaRole> {
    role_from_raw(hooks::aria_step(main_thread, element, AriaStep::RoleOrDefault))
}

pub(crate) fn role_from_raw(role: u8) -> Option<AriaRole> {
    // SAFETY: C++ hands over an ARIA::Role, whose values AriaRole has, or ARIA_ROLE_NONE.
    (role != ARIA_ROLE_NONE).then(|| unsafe { core::mem::transmute::<u8, AriaRole>(role) })
}

fn accessible_name_is_empty(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    hooks::aria_step(main_thread, element, AriaStep::AccessibleNameIsEmpty) != 0
}

/// The default ARIA role of `input`, an input element.
fn input_default_role(main_thread: &MainThread<'_>, input: NodeRef) -> Option<AriaRole> {
    use AriaRole as Role;

    // http://wpt.live/html-aam/roles-dynamic-switch.tentative.window.html "Disconnected <input type=checkbox switch>"
    if !input.is_connected() {
        return None;
    }
    let has_attribute = |name: &str| {
        let element = input
            .read(main_thread)
            .as_element()
            .expect("an input element is an element");
        attribute(element, name).is_some()
    };
    match type_state(input) {
        // https://www.w3.org/TR/html-aria/#el-input-button
        INPUT_TYPE_STATE_BUTTON => Some(Role::button),
        // https://www.w3.org/TR/html-aria/#el-input-checkbox
        INPUT_TYPE_STATE_CHECKBOX => {
            // https://github.com/w3c/html-aam/issues/496
            if has_attribute("switch") {
                return Some(Role::switch_);
            }
            Some(Role::checkbox)
        }
        // https://www.w3.org/TR/html-aria/#el-input-image
        INPUT_TYPE_STATE_IMAGE_BUTTON => Some(Role::button),
        // https://www.w3.org/TR/html-aria/#el-input-number
        INPUT_TYPE_STATE_NUMBER => Some(Role::spinbutton),
        // https://www.w3.org/TR/html-aria/#el-input-radio
        INPUT_TYPE_STATE_RADIO_BUTTON => Some(Role::radio),
        // https://www.w3.org/TR/html-aria/#el-input-range
        INPUT_TYPE_STATE_RANGE => Some(Role::slider),
        // https://www.w3.org/TR/html-aria/#el-input-reset
        INPUT_TYPE_STATE_RESET_BUTTON => Some(Role::button),
        // https://www.w3.org/TR/html-aria/#el-input-submit
        INPUT_TYPE_STATE_SUBMIT_BUTTON => Some(Role::button),
        // https://www.w3.org/TR/html-aria/#el-input-text-list
        INPUT_TYPE_STATE_TEXT
        | INPUT_TYPE_STATE_SEARCH
        | INPUT_TYPE_STATE_TELEPHONE
        | INPUT_TYPE_STATE_URL
        | INPUT_TYPE_STATE_EMAIL
            if has_attribute("list") =>
        {
            Some(Role::combobox)
        }
        // https://www.w3.org/TR/html-aria/#el-input-search
        INPUT_TYPE_STATE_SEARCH => Some(Role::searchbox),
        // https://www.w3.org/TR/html-aria/#el-input-email
        // https://www.w3.org/TR/html-aria/#el-input-tel
        // https://www.w3.org/TR/html-aria/#el-input-text
        // https://www.w3.org/TR/html-aria/#el-input-url
        INPUT_TYPE_STATE_EMAIL | INPUT_TYPE_STATE_TELEPHONE | INPUT_TYPE_STATE_TEXT | INPUT_TYPE_STATE_URL => {
            Some(Role::textbox)
        }
        // https://www.w3.org/TR/html-aria/#el-input-color
        // https://www.w3.org/TR/html-aria/#el-input-date
        // https://www.w3.org/TR/html-aria/#el-input-datetime-local
        // https://www.w3.org/TR/html-aria/#el-input-file
        // https://www.w3.org/TR/html-aria/#el-input-hidden
        // https://www.w3.org/TR/html-aria/#el-input-month
        // https://www.w3.org/TR/html-aria/#el-input-password
        // https://www.w3.org/TR/html-aria/#el-input-time
        // https://www.w3.org/TR/html-aria/#el-input-week
        _ => None,
    }
}

/// The default ARIA role of `element`, an HTML element.
/// https://www.w3.org/TR/html-aria/#docconformance
fn default_role(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AriaRole> {
    use AriaRole as Role;

    // NB: A class whose elements' default role hangs on nothing but their class has no default_role() of its own.
    //     Being a customized built-in element changes none of those roles.
    let class_id = element.class_id();
    if let Some(role) = default_role_of_class(class_id) {
        return Some(role);
    }

    if class_id == NodeClassId::HTMLInputElement {
        return input_default_role(main_thread, element);
    }

    if matches!(class_id, NodeClassId::HTMLAnchorElement | NodeClassId::HTMLAreaElement) {
        // https://www.w3.org/TR/html-aria/#el-a-no-href
        // https://www.w3.org/TR/html-aria/#el-area-no-href
        if hooks::aria_step(main_thread, element, AriaStep::HyperlinkHrefIsEmpty) == 0 {
            return Some(Role::link);
        }
        // https://www.w3.org/TR/html-aria/#el-a
        // https://www.w3.org/TR/html-aria/#el-area
        return Some(Role::generic);
    }

    // https://www.w3.org/TR/html-aria/#el-li
    if class_id == NodeClassId::HTMLLIElement {
        for ancestor in ancestor_elements(element) {
            if role_or_default(main_thread, ancestor) == Some(Role::list) {
                return Some(Role::listitem);
            }
        }
        // https://w3c.github.io/core-aam/#roleMappingComputedRole
        // When an element has a role but is not contained in the required context (for example, an orphaned listitem
        // without the required accessible parent of role list), User Agents MUST ignore the role token, and return the
        // computedrole as if the ignored role token had not been included.
        return Some(Role::none);
    }

    if class_id == NodeClassId::HTMLTableCellElement {
        // A cell that isn't in a table (one a script inserted into some other element, e.g.) has none of the roles
        // below.
        let table = core::iter::successors(element.parent(), |ancestor| ancestor.parent())
            .find(|ancestor| ancestor.class_id() == NodeClassId::HTMLTableElement)?;

        if has_local_name(main_thread, element, "th") {
            // https://w3c.github.io/html-aam/#el-th-columnheader
            // th (is a column header or column group header): columnheader role
            // https://w3c.github.io/html-aam/#el-th-rowheader
            // th (is a row header or row group header): rowheader role
            // Which of those a th is, the HTML table model derives from its scope attribute: A header cell "is said to
            // be a column header if any of the following are true: the cell's scope attribute is in the Column state;
            // or the cell's scope attribute is in the Auto state, and there are no data cells in any of the cells
            // covering slots with y-coordinates y .. y+height-1", and likewise "a row header if any of the following
            // are true: the cell's scope attribute is in the Row state; or the cell's scope attribute is in the Auto
            // state, the cell is not a column header, and there are no data cells in any of the cells covering slots
            // with x-coordinates x .. x+width-1". The colgroup and rowgroup keywords make it a column group header or
            // a row group header. Blink (AXNodeObject::DetermineTableCellRole), WebKit
            // (AccessibilityNodeObject::isColumnHeader) and Gecko (HTMLTableHeaderCellAccessible::NativeRole) all map
            // the four keywords this way before any heuristic.
            // https://html.spec.whatwg.org/multipage/tables.html#column-header
            let scope_is_one_of = |keywords: [&str; 2]| {
                let cell = element
                    .read(main_thread)
                    .as_element()
                    .expect("a th element is an element");
                attribute_in_no_namespace(cell, "scope").is_some_and(|scope| {
                    keywords
                        .iter()
                        .any(|keyword| equals_ignoring_case(scope.units(), keyword))
                })
            };
            if scope_is_one_of(["col", "colgroup"]) {
                return Some(Role::columnheader);
            }
            if scope_is_one_of(["row", "rowgroup"]) {
                return Some(Role::rowheader);
            }
            for ancestor in ancestor_elements(element) {
                // AD-HOC: The ancestor checks here aren’t explicitly defined in the spec, but implicitly follow from
                //         what the spec does state, and from the physical placement/layout of elements. Also, the
                //         el-th and el-th-in-row tests at https://wpt.fyi/results/html-aam/table-roles.html require
                //         doing these ancestor checks — and implementing them causes the behavior to match that of
                //         other engines.
                if has_local_name(main_thread, ancestor, "thead") {
                    return Some(Role::columnheader);
                }
                if has_local_name(main_thread, ancestor, "tbody") {
                    return Some(Role::rowheader);
                }
            }
        }
        // https://w3c.github.io/html-aam/#el-td
        // https://w3c.github.io/html-aam/#el-th/
        // (ancestor table element has table role)
        if role_or_default(main_thread, table) == Some(Role::table) {
            return Some(Role::cell);
        }
        // https://w3c.github.io/html-aam/#el-td-gridcell
        // https://w3c.github.io/html-aam/#el-th-gridcell
        // (ancestor table element has grid or treegrid role)
        if matches!(role_or_default(main_thread, table), Some(Role::grid | Role::treegrid)) {
            return Some(Role::gridcell);
        }
        return None;
    }

    // https://html.spec.whatwg.org/multipage/dom.html#wai-aria
    // In addition to the rules there, for a custom element element, the default ARIA role semantics are determined as
    // follows:
    if hooks::aria_step(main_thread, element, AriaStep::IsCustom) != 0 {
        // 1. Let map be element's internal content attribute map.
        // 2. If map["role"] exists, then return it.
        let role = hooks::aria_step(main_thread, element, AriaStep::DefaultSemanticsRole);
        if role != ARIA_ROLE_NOT_IN_MAP {
            return role_from_raw(role);
        }

        // 3. Return no role.
        // AD-HOC: A customized built-in element keeps the default role of the element it extends, so we fall
        //         through to the rules below, which give no role to an autonomous custom element.
    }

    // https://www.w3.org/TR/html-aria/#el-aside
    if has_local_name(main_thread, element, "aside") {
        // https://w3c.github.io/html-aam/#el-aside
        for ancestor in ancestor_elements(element) {
            if has_one_of_local_names(main_thread, ancestor, &["article", "aside", "nav", "section"])
                && accessible_name_is_empty(main_thread, element)
            {
                return Some(Role::generic);
            }
        }
        // https://w3c.github.io/html-aam/#el-aside-ancestorbodymain
        return Some(Role::complementary);
    }

    // https://www.w3.org/TR/html-aria/#el-footer
    // https://www.w3.org/TR/html-aria/#el-header
    let is_footer = has_local_name(main_thread, element, "footer");
    if is_footer || has_local_name(main_thread, element, "header") {
        // If not a descendant of an article, aside, main, nav or section element, or an element with role=article,
        // complementary, main, navigation or region then (footer) role=contentinfo (header) role=banner. Otherwise,
        // role=generic.
        for ancestor in ancestor_elements(element) {
            if has_one_of_local_names(main_thread, ancestor, &["article", "aside", "main", "nav", "section"])
                || matches!(
                    role_or_default(main_thread, ancestor),
                    Some(Role::article | Role::complementary | Role::main | Role::navigation | Role::region)
                )
            {
                return Some(if is_footer {
                    Role::sectionfooter
                } else {
                    Role::sectionheader
                });
            }
        }
        // then (footer) role=contentinfo.
        // (header) role=banner
        return Some(if is_footer { Role::contentinfo } else { Role::banner });
    }

    // https://www.w3.org/TR/html-aria/#el-section
    if has_local_name(main_thread, element, "section") {
        // role=region if the section element has an accessible name
        if !accessible_name_is_empty(main_thread, element) {
            return Some(Role::region);
        }
        // Otherwise, role=generic
        return Some(Role::generic);
    }

    DEFAULT_ROLES_OF_LOCAL_NAMES
        .iter()
        .find(|(local_name, _)| has_local_name(main_thread, element, local_name))
        .map(|(_, role)| *role)
}

/// Sets `role` to the default ARIA role of `element`, an HTML element, where it has one, and returns whether it does.
/// Runs no script.
/// https://www.w3.org/TR/html-aria/#docconformance
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_element_default_role(element: &NodeCell, role: &mut AriaRole) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: Guaranteed by the caller.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    default_role(&mut main_thread, element)
        .inspect(|default_role| *role = *default_role)
        .is_some()
}
