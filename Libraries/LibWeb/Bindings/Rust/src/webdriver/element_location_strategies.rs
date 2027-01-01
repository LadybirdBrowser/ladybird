/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The element location strategies of WebDriver, https://w3c.github.io/webdriver/#element-retrieval

use core::cell::Cell;
use std::rc::Rc;

use ak::time::Duration;
use ak::{Span, Utf16String};
use libjs_rust::api::{
    EmbedderCell, EmbedderClass, EmbedderValue, Gc, GcRefCell, MarkedVec, Root, Trace, Utf16View, Vm,
};
use libweb_rust::dom::bindings::text_content;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::dom_node::DomNode;
use crate::bindings::promise::{TaskSource, WaitingSteps, queue_a_task};
use crate::bindings::world::on_main_thread;
use crate::dom::document_or_shadow_root::{elements_by_tag_name, query_selector_all_nodes};
use crate::html::html_element::get_the_text;
use crate::html::navigable::CppBrowsingContext;
use crate::infra::json::utf16_string_of_utf8;
use crate::platform::timer::CppTimer;
use crate::webdriver::bidi::{is_a, marked_values, wtf8_contains};
use crate::webdriver::commands::Command;
use crate::webdriver::element_references::{get_a_known_element, get_a_known_shadow_root, reference_object};
use crate::webdriver::json::{ErrorCode, Json, WebDriverError};

/// https://w3c.github.io/webdriver/#dfn-table-of-location-strategies
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LocationStrategy {
    CssSelector,
    LinkText,
    PartialLinkText,
    TagName,
    XPath,
}

impl LocationStrategy {
    pub(super) fn from_keyword(keyword: &[u8]) -> Option<Self> {
        match keyword {
            b"css selector" => Some(Self::CssSelector),
            b"link text" => Some(Self::LinkText),
            b"partial link text" => Some(Self::PartialLinkText),
            b"tag name" => Some(Self::TagName),
            b"xpath" => Some(Self::XPath),
            _ => None,
        }
    }
}

/// Where a search starts, which every pass of the search looks up anew.
pub(super) enum StartNode {
    Document,
    Element(Vec<u8>),
    ShadowRoot(Vec<u8>),
}

impl StartNode {
    fn get(&self, vm: &Vm, browsing_context: &CppBrowsingContext) -> Result<DomNode, WebDriverError> {
        match self {
            Self::Document => {
                // Let start node be session's current browsing context's document element.
                // INTEROP: Other browsers search from the document, so that a search finds the document element too.
                let document = browsing_context.active_document();

                // If start node is null, return error with error code no such element.
                document.map(|document| DomNode::from(document.cell())).ok_or_else(|| {
                    let message = "document element does not exist";
                    WebDriverError::new(ErrorCode::NoSuchElement, message)
                })
            }
            // Let start node be the result of trying to get a known element with session and URL variables["element id"].
            Self::Element(reference) => get_a_known_element(vm, browsing_context, reference),
            // Let start node be the result of trying to get a known shadow root with session and URL variables["shadow
            // id"].
            Self::ShadowRoot(reference) => get_a_known_shadow_root(vm, browsing_context, reference),
        }
    }
}

/// A command that finds elements.
pub(super) struct Find {
    pub(super) strategy: LocationStrategy,
    pub(super) selector: Vec<u8>,
    pub(super) start_node: StartNode,
    /// Whether the command returns the first element that it finds, or else all of them.
    pub(super) finds_one: bool,
    pub(super) timeout: Option<u64>,
}

