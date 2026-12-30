/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Sanitizer configurations, and the checks that the HTML parser makes with its own.

use ak::Utf16FlyString;
use ak::Utf16String;
use liburl_rust::BasicParseOptions;
use liburl_rust::basic_parse;

use crate::dom::strings::units_start_with_ascii;
use crate::html::hyperlink::XLINK_NAMESPACE;
use crate::namespace;

pub const HTML: &str = "http://www.w3.org/1999/xhtml";
pub const SVG: &str = "http://www.w3.org/2000/svg";
pub const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

/// A canonicalized SanitizerElementNamespace or SanitizerAttributeNamespace dictionary.
#[derive(Clone, PartialEq, Eq)]
pub struct SanitizerName {
    pub name: Utf16String,
    pub namespace_: Option<Utf16String>,
}

/// A canonicalized SanitizerElementNamespaceWithAttributes dictionary.
#[derive(Clone, PartialEq, Eq)]
pub struct SanitizerElementWithAttributes {
    pub element: SanitizerName,
    pub attributes: Option<Vec<SanitizerName>>,
    pub remove_attributes: Option<Vec<SanitizerName>>,
}

/// A canonicalized SanitizerConfig dictionary. Processing instructions are represented by their target.
#[derive(Clone, Default)]
pub struct SanitizerConfiguration {
    pub elements: Option<Vec<SanitizerElementWithAttributes>>,
    pub remove_elements: Option<Vec<SanitizerName>>,
    pub replace_with_children_elements: Option<Vec<SanitizerName>>,
    pub processing_instructions: Option<Vec<Utf16String>>,
    pub remove_processing_instructions: Option<Vec<Utf16String>>,
    pub attributes: Option<Vec<SanitizerName>>,
    pub remove_attributes: Option<Vec<SanitizerName>>,
    pub comments: Option<bool>,
    pub data_attributes: Option<bool>,
    pub javascript_urls: Option<bool>,
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-action
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SanitizerAction {
    Keep,
    Remove,
    ReplaceWithChildren,
}

pub fn sanitizer_list_contains(list: Option<&[SanitizerName]>, item: &SanitizerName) -> bool {
    list.is_some_and(|list| list.contains(item))
}

pub fn find_element<'a>(
    elements: Option<&'a [SanitizerElementWithAttributes]>,
    name: &SanitizerName,
) -> Option<&'a SanitizerElementWithAttributes> {
    elements?.iter().find(|element| element.element == *name)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-config-allows-comments
