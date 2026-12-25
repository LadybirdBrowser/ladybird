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

use ak::Utf16StringUnits;

use crate::dom::element::as_element;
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
use crate::dom::hooks::AccessibleNameElements;
use crate::dom::hooks::AriaStep;
use crate::dom::id_map::get_an_element_by_id;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::{descendant_text_content, flat_tree_parent};
use crate::dom::rooted_nodes::with_rooted_node_list;
use crate::editing::algorithms::has_local_name;
use crate::html::input_state::type_state;
use crate::html::microsyntaxes::code_units;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::stage::MainThread;
use libwebcommon_rust::infra::strings::split_on_ascii_whitespace;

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

/// The parent of `node` in the flat tree, where it is an element. The accessibility tree follows the flat tree, so the
/// context a role depends on does too.
fn flat_tree_parent_element(node: NodeRef) -> Option<NodeRef> {
    flat_tree_parent(node).filter(|parent| parent.is_element())
}

fn ancestor_elements(element: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(flat_tree_parent_element(element), |&ancestor| {
        flat_tree_parent_element(ancestor)
    })
}

/// How to tell if an element has the accessible name that a form or region role, or the default role of an aside or
/// section element, depends on.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameCheck {
    /// By computing the name.
    ComputedName,
    /// By the attributes that authors name elements with. A name computation looks up every role this way: Computing
    /// another name for a role could lead back to the name being computed, and never end.
    NamingAttributes,
}

/// The role of `element`, as C++'s ARIA::ARIAMixin::role_or_default() works it out.
/// https://w3c.github.io/core-aam/#roleMappingComputedRole
pub(crate) fn role_or_default(main_thread: &mut MainThread<'_>, element: NodeRef) -> Option<AriaRole> {
    role_with_name_check(main_thread, element, NameCheck::ComputedName)
}

pub(crate) fn role_with_name_check(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name_check: NameCheck,
) -> Option<AriaRole> {
    role_from_role_attribute_value(main_thread, element, name_check)
        .or_else(|| element_default_role(main_thread, element, name_check))
}

/// The role that the role attribute of `element` gives it.
/// https://www.w3.org/TR/wai-aria-1.2/#introroles
fn role_from_role_attribute_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name_check: NameCheck,
) -> Option<AriaRole> {
    // 1. Use the rules of the host language to detect that an element has a role attribute and to identify the attribute value string for it.
    let role = code_units(attribute(as_element(main_thread, element), ak::fly_string_raw!("role"))?.units());
    role_from_role_value(
        main_thread,
        element,
        Utf16StringUnits::Utf16(&role),
        RoleSource::RoleAttribute,
        name_check,
    )
}

fn role_from_raw(role: u8) -> Option<AriaRole> {
    // SAFETY: C++ hands over an ARIA::Role, whose values AriaRole has, or ARIA_ROLE_NONE.
    (role != ARIA_ROLE_NONE).then(|| unsafe { core::mem::transmute::<u8, AriaRole>(role) })
}

fn has_accessible_name(main_thread: &mut MainThread<'_>, element: NodeRef, name_check: NameCheck) -> bool {
    match name_check {
        NameCheck::ComputedName => hooks::aria_step(main_thread, element, AriaStep::AccessibleNameIsEmpty) == 0,
        NameCheck::NamingAttributes => has_naming_attribute(main_thread, element),
    }
}

/// Whether `element` has an aria-labelledby that refers to an element, or an aria-label or title that is not blank.
fn has_naming_attribute(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // SAFETY: The call is made on the main thread.
    let is_labelled_by_an_element = unsafe {
        with_rooted_node_list(|labels| {
            hooks::accessible_name_elements(main_thread, element, AccessibleNameElements::LabelledBy, labels);
            !labels.is_empty()
        })
    };
    is_labelled_by_an_element
        || hooks::aria_step(main_thread, element, AriaStep::HasNonBlankAriaLabel) != 0
        || attribute(as_element(main_thread, element), ak::fly_string_raw!("title"))
            .is_some_and(|title| is_not_blank(title.units()))
}