/// The elements that the location strategy finds from the start node, or the message of the error.
fn invoke_location_strategy<'vm>(
    vm: &'vm Vm,
    strategy: LocationStrategy,
    start_node: DomNode,
    selector: &[u8],
) -> Result<MarkedVec<'vm, DomNode>, &'static str> {
    let found = match strategy {
        // https://w3c.github.io/webdriver/#css-selectors
        LocationStrategy::CssSelector => {
            // 1. Let elements be the result of calling querySelectorAll() with start node as this and selector as the
            //    argument. If this causes an exception to be thrown, return error with error code invalid selector.
            // 2. Return success with data elements.
            let Some(found) = query_selector_all_nodes(vm, start_node, &utf16_string_of_utf8(Span::new(selector)))
            else {
                return Err("querySelectorAll() failed");
            };
            found
        }
        // https://w3c.github.io/webdriver/#link-text
        // https://w3c.github.io/webdriver/#partial-link-text
        LocationStrategy::LinkText | LocationStrategy::PartialLinkText => {
            // 1. Let elements be the result of calling querySelectorAll() with start node as this and "a" as the
            //    argument. If this throws an exception, return error with error code unknown error.
            let Some(links) = query_selector_all_nodes(vm, start_node, &Utf16String::from_utf8("a")) else {
                return Err("querySelectorAll() failed");
            };
            // 2. Let result be an empty NodeList.
            // 3. For each element in elements:
            let result = MarkedVec::new(vm);
            for element in marked_values(&links) {
                // 1. Let rendered text be the value that would be returned via a call to Get Element Text for element.
                let rendered_text = element_rendered_text(vm, element);

                // -> Link text:
                //    2. Let trimmed text be the result of removing all whitespace from the start and end of the string
                //       rendered text.
                //    3. If trimmed text equals selector, append element to result.
                // -> Partial link text:
                //    2. If rendered text contains selector, append element to result.
                let matches = if strategy == LocationStrategy::LinkText {
                    trim_whitespace(&rendered_text) == selector
                } else {
                    wtf8_contains(&rendered_text, selector)
                };
                if matches {
                    result.push(element);
                }
            }

            // 4. Return success with data result.
            result
        }
        // https://w3c.github.io/webdriver/#tag-name
        // To find a web element with the Tag Name strategy return success with data set to the result of calling
        // getElementsByTagName() with start node as this and selector as the argument.
        LocationStrategy::TagName => elements_by_tag_name(vm, start_node, &utf16_string_of_utf8(Span::new(selector))),
        // https://w3c.github.io/webdriver/#xpath
        LocationStrategy::XPath => return Err("Not implemented: locate element by XPath"),
    };
    Ok(found)
}

/// A search for elements that runs until it finds one or its timer fires.
#[derive(Trace)]
struct ElementLocator {
    command: Command,
    #[gc(untraced = "it holds no GC cells")]
    find: Rc<Find>,
    timer: GcRefCell<Option<CppTimer>>,
    #[gc(untraced)]
    completed: Cell<bool>,
}

type ElementLocatorRef = Gc<EmbedderCell<ElementLocator>>;

static ELEMENT_LOCATOR_CLASS: EmbedderClass<ElementLocator> = EmbedderClass::new("WebDriverElementLocator");

impl EmbedderValue for ElementLocator {
    const CLASS: &'static EmbedderClass<Self> = &ELEMENT_LOCATOR_CLASS;
}

/// https://w3c.github.io/webdriver/#dfn-find
pub(super) fn find(vm: &Vm, command: Command, find: Rc<Find>) {
    // 1. Let location strategy be equal to using.
    // 2. Let selector be equal to value.

    // 3. Let timeout be session's session timeouts' implicit wait timeout.
    let timeout = find.timeout;
    let locator = ELEMENT_LOCATOR_CLASS.allocate(vm, |_| ElementLocator {
        command,
        find,
        timer: GcRefCell::new(None),
        completed: Cell::new(false),
    });
    let locator = Root::new(vm, locator);

    // 5. If timeout is not null:
    if let Some(timeout) = timeout {
        // 4. Let timer be a new timer.
        let timer = CppTimer::create_restartable(ImplicitWait {
            locator: locator.value(),
        });

        // 1. Start the timer with timer and timeout.
        timer.restart(Duration::from_milliseconds(i64::try_from(timeout).unwrap_or(i64::MAX)));
        *locator.value().timer.borrow_mut(vm) = Some(timer);
    }

    // 6. Let elements returned be an empty List.
    // 7. While elements returned is empty and timer's timeout fired flag is not set:
    search_for_elements(vm, locator.value());
}