pub(crate) fn sanitizer_config_allows_comments(configuration: &SanitizerConfiguration) -> bool {
    // Return true if configuration["comments"] is true; otherwise false.
    configuration.comments == Some(true)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-config-allows-processing-instruction-target
pub(crate) fn sanitizer_config_allows_processing_instruction_target(
    pi_target: &Utf16String,
    configuration: &SanitizerConfiguration,
) -> bool {
    // 1. Let pi be «[ "target" → piTarget ]».
    // 2. If configuration["processingInstructions"] exists, then return whether configuration["processingInstructions"]
    //    contains pi.
    if let Some(list) = &configuration.processing_instructions {
        return list.contains(pi_target);
    }

    // 3. If configuration["removeProcessingInstructions"] exists and configuration["removeProcessingInstructions"]
    //    contains pi, then return false.
    // 4. Return true.
    let removed = configuration.remove_processing_instructions.as_ref();
    !removed.is_some_and(|list| list.contains(pi_target))
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#get-the-sanitizer-action-for-an-element-name
pub(crate) fn sanitizer_action_for_element_name(
    local_name: &Utf16FlyString,
    namespace_: Option<&Utf16FlyString>,
    configuration: &SanitizerConfiguration,
) -> SanitizerAction {
    // 1. Let elementName be «[ "name" → localName, "namespace" → namespace ]».
    let element_name = SanitizerName {
        name: Utf16String::from(local_name),
        namespace_: namespace_.map(Utf16String::from),
    };

    // 2. If configuration["replaceWithChildrenElements"] exists and configuration["replaceWithChildrenElements"]
    //    contains elementName, then return "Replace with children".
    if sanitizer_list_contains(configuration.replace_with_children_elements.as_deref(), &element_name) {
        return SanitizerAction::ReplaceWithChildren;
    }

    // 3. If configuration["elements"] exists:
    if configuration.elements.is_some() {
        // 1. If there is no item in configuration["elements"] whose name member is localName and whose namespace
        //    member is namespace, then return "Remove".
        if find_element(configuration.elements.as_deref(), &element_name).is_none() {
            return SanitizerAction::Remove;
        }
    }
    // 4. Otherwise, if configuration["removeElements"] contains elementName, then return "Remove".
    else if sanitizer_list_contains(configuration.remove_elements.as_deref(), &element_name) {
        return SanitizerAction::Remove;
    }

    // 5. Return "Keep".
    SanitizerAction::Keep
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#contains-a-javascript:-url
fn contains_a_javascript_url(value: &Utf16String) -> bool {
    // 1. Let url be the result of running the basic URL parser on value.
    let url = basic_parse(value.as_units(), BasicParseOptions::new());

    // 2. If url is failure, then return false.
    let Some(url) = url else {
        return false;
    };

    // 3. Return true if url's scheme is "javascript", and false otherwise.
    url.scheme() == "javascript"
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#built-in-navigating-url-attributes-list
fn built_in_navigating_url_attributes_list_matches(
    element_name: &SanitizerName,
    attribute_name: &SanitizerName,
) -> bool {
    // The built-in navigating URL attributes list corresponds to all HTML elements marked with navigating URL
    // attributes in their normative definitions, as well as the element-attribute pairs represented in the following
    // table.
    const LIST: &[(&str, &str, &str, Option<&str>)] = &[
        ("a", HTML, "href", None),
        ("area", HTML, "href", None),
        ("form", HTML, "action", None),
        ("input", HTML, "formaction", None),
        ("button", HTML, "formaction", None),
        ("a", SVG, "href", None),
        ("a", SVG, "href", Some(XLINK_NAMESPACE)),
    ];
    for &(element, namespace_, attribute, attribute_namespace) in LIST {
        if element_name.name != element
            || element_name
                .namespace_
                .as_ref()
                .is_none_or(|value| *value != namespace_)
        {
            continue;
        }
        if attribute_name.name != attribute {
            continue;
        }
        if let Some(namespace_) = attribute_namespace {
            if attribute_name
                .namespace_
                .as_ref()
                .is_some_and(|value| *value == namespace_)
            {
                return true;
            }
        } else if attribute_name.namespace_.is_none() {
            return true;
        }
    }
    false
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#built-in-animating-url-attributes-list
fn built_in_animating_url_attributes_list_contains(
    element_name: &SanitizerName,
    attribute_name: &SanitizerName,
) -> bool {
    if element_name.namespace_.as_ref().is_none_or(|value| *value != SVG) || attribute_name.namespace_.is_some() {
        return false;
    }
    if attribute_name.name != "attributeName" {
        return false;
    }
    ["animate", "animateTransform", "set"]
        .iter()
        .any(|name| element_name.name == *name)
}

/// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#sanitizer-config-allows-an-attribute
pub(crate) fn sanitizer_config_allows_attribute(
    local_name: &Utf16FlyString,
    namespace_: Option<&Utf16FlyString>,
    value: &Utf16String,
    element_local_name: &Utf16FlyString,
    element_namespace: Option<&Utf16FlyString>,
    configuration: &SanitizerConfiguration,
) -> bool {
    // 1. Let attrName be «[ "name" → localName, "namespace" → namespace ]».
    let attribute_name = SanitizerName {
        name: Utf16String::from(local_name),
        namespace_: namespace_.map(Utf16String::from),
    };

    // 2. Let elementName be «[ "name" → elementLocalName, "namespace" → elementNamespace ]».
    let element_name = SanitizerName {
        name: Utf16String::from(element_local_name),
        namespace_: element_namespace.map(Utf16String::from),
    };

    // 3. Let elementWithLocalAttributes be «[ ]».
    // 4. If configuration["elements"] exists and there is an item element in configuration["elements"] whose name
    //    member is elementLocalName and whose namespace member is elementNamespace, then set
    //    elementWithLocalAttributes to element.
    let element_with_local_attributes = find_element(configuration.elements.as_deref(), &element_name);
    let no_attributes = None;
    let local_attributes = element_with_local_attributes.map_or(&no_attributes, |element| &element.attributes);
    let local_remove_attributes =
        element_with_local_attributes.map_or(&no_attributes, |element| &element.remove_attributes);

    // 5. If elementWithLocalAttributes["removeAttributes"] exists and elementWithLocalAttributes["removeAttributes"]
    //    contains attrName, then return false.
    if sanitizer_list_contains(local_remove_attributes.as_deref(), &attribute_name) {
        return false;
    }
    // 6. Otherwise, if configuration["attributes"] exists:
    else if let Some(attributes) = &configuration.attributes {
        // 1. If configuration["attributes"] does not contain attrName and elementWithLocalAttributes["attributes"]
        //    with default « » does not contain attrName, and if "data-" is not a code unit prefix of localName or
        //    namespace is not null or configuration["dataAttributes"] is not true, then return false.
        if !attributes.contains(&attribute_name)
            && !sanitizer_list_contains(local_attributes.as_deref(), &attribute_name)
            && (!units_start_with_ascii(local_name.as_units(), "data-")
                || namespace_.is_some()
                || configuration.data_attributes != Some(true))
        {
            return false;
        }
    }
    // 7. Otherwise:
    else {
        // 1. If elementWithLocalAttributes["attributes"] exists and elementWithLocalAttributes["attributes"] does not
        //    contain attrName, then return false.
        if local_attributes
            .as_ref()
            .is_some_and(|list| !list.contains(&attribute_name))
        {
            return false;
        }

        // 2. Otherwise, if configuration["removeAttributes"] exists and configuration["removeAttributes"] contains
        //    attrName, then return false.
        if sanitizer_list_contains(configuration.remove_attributes.as_deref(), &attribute_name) {
            return false;
        }
    }

    // 8. If configuration["javascriptURLs"] is true, then return true.
    if configuration.javascript_urls == Some(true) {
        return true;
    }

    // 9. If the pair (elementName, attrName) matches an entry in the built-in navigating URL attributes list, and if
    //    value contains a javascript: URL, then return false.
    if built_in_navigating_url_attributes_list_matches(&element_name, &attribute_name)
        && contains_a_javascript_url(value)
    {
        return false;
    }

    // 10. If elementNamespace is the MathML namespace, localName is "href", namespace is null or the XLink namespace,
    //     and value contains a javascript: URL, then return false.
    if element_namespace == Some(&namespace::MATHML)
        && attribute_name.name == "href"
        && attribute_name
            .namespace_
            .as_ref()
            .is_none_or(|value| *value == XLINK_NAMESPACE)
        && contains_a_javascript_url(value)
    {
        return false;
    }

    // 11. If the built-in animating URL attributes list contains the pair (elementName, attrName), and value is "href"
    //     or "xlink:href", then return false.
    if built_in_animating_url_attributes_list_contains(&element_name, &attribute_name)
        && (*value == "href" || *value == "xlink:href")
    {
        return false;
    }

    // 12. Return true.
    true
}