/// The default ARIA role of `input`, an input element.
fn input_default_role(main_thread: &MainThread<'_>, input: NodeRef) -> Option<AriaRole> {
    use AriaRole as Role;

    // http://wpt.live/html-aam/roles-dynamic-switch.tentative.window.html "Disconnected <input type=checkbox switch>"
    if !input.is_connected() {
        return None;
    }
    let has_attribute = |name: usize| {
        let element = as_element(main_thread, input);
        attribute(element, name).is_some()
    };
    match type_state(input) {
        // https://www.w3.org/TR/html-aria/#el-input-button
        INPUT_TYPE_STATE_BUTTON => Some(Role::button),
        // https://www.w3.org/TR/html-aria/#el-input-checkbox
        INPUT_TYPE_STATE_CHECKBOX => {
            // https://github.com/w3c/html-aam/issues/496
            if has_attribute(ak::fly_string_raw!("switch")) {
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
            if has_attribute(ak::fly_string_raw!("list")) =>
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
/// Whether every code unit is an ASCII space, as AK::is_ascii_space() has it, which includes U+000B VERTICAL TAB.
fn is_all_ascii_space(units: Utf16StringUnits<'_>) -> bool {
    let is_space = |unit: u16| matches!(unit, 0x09..=0x0D | 0x20);
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
            units.iter().all(|&unit| is_space(u16::from(unit)))
        }
        Utf16StringUnits::Utf16(units) => units.iter().all(|&unit| is_space(unit)),
    }
}

fn image_default_role(main_thread: &MainThread<'_>, image: NodeRef) -> AriaRole {
    use AriaRole as Role;

    let element = as_element(main_thread, image);
    // https://www.w3.org/TR/html-aria/#el-img
    // https://www.w3.org/TR/html-aria/#el-img-no-alt
    // https://w3c.github.io/aria/#image
    // NOTE: The "image" role value is a synonym for the older "img" role value; however, the el-img test in
    //       https://wpt.fyi/results/html-aam/roles.html expects the value to be "image" (not "img").
    // NB: Only an alt attribute that is present and empty makes an img decorative. A missing alt is not a
    //     declaration that the image says nothing.
    if attribute_in_no_namespace(element, ak::fly_string_raw!("alt")).is_none_or(|alt| !alt.units().is_empty()) {
        return Role::image;
    }
    // https://www.w3.org/TR/html-aam/#el-img-empty-alt
    // An img whose alt is empty is decorative, and its implicit role none keeps it out of the accessibility tree. But
    // an accessible name from another naming mechanism restores the image role — and that's aria-label or
    // aria-labelledby: a title doesn't override an empty alt, and an empty or whitespace-only aria-label names
    // nothing (the el-img-empty-alt-* tests in https://wpt.fyi/results/html-aam/roles-contextual.html). The
    // aria-labelledby check is the one the name computation makes, so the role comes back exactly when a name would.
    // WebKit does the same (hasARIAAccNameAttribute() in AccessibilityRenderObject::computeIsIgnored()); Blink
    // (AXNodeObject::ShouldIncludeBasedOnSemantics()) and Gecko (nsAccessibilityService::ShouldCreateImgAccessible())
    // keep the img for any ARIA attribute, an empty one included, and fail the empty and whitespace-only tests.
    if attribute_in_no_namespace(element, ak::fly_string_raw!("aria-label"))
        .is_some_and(|label| !is_all_ascii_space(label.units()))
    {
        return Role::image;
    }
    if let Some(labelled_by) = attribute_in_no_namespace(element, ak::fly_string_raw!("aria-labelledby")) {
        let document = image.document();
        if split_on_ascii_whitespace(labelled_by.units()).any(|id| get_an_element_by_id(document, id).is_some()) {
            return Role::image;
        }
    }
    // https://www.w3.org/TR/html-aria/#el-img-empty-alt
    // NOTE: The "none" role value is a synonym for the older "presentation" role value; however, the el-img-alt-no-value
    //       test in https://wpt.fyi/results/html-aam/roles.html expects the value to be "none" (not "presentation").
    Role::none
}

/// The default role of `select`, a select element.
fn select_default_role(main_thread: &MainThread<'_>, select: NodeRef) -> AriaRole {
    let element = as_element(main_thread, select);
    // https://www.w3.org/TR/html-aria/#el-select-multiple-or-size-greater-1
    if attribute(element, ak::fly_string_raw!("multiple")).is_some() {
        return AriaRole::listbox;
    }
    if let Some(size) = attribute(element, ak::fly_string_raw!("size"))
        && size_as_ak_number(size.units()).is_some_and(|size| size > 1)
    {
        return AriaRole::listbox;
    }
    // https://www.w3.org/TR/html-aria/#el-select
    AriaRole::combobox
}

/// The integer that `units` spell between leading and trailing whitespace, with an optional sign before its digits, or
/// None where it does not fit into an i32, as AK's to_number<int>() reads it.
fn size_as_ak_number(units: Utf16StringUnits<'_>) -> Option<i32> {
    let units = crate::html::microsyntaxes::code_units(units);
    let is_whitespace = |unit: &u16| matches!(*unit, 0x20 | 0x09 | 0x0A | 0x0B | 0x0C | 0x0D);
    let start = units.iter().position(|unit| !is_whitespace(unit))?;
    let end = units.iter().rposition(|unit| !is_whitespace(unit))? + 1;
    let number = &units[start..end];
    let digits = match number.first() {
        Some(&unit) if unit == u16::from(b'-') || unit == u16::from(b'+') => &number[1..],
        _ => number,
    };
    if digits.is_empty()
        || !digits
            .iter()
            .all(|&unit| (u16::from(b'0')..=u16::from(b'9')).contains(&unit))
    {
        return None;
    }
    i32::try_from(crate::html::microsyntaxes::integer_digits_value(number)?).ok()
}

fn default_role(main_thread: &mut MainThread<'_>, element: NodeRef, name_check: NameCheck) -> Option<AriaRole> {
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

    if class_id == NodeClassId::HTMLSelectElement {
        return Some(select_default_role(main_thread, element));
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

    if class_id == NodeClassId::HTMLImageElement {
        return Some(image_default_role(main_thread, element));
    }

    // https://www.w3.org/TR/html-aria/#el-li
    if class_id == NodeClassId::HTMLLIElement {
        for ancestor in ancestor_elements(element) {
            if role_with_name_check(main_thread, ancestor, name_check) == Some(Role::list) {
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

        if has_local_name(element, &["th"]) {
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
                let cell = as_element(main_thread, element);
                attribute_in_no_namespace(cell, ak::fly_string_raw!("scope")).is_some_and(|scope| {
                    keywords
                        .iter()
                        .any(|keyword| scope.units().eq_ignore_ascii_case(keyword))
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
                if has_local_name(ancestor, &["thead"]) {
                    return Some(Role::columnheader);
                }
                if has_local_name(ancestor, &["tbody"]) {
                    return Some(Role::rowheader);
                }
            }
        }
        // https://w3c.github.io/html-aam/#el-td
        // https://w3c.github.io/html-aam/#el-th/
        // (ancestor table element has table role)
        if role_with_name_check(main_thread, table, name_check) == Some(Role::table) {
            return Some(Role::cell);
        }
        // https://w3c.github.io/html-aam/#el-td-gridcell
        // https://w3c.github.io/html-aam/#el-th-gridcell
        // (ancestor table element has grid or treegrid role)
        if matches!(
            role_with_name_check(main_thread, table, name_check),
            Some(Role::grid | Role::treegrid)
        ) {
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
        let step = match name_check {
            NameCheck::ComputedName => AriaStep::DefaultSemanticsRole,
            NameCheck::NamingAttributes => AriaStep::DefaultSemanticsRoleByNamingAttributes,
        };
        let role = hooks::aria_step(main_thread, element, step);
        if role != ARIA_ROLE_NOT_IN_MAP {
            return role_from_raw(role);
        }

        // 3. Return no role.
        // AD-HOC: A customized built-in element keeps the default role of the element it extends, so we fall
        //         through to the rules below, which give no role to an autonomous custom element.
    }

    // https://www.w3.org/TR/html-aria/#el-aside
    if has_local_name(element, &["aside"]) {
        // https://w3c.github.io/html-aam/#el-aside
        for ancestor in ancestor_elements(element) {
            if has_local_name(ancestor, &["article", "aside", "nav", "section"])
                && !has_accessible_name(main_thread, element, name_check)
            {
                return Some(Role::generic);
            }
        }
        // https://w3c.github.io/html-aam/#el-aside-ancestorbodymain
        return Some(Role::complementary);
    }

    // https://www.w3.org/TR/html-aria/#el-footer
    // https://www.w3.org/TR/html-aria/#el-header
    let is_footer = has_local_name(element, &["footer"]);
    if is_footer || has_local_name(element, &["header"]) {
        // If not a descendant of an article, aside, main, nav or section element, or an element with role=article,
        // complementary, main, navigation or region then (footer) role=contentinfo (header) role=banner. Otherwise,
        // role=generic.
        for ancestor in ancestor_elements(element) {
            if has_local_name(ancestor, &["article", "aside", "main", "nav", "section"])
                || matches!(
                    role_with_name_check(main_thread, ancestor, name_check),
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
    if has_local_name(element, &["section"]) {
        // role=region if the section element has an accessible name
        if has_accessible_name(main_thread, element, name_check) {
            return Some(Role::region);
        }
        // Otherwise, role=generic
        return Some(Role::generic);
    }

    DEFAULT_ROLES_OF_LOCAL_NAMES
        .iter()
        .find(|(local_name, _)| has_local_name(element, &[local_name]))
        .map(|(_, role)| *role)
}

/// Whether `units` holds more than ASCII whitespace.
fn is_not_blank(units: Utf16StringUnits<'_>) -> bool {
    !is_all_ascii_space(units)
}

// https://w3c.github.io/svg-aam/#include_elements
fn svg_should_include_in_accessibility_tree(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name_check: NameCheck,
) -> bool {
    // NB: Whether the element has a role token decides inclusion, so the name-dependent landmark check doesn't apply
    //     here.
    let role_value =
        attribute(as_element(main_thread, element), ak::fly_string_raw!("role")).map(|role| code_units(role.units()));
    let role = role_value.and_then(|role_value| {
        role_from_role_value(
            main_thread,
            element,
            Utf16StringUnits::Utf16(&role_value),
            RoleSource::DefaultSemantics,
            name_check,
        )
    });
    let has_title_or_desc = element.children().any(|child| {
        (child.class_id() == NodeClassId::SVGTitleElement || child.class_id() == NodeClassId::SVGDescElement)
            && is_not_blank(descendant_text_content(main_thread, child).as_units())
    });
    let has_non_blank_attribute =
        |name| attribute(as_element(main_thread, element), name).is_some_and(|value| is_not_blank(value.units()));
    // TODO: Add support for the SVG tabindex attribute, and include a check for it here.
    has_title_or_desc
        || has_non_blank_attribute(ak::fly_string_raw!("aria-label"))
        || has_non_blank_attribute(ak::fly_string_raw!("aria-labelledby"))
        || has_non_blank_attribute(ak::fly_string_raw!("aria-describedby"))
        || role.is_some_and(|role| is_abstract_role(role) && role != AriaRole::none && role != AriaRole::presentation)
}

/// The default ARIA role of `element`, an SVG element.
fn svg_default_role(main_thread: &mut MainThread<'_>, element: NodeRef, name_check: NameCheck) -> AriaRole {
    use AriaRole as Role;

    // https://w3c.github.io/svg-aam/#mapping_role_table
    let svg = as_element(main_thread, element);
    if has_local_name(element, &["a"])
        && (attribute(svg, ak::fly_string_raw!("href")).is_some()
            || attribute(svg, ak::fly_string_raw!("xlink:href")).is_some())
    {
        return Role::link;
    }
    if has_local_name(element, &["foreignObject", "g"])
        && svg_should_include_in_accessibility_tree(main_thread, element, name_check)
    {
        return Role::group;
    }
    if has_local_name(element, &["image"]) && svg_should_include_in_accessibility_tree(main_thread, element, name_check)
    {
        return Role::image;
    }
    if has_local_name(element, &["circle"])
        && svg_should_include_in_accessibility_tree(main_thread, element, name_check)
    {
        return Role::graphicssymbol;
    }
    if has_local_name(element, &["ellipse", "path", "polygon", "polyline"])
        && svg_should_include_in_accessibility_tree(main_thread, element, name_check)
    {
        return Role::graphicssymbol;
    }
    Role::generic
}

/// The default ARIA role of `element`, where it has one. Runs no script.
pub(crate) fn element_default_role(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    name_check: NameCheck,
) -> Option<AriaRole> {
    let class_id = element.class_id();
    if class_id.is_a(NodeClassId::HTMLElement) {
        return default_role(main_thread, element, name_check);
    }
    if class_id.is_a(NodeClassId::SVGElement) {
        return Some(svg_default_role(main_thread, element, name_check));
    }
    // https://www.w3.org/TR/html-aria/#el-math
    if class_id.is_a(NodeClassId::MathMLElement) && has_local_name(element, &["math"]) {
        return Some(AriaRole::math);
    }
    None
}

/// Sets `role` to the default ARIA role of `element` where it has one, and returns whether it does.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_element_default_role(element: &NodeCell, role: &mut AriaRole) -> bool {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    element_default_role(&mut main_thread, element, NameCheck::ComputedName)
        .inspect(|default_role| *role = *default_role)
        .is_some()
}

/// The names of the roles, by AriaRole.
/// https://w3c.github.io/aria/#role_definitions
const ROLE_NAMES: [&str; 102] = [
    "alert",
    "alertdialog",
    "application",
    "article",
    "banner",
    "blockquote",
    "button",
    "caption",
    "cell",
    "checkbox",
    "code",
    "columnheader",
    "combobox",
    "command",
    "complementary",
    "composite",
    "contentinfo",
    "definition",
    "deletion",
    "dialog",
    "directory",
    "document",
    "emphasis",
    "feed",
    "figure",
    "form",
    "generic",
    "graphics-document",
    "graphics-object",
    "graphics-symbol",
    "grid",
    "gridcell",
    "group",
    "heading",
    "image",
    "img",
    "input",
    "insertion",
    "landmark",
    "link",
    "list",
    "listbox",
    "listitem",
    "log",
    "main",
    "mark",
    "marquee",
    "math",
    "meter",
    "menu",
    "menubar",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "navigation",
    "none",
    "note",
    "option",
    "paragraph",
    "presentation",
    "progressbar",
    "radio",
    "radiogroup",
    "range",
    "region",
    "roletype",
    "row",
    "rowgroup",
    "rowheader",
    "scrollbar",
    "search",
    "searchbox",
    "section",
    "sectionfooter",
    "sectionhead",
    "sectionheader",
    "select",
    "separator",
    "slider",
    "spinbutton",
    "status",
    "strong",
    "structure",
    "subscript",
    "suggestion",
    "superscript",
    "switch",
    "tab",
    "table",
    "tablist",
    "tabpanel",
    "term",
    "textbox",
    "time",
    "timer",
    "toolbar",
    "tooltip",
    "tree",
    "treegrid",
    "treeitem",
    "widget",
    "window",
];

/// The name of `role`.
/// https://w3c.github.io/aria/#role_definitions
pub(crate) fn role_name(role: AriaRole) -> &'static str {
    ROLE_NAMES[role as usize]
}

/// The role whose name `role_name` is, matched ASCII case-insensitively, as C++'s ARIA::role_from_string() matches.
fn role_from_string(role_name: Utf16StringUnits<'_>) -> Option<AriaRole> {
    let index = ROLE_NAMES
        .iter()
        .position(|name| role_name.eq_ignore_ascii_case(name))?;
    // SAFETY: The names are in the order of the roles, which AriaRole numbers from zero.
    Some(unsafe { core::mem::transmute::<u8, AriaRole>(index as u8) })
}

/// https://www.w3.org/TR/wai-aria-1.2/#abstract_roles
pub(crate) fn is_abstract_role(role: AriaRole) -> bool {
    use AriaRole as Role;
    matches!(
        role,
        Role::command
            | Role::composite
            | Role::input
            | Role::landmark
            | Role::range
            | Role::roletype
            | Role::section
            | Role::sectionhead
            | Role::select
            | Role::structure
            | Role::widget
            | Role::window
    )
}

/// The roles one of which an ancestor of an element must have for the element to take `role`, or none where `role`
/// has no such required context.
/// https://w3c.github.io/core-aam/#roleMappingComputedRole
fn required_context_roles(role: AriaRole) -> Option<&'static [AriaRole]> {
    use AriaRole as Role;
    Some(match role {
        Role::columnheader | Role::gridcell | Role::rowheader => &[Role::row],
        Role::listitem => &[Role::directory, Role::list],
        Role::menuitem | Role::menuitemcheckbox | Role::menuitemradio => &[Role::menu, Role::menubar],
        Role::option => &[Role::listbox],
        Role::row | Role::rowgroup => &[Role::table, Role::grid, Role::treegrid],
        Role::tab => &[Role::tablist],
        Role::treeitem => &[Role::tree],
        _ => return None,
    })
}

/// Where a role value comes from, as C++'s ARIA::ARIAMixin::RoleSource has it.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleSource {
    RoleAttribute,
    DefaultSemantics,
}

/// https://www.w3.org/TR/wai-aria-1.2/#introroles
fn role_from_role_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    role_string: Utf16StringUnits<'_>,
    source: RoleSource,
    name_check: NameCheck,
) -> Option<AriaRole> {
    use AriaRole as Role;

    // 2. Separate the attribute value string for that attribute into a sequence of whitespace-free substrings by separating on whitespace.
    // 3. Compare the substrings to all the names of the non-abstract WAI-ARIA roles. Case-sensitivity of the comparison inherits from the case-sensitivity of the host language.
    for role_name in split_on_ascii_whitespace(role_string) {
        let Some(role) = role_from_string(role_name) else {
            continue;
        };
        // NOTE: Per https://w3c.github.io/aria/#directory, "Authors are advised to treat directory as deprecated and to
        // use 'list'." Further, the "directory role == computedrole list" and "div w/directory role == computedrole
        // list" tests in https://wpt.fyi/results/wai-aria/role/synonym-roles.html expect "list", not "directory".
        if role == Role::directory {
            return Some(Role::list);
        }
        // NOTE: The "image" role value is a synonym for the older "img" role value; however, the "synonym img role ==
        // computedrole image" test in https://wpt.fyi/results/wai-aria/role/synonym-roles.html expects "image", not "img".
        if role == Role::img {
            return Some(Role::image);
        }
        // https://w3c.github.io/core-aam/#roleMappingComputedRole
        // When an element has a role but is not contained in the required context (for example, an orphaned listitem
        // without the required accessible parent of role list), User Agents MUST ignore the role token, and return the
        // computedrole as if the ignored role token had not been included.
        if let Some(context_roles) = required_context_roles(role) {
            let mut ancestor = flat_tree_parent_element(element);
            while let Some(current) = ancestor {
                if role_with_name_check(main_thread, current, name_check)
                    .is_some_and(|ancestor_role| context_roles.contains(&ancestor_role))
                {
                    return Some(role);
                }
                ancestor = flat_tree_parent_element(current);
            }
            continue;
        }
        // https://w3c.github.io/aria/#document-handling_author-errors_roles
        // Certain landmark roles require names from authors. In situations where an author has not specified names for
        // these landmarks, it is considered an authoring error. The user agent MUST treat such elements as if no role
        // had been provided. If a valid fallback role had been specified, or if the element had an implicit ARIA role,
        // then user agents would continue to expose that role, instead.
        // NB: A role from the default ARIA role semantics is an implicit role, so this only applies to the role
        //     attribute.
        if source == RoleSource::RoleAttribute
            && (role == Role::form || role == Role::region)
            && !match name_check {
                NameCheck::ComputedName => {
                    hooks::aria_step(main_thread, element, AriaStep::AccessibleNameWithoutRoleIsEmpty) == 0
                }
                NameCheck::NamingAttributes => has_naming_attribute(main_thread, element),
            }
        {
            continue;
        }
        if role == Role::none || role == Role::presentation {
            // https://w3c.github.io/aria/#conflict_resolution_presentation_none
            // If an element is focusable, user agents MUST ignore the none/presentation
            // role and expose the element with its implicit role.
            if hooks::aria_step(main_thread, element, AriaStep::IsFocusable) != 0 {
                continue;
            }
            // If an element has global WAI-ARIA states or properties, user agents MUST
            // ignore the none/presentation role and instead expose the element's implicit role.
            if hooks::aria_step(main_thread, element, AriaStep::HasGlobalAriaAttribute) != 0 {
                continue;
            }
            // NOTE: Per https://w3c.github.io/aria/#presentation, "the working group introduced 'none' as the preferred
            // synonym to the presentation role"; further, https://wpt.fyi/results/wai-aria/role/synonym-roles.html has
            // a "synonym presentation role == computedrole none" test that expects "none", not "presentation".
            if role == Role::presentation {
                return Some(Role::none);
            }
        }
        // 4. Use the first such substring in textual order that matches the name of a non-abstract WAI-ARIA role.
        if !is_abstract_role(role) {
            return Some(role);
        }
    }

    // https://www.w3.org/TR/wai-aria-1.2/#document-handling_author-errors_roles
    // If the role attribute contains no tokens matching the name of a non-abstract WAI-ARIA role, the user agent MUST treat the element as if no role had been provided.
    // https://www.w3.org/TR/wai-aria-1.2/#implicit_semantics
    None
}

/// The role that the role value whose raw word `role_string` is gives `element`, from `source`, as an ARIA::Role, or
/// ARIA_ROLE_NONE where it gives none.
///
/// # Safety
///
/// The element must be live, the string must be alive for the call, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_aria_role_from_role_value(
    element: &NodeCell,
    role_string: usize,
    source: RoleSource,
    name_check: NameCheck,
) -> u8 {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    // SAFETY: C++ lends the string for the call.
    let role_string = unsafe { ak::Utf16String::from_raw_borrowed(role_string) };
    role_from_role_value(&mut main_thread, element, role_string.as_units(), source, name_check)
        .map_or(ARIA_ROLE_NONE, |role| role as u8)
}