/// One pass of step 7 of https://w3c.github.io/webdriver/#dfn-find, and the passes after it in tasks of their own.
fn search_for_elements(vm: &Vm, locator: ElementLocatorRef) {
    if locator.completed.get() {
        return;
    }
    match locator.perform_search(vm) {
        Ok(elements) if elements.is_empty() => {
            queue_a_task(vm, TaskSource::Unspecified, locator, search_for_elements);
        }
        result => locator.complete(result),
    }
}

impl ElementLocator {
    fn perform_search(&self, vm: &Vm) -> Result<Vec<Json>, WebDriverError> {
        let browsing_context = &self.command.browsing_context;
        let start_node = self.find.start_node.get(vm, browsing_context)?;

        // 1. Set elements returned to the result of trying to call the relevant element location strategy with arguments
        //    start node, and selector.
        // 2. If a DOMException, SyntaxError, XPathException, or other error occurs during the execution of the element
        //    location strategy, return error invalid selector.
        let elements_returned = invoke_location_strategy(vm, self.find.strategy, start_node, &self.find.selector);
        let elements_returned = elements_returned.map_err(|message| {
            let message = format!("The location strategy could not finish: {message}");
            WebDriverError::new(ErrorCode::InvalidSelector, message)
        })?;

        // 8. Let result be an empty List.
        // 9. For each element in elements returned, append the web element reference object for session and element, to
        //    result.
        // 10. Return success with data result.
        marked_values(&elements_returned)
            .map(|element| reference_object(vm, browsing_context, element))
            .collect()
    }

    fn complete(&self, result: Result<Vec<Json>, WebDriverError>) {
        if self.completed.replace(true) {
            return;
        }
        if let Some(timer) = &*self.timer.borrow() {
            timer.stop();
        }

        self.command.complete(result.and_then(|result| {
            if !self.find.finds_one {
                return Ok(Json::Array(result));
            }

            // If result is empty, return error with error code no such element. Otherwise, return the first element of
            // result.
            result.into_iter().next().ok_or_else(|| {
                let message = "The requested element does not exist";
                WebDriverError::new(ErrorCode::NoSuchElement, message)
            })
        }));
    }
}

/// https://w3c.github.io/webdriver/#dfn-bot-dom-getvisibletext
pub(super) fn element_rendered_text(vm: &Vm, node: DomNode) -> Vec<u8> {
    // FIXME: The spec does not define how to get the element's rendered text, other than to do exactly as Selenium
    //        does. This implementation is not sufficient, as we must also at least consider the shadow DOM.
    let text = if is_a(node, NodeClassId::HTMLElement) {
        let Ok(text) = get_the_text(&node) else {
            unreachable!("getting the text of an element does not throw");
        };
        text
    } else {
        text_content(on_main_thread(vm), node.cell()).unwrap_or_default()
    };
    Utf16View::of_string(&text).to_wtf8()
}

/// Mirrors AK::String::trim_whitespace: removes the code points with the White_Space property from both ends, which
/// keeps any lone surrogate.
fn trim_whitespace(text: &[u8]) -> &[u8] {
    let leading = text
        .utf8_chunks()
        .next()
        .map_or(0, |chunk| chunk.valid().len() - chunk.valid().trim_start().len());
    let trailing = text
        .utf8_chunks()
        .last()
        .filter(|chunk| chunk.invalid().is_empty())
        .map_or(0, |chunk| chunk.valid().len() - chunk.valid().trim_end().len());
    text.get(leading..text.len() - trailing).unwrap_or_default()
}

/// Retry the element location strategy after the implicit wait, https://w3c.github.io/webdriver/#dfn-find
#[derive(Clone, Copy, Trace)]
struct ImplicitWait {
    locator: ElementLocatorRef,
}

impl WaitingSteps for ImplicitWait {
    fn run(self, _: &Vm) {
        self.locator.complete(Ok(Vec::new()));
    }
}
