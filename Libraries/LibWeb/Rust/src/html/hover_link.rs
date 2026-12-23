/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The link a page asks its client to show the URL of, and the advisory information it asks it to show, as the pointer
//! hovers them.
//!
//! No script takes part in this, so what is hovered may be told from any thread: the main thread tells as it handles the
//! pointer, and a hover of the render clock tells while a task runs, on the Render thread. An older move mustn't undo a
//! newer move's report, even if the newer move asked for the same URL. Only the main thread tells of advisory
//! information.

use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use liburl_rust::BasicParseOptions;
use liburl_rust::RustUrl;
use liburl_rust::Url;
use liburl_rust::basic_parse;

use libwebcommon_rust::infra::strings::normalize_newlines;

use crate::css::style::tree::StyleNodeID;
use crate::dom::bindings::OnMainThread;
use crate::dom::bindings::OnMainThreadByContract;
use crate::dom::editability::is_editable_or_editing_host;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_directory::unique_id;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::strings::StringField;
use crate::html::hyperlink::as_element;
use crate::html::hyperlink::creates_a_hyperlink;
use crate::html::hyperlink::href;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

// NB: A blob URL's entry is counted without atomics, and a client only shows the URL, so none crosses threads here.
type ThreadSafeUrl = Url<String, ()>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks the connection of a page's client to show `url`, a RustUrl, for the page `page_id`, or no link where it is null.
type ShowHoveredLink = unsafe extern "C" fn(connection: *mut c_void, page_id: u64, url: *const c_void);

unsafe extern "C" {
    /// Asks the PageClient to show the advisory information `text`, the raw word of a lent string.
    fn web_page_client_did_enter_tooltip_area(page_client: *mut c_void, text: usize);
    fn web_page_client_did_leave_tooltip_area(page_client: *mut c_void);
}

struct HoverLinkClient {
    connection: *mut c_void,
    page_id: u64,
    show: ShowHoveredLink,
}

// SAFETY: The connection takes messages from any thread, and the page's client is unset before the connection goes away.
unsafe impl Send for HoverLinkClient {}

#[derive(Default)]
struct HoveredLink {
    latest_input_event_id: u64,
    url: Option<ThreadSafeUrl>,
    /// The unique ID of the document the link was asked for over, if any.
    document: Option<i64>,
    /// The unique ID of the document whose element's advisory information the client shows, if any.
    document_of_advisory_information: Option<i64>,
    client: Option<HoverLinkClient>,
}

impl HoveredLink {
    fn accept_input_event(&mut self, input_event_id: u64) -> bool {
        if input_event_id == 0 {
            return true;
        }
        if input_event_id < self.latest_input_event_id {
            return false;
        }
        self.latest_input_event_id = input_event_id;
        true
    }

    fn update(&mut self, url: Option<ThreadSafeUrl>) {
        if self.url == url {
            return;
        }
        self.url = url;
        if let Some(client) = &self.client {
            let url = self.url.as_ref().map(RustUrl::from_url);
            let url = url.as_ref().map_or(core::ptr::null(), core::ptr::from_ref);
            // SAFETY: The connection lives until the client is unset, and the URL outlives the call.
            unsafe { (client.show)(client.connection, client.page_id, url.cast()) };
        }
    }
}

/// The link a page asks its client to show the URL of, which the page and the plans of the render clock share.
#[derive(Default)]
pub struct PageHoverLink {
    link: Mutex<HoveredLink>,
}

impl PageHoverLink {
    /// Asks the client to show `url`, or no link, where the link asked for last is another. `document` is the document
    /// the pointer is over. Returns whether the client shows a link now.
    fn request(&self, url: Option<Url>, document: i64, input_event_id: u64) -> bool {
        let mut link = lock(&self.link);
        if link.accept_input_event(input_event_id) {
            link.document = Some(document);
            link.update(url.map(Url::into_url_without_blob_url_entry));
        }
        link.url.is_some()
    }

    /// Asks the client to show no link, where what it shows was asked for over `document`.
    fn withdraw(&self, document: i64, input_event_id: u64) {
        let mut link = lock(&self.link);
        if !link.accept_input_event(input_event_id) || link.document != Some(document) {
            return;
        }
        link.document = None;
        link.update(None);
    }

    /// Has the page's client show the advisory information of an element of `document`, or none where it is empty.
    ///
    /// # Safety
    ///
    /// `page_client` must be the live PageClient of the page.
    unsafe fn show_advisory_information(
        &self,
        page_client: *mut c_void,
        document: Option<i64>,
        text: &ak::Utf16String,
    ) {
        let shown = document.filter(|_| !text.is_empty());
        let previously_shown = core::mem::replace(&mut lock(&self.link).document_of_advisory_information, shown);
        // SAFETY: Guaranteed by the caller, and the string is lent for the call.
        unsafe {
            if shown.is_some() {
                web_page_client_did_enter_tooltip_area(page_client, text.raw_identity());
            } else if previously_shown.is_some() {
                web_page_client_did_leave_tooltip_area(page_client);
            }
        }
    }

    fn reset_for_testing(&self) {
        let mut link = lock(&self.link);
        link.latest_input_event_id = 0;
        link.document = None;
        link.update(None);
    }
}

#[derive(Default)]
struct LinksOfDocument {
    /// The hrefs of the links by their style nodes.
    hrefs: HashMap<StyleNodeID, ak::Utf16String>,
    base_url: ThreadSafeUrl,
    encoding: &'static str,
    is_retired: bool,
}

/// The links of a document. A hover of the render clock cannot read the document, so the hrefs of its links are kept
/// here, with the base URL and encoding that resolve them.
pub struct DocumentHoverLinks {
    document: i64,
    links: Mutex<LinksOfDocument>,
}

impl DocumentHoverLinks {
    fn new(document: i64) -> Self {
        Self {
            document,
            links: Mutex::default(),
        }
    }

    /// Notes the href of the link `element` is, or that it is no link.
    fn set_link(&self, element: StyleNodeID, href: Option<ak::Utf16String>) {
        let mut links = lock(&self.links);
        match href {
            Some(href) => links.hrefs.insert(element, href),
            None => links.hrefs.remove(&element),
        };
    }

    /// Tells no page of a link anymore, as the document is being replaced. A hover of the render clock shows the frame
    /// on screen, which may still be of this document after the client has heard that its hover ended.
    fn retire(&self) {
        lock(&self.links).is_retired = true;
    }
}

/// The field of a document's core that holds a reference to its links, which are made the first time they are needed.
#[repr(transparent)]
pub struct HoverLinksField(Cell<*const c_void>);

impl HoverLinksField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(core::ptr::null()))
    }

    fn get(&self) -> Option<&DocumentHoverLinks> {
        // SAFETY: The field holds a reference to the links until the document is destroyed.
        unsafe { self.0.get().cast::<DocumentHoverLinks>().as_ref() }
    }

    /// Lets go of the links, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the field after this.
    pub(crate) unsafe fn release(&self) {
        let links = self.0.replace(core::ptr::null()).cast::<DocumentHoverLinks>();
        if !links.is_null() {
            // SAFETY: The field held a reference to the links, which nothing reads through it anymore.
            drop(unsafe { Arc::from_raw(links) });
        }
    }
}

fn hover_links<'a>(main_thread: &mut MainThread<'_>, node: &'a NodeRef) -> &'a DocumentHoverLinks {
    let field = node.document_core().hover_links();
    if field.get().is_none() {
        let links = Arc::new(DocumentHoverLinks::new(unique_id(main_thread, node.document())));
        field.0.set(Arc::into_raw(links).cast());
    }
    field.get().expect("the links were made")
}

/// What tells a page the link a hover of the render clock is over, in one document.
pub(crate) struct HoverLinkReporter {
    page: Arc<PageHoverLink>,
    links: Arc<DocumentHoverLinks>,
}

impl HoverLinkReporter {
    /// References to `page` and `links`, or none where either is null.
    ///
    /// # Safety
    ///
    /// Each must be null, or be held by a live page and by a live document.
    pub(crate) unsafe fn retained(page: *const PageHoverLink, links: *const DocumentHoverLinks) -> Option<Self> {
        if page.is_null() || links.is_null() {
            return None;
        }
        // SAFETY: The page and the document each hold a reference, which this adds another to.
        unsafe {
            Arc::increment_strong_count(page);
            Arc::increment_strong_count(links);
            Some(Self {
                page: Arc::from_raw(page),
                links: Arc::from_raw(links),
            })
        }
    }

    pub(crate) fn is_link(&self, element: StyleNodeID) -> bool {
        lock(&self.links.links).hrefs.contains_key(&element)
    }

    /// Tells the page of the link `link` describes, as an element's lookup answers: the link, none for no link, and
    /// nothing at all where only the host knows, which tells as it handles the move.
    pub(crate) fn report(&self, link: Option<Option<StyleNodeID>>, input_event_id: u64) {
        let Some(link) = link else {
            return;
        };
        // NB: The lock keeps a report from coming after retire(), and so after the hover of a replaced document has
        //     ended.
        let links = lock(&self.links.links);
        if links.is_retired {
            return;
        }
        let url = link.and_then(|link| links.hrefs.get(&link)).and_then(|href| {
            let options = BasicParseOptions::new()
                .base_url(links.base_url.as_url_ref())
                .encoding(links.encoding);
            basic_parse(href.as_units(), options)
        });
        self.page.request(url, self.links.document, input_event_id);
    }

    /// Tells the page that the pointer left the document.
    pub(crate) fn withdraw(&self, input_event_id: u64) {
        self.page.withdraw(self.links.document, input_event_id);
    }
}

/// Notes the href of the link `element` is, or that it is no link, as its href attribute or its style node changed.
pub(crate) fn update_hover_link(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    let href = creates_a_hyperlink(main_thread, element)
        .then(|| attribute(as_element(main_thread, element), ak::fly_string_raw!("href")))
        .flatten()
        .map(StringField::to_utf16_string);
    hover_links(main_thread, &element).set_link(style_node, href);
}

/// The link that covers `node`, if any. The walk follows the flat tree, so a link covers the content of a shadow tree
/// inside it, and a slot's enclosing link covers the content assigned to that slot, as in other browsers.
fn enclosing_link_element(main_thread: &MainThread<'_>, node: NodeRef) -> Option<NodeRef> {
    core::iter::successors(Some(node), |node| flat_tree_parent(*node))
        .find(|node| node.is_element() && creates_a_hyperlink(main_thread, *node))
}

/// # Safety
///
/// The node must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_enclosing_link_element(node: &NodeCell) -> Option<NonNull<NodeCell>> {
    // SAFETY: Guaranteed by the caller.
    let (main_thread, node) = unsafe { main_thread_and_node(node) };
    enclosing_link_element(&main_thread, node).map(|link| NonNull::from(link.cell()))
}

/// Notes that `element`, which creates a hyperlink, has another style node than `old_style_node`, which is 0 for none.
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_hover_link_style_node_changed(element: &NodeCell, old_style_node: u32) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, element) = unsafe { main_thread_and_node(element) };
    if let Some(old_style_node) = StyleNodeID::from_raw(old_style_node) {
        hover_links(&mut main_thread, &element).set_link(old_style_node, None);
    }
    update_hover_link(&mut main_thread, element);
}

/// The links of `document`, which it holds, for a hover that resolves them as the document does now.
///
/// # Safety
///
/// The document must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_document_hover_links(document: &NodeCell) -> *const DocumentHoverLinks {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let encoding = document.document_object().encoding_or_default();
    let base_url = document.document_object().borrow_base_url();
    let hover_links = hover_links(&mut main_thread, &document);
    let mut links = lock(&hover_links.links);
    links.encoding = encoding;
    if links.base_url.as_str() != base_url.as_str() {
        links.base_url = Url::from(base_url).into_url_without_blob_url_entry();
    }
    hover_links
}

/// The hovered link of a new page, which holds the reference this returns.
#[unsafe(no_mangle)]
pub extern "C" fn rust_page_hover_link_create() -> *const PageHoverLink {
    Arc::into_raw(Arc::default())
}

/// # Safety
///
/// The page must hold the reference to `hover_link`, which it gives up.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_page_hover_link_release(hover_link: *const PageHoverLink) {
    // SAFETY: Guaranteed by the caller.
    drop(unsafe { Arc::from_raw(hover_link) });
}

/// Has `show` ask `connection` to show the link of the page `page_id` from now on, or nothing where it is null.
///
/// # Safety
///
/// `show` must take `connection` on any thread, until the client is set again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_page_hover_link_set_client(
    hover_link: &PageHoverLink,
    connection: *mut c_void,
    page_id: u64,
    show: Option<unsafe extern "C" fn(connection: *mut c_void, page_id: u64, url: *const c_void)>,
) {
    lock(&hover_link.link).client = show.map(|show| HoverLinkClient {
        connection,
        page_id,
        show,
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_page_hover_link_reset_for_testing(hover_link: &PageHoverLink) {
    hover_link.reset_for_testing();
}

/// The serialized URL of the link, whose reference the caller takes, or 0 where the page shows none.
#[unsafe(no_mangle)]
pub extern "C" fn rust_page_hover_link_serialized_url(hover_link: &PageHoverLink) -> usize {
    lock(&hover_link.link)
        .url
        .as_ref()
        .map_or(0, |url| ak::Utf16String::from_ascii(url.as_str().as_bytes()).into_raw())
}

/// The advisory information of `element`, or the empty string if there is none.
/// https://html.spec.whatwg.org/multipage/dom.html#advisory-information
fn advisory_information(main_thread: &MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // The advisory information of an element is the value that the following algorithm returns, with the algorithm being
    // aborted once a value is returned. When the algorithm returns the empty string, then there is no advisory
    // information.
    // NB: The loop below takes step 2's recursion as its iteration, so a deep tree can't exhaust the stack.
    for element in core::iter::successors(Some(element), |element| flat_tree_parent_element(*element)) {
        // 1. If the element has a title attribute, then return the result of running normalize newlines on its value.
        // NB: The title attribute is a global attribute of HTML elements, so only an HTML element has one.
        if element.class_id().is_a(NodeClassId::HTMLElement)
            && let Some(title) = attribute(as_element(main_thread, element), ak::fly_string_raw!("title"))
        {
            return normalize_newlines(&title.to_utf16_string().to_utf16());
        }

        // 2. If the element has a parent element, then return the parent element's advisory information.
        // AD-HOC: The spec's parent element is the element's parent in the DOM tree, so the walk ends at the root of a
        //         shadow tree, and never reaches the slot an element is assigned to. We take the parent element in the
        //         flat tree instead, so a shadow host's title covers its shadow tree's content, and the titles of a
        //         slot and its ancestors cover the content assigned to that slot, as in other browsers.
        //         https://github.com/whatwg/html/issues/13035
    }

    // 3. Return the empty string.
    ak::Utf16String::default()
}

/// Tells the page of the link that the pointer is over, or that it left `document`, where `target` is none.
fn report_hovered_link(
    main_thread: &mut MainThread<'_>,
    hover_link: &PageHoverLink,
    document: NodeRef,
    target: Option<NodeRef>,
    input_event_id: u64,
) {
    // With no target, the pointer is over nothing of the document: It left the view, or the iframe the document is in,
    // or the document is going away. So, end only a link asked for over this document. Another document's link stands,
    // e.g., one of the page around an iframe the pointer just left, which a hover of the render clock may have reported
    // before the main thread heard that the pointer left.
    let Some(target) = target else {
        hover_link.withdraw(unique_id(main_thread, document), input_event_id);
        return;
    };
    // NB: A link in editable content is text to edit, which clicking does not follow.
    let url = enclosing_link_element(main_thread, target)
        .filter(|link| !is_editable_or_editing_host(main_thread, *link))
        .and_then(|link| {
            let href = href(main_thread, link);
            target.document_object().encoding_parse_url(href.as_units())
        });
    hover_link.request(url, unique_id(main_thread, target.document()), input_event_id);
}

/// What of a hovered node to tell a page of.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverReport {
    /// The link it is in alone.
    Link,
    /// The link it is in and its advisory information.
    LinkAndAdvisoryInformation,
}

/// Tells the page with `page_client` of what the pointer is over, which is `target` in `document`, or nothing of it.
///
/// # Safety
///
/// `page_client` must be the live PageClient of the page.
pub unsafe fn report_hovered_node(
    cx: impl OnMainThread,
    hover_link: &PageHoverLink,
    page_client: *mut c_void,
    document: &NodeCell,
    target: Option<&NodeCell>,
    input_event_id: u64,
    report: HoverReport,
) {
    let (mut main_thread, document) = crate::dom::bindings::main_thread_and_node(cx, document);
    let target = target.map(|target| crate::dom::bindings::main_thread_and_node(cx, target).1);

    if report == HoverReport::LinkAndAdvisoryInformation {
        // https://html.spec.whatwg.org/multipage/dom.html#the-title-attribute
        // User agents should inform the user when elements have advisory information, otherwise the information would
        // not be discoverable.
        // https://html.spec.whatwg.org/multipage/rendering.html#the-title-attribute-2
        // User agents are expected to expose the advisory information of elements upon user request, and to make the
        // user aware of the presence of such information.
        // On interactive graphical systems where the user can use a pointing device, this could take the form of a
        // tooltip.
        // NB: Text under the pointer has no advisory information of its own, so the element the text is in supplies it.
        let element = target.and_then(|target| {
            if target.is_element() {
                Some(target)
            } else {
                flat_tree_parent_element(target)
            }
        });
        let text = element.map_or_else(ak::Utf16String::default, |element| {
            advisory_information(&main_thread, element)
        });
        let document_id = unique_id(&mut main_thread, document);
        // SAFETY: Guaranteed by the caller.
        unsafe { hover_link.show_advisory_information(page_client, Some(document_id), &text) };
    }

    report_hovered_link(&mut main_thread, hover_link, document, target, input_event_id);
}

/// See [`report_hovered_node`], for C++.
///
/// # Safety
///
/// `page_client` must be the live PageClient of the page, the nodes must be live, and the call must be made on the main
/// thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_page_report_hovered_node(
    hover_link: &PageHoverLink,
    page_client: *mut c_void,
    document: &NodeCell,
    target: Option<&NodeCell>,
    input_event_id: u64,
    report: HoverReport,
) {
    // SAFETY: Guaranteed by the caller.
    unsafe {
        report_hovered_node(
            OnMainThreadByContract::new(),
            hover_link,
            page_client,
            document,
            target,
            input_event_id,
            report,
        );
    }
}

/// Ends the hover of `document`, which is being replaced, for good: a hover of the render clock may have told of a link
/// there, of which the main thread has not heard yet, and must not tell of another. What the page's client shows of
/// another document stands: The pointer rests there, and this document, that of an iframe the pointer once passed
/// through, e.g., is going away underneath it.
///
/// # Safety
///
/// `page_client` must be the live PageClient of the page, the document must be live, and the call must be made on the
/// main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_page_end_hover_of_replaced_document(
    hover_link: &PageHoverLink,
    page_client: *mut c_void,
    document: &NodeCell,
) {
    // SAFETY: Guaranteed by the caller.
    let (mut main_thread, document) = unsafe { main_thread_and_node(document) };
    let links = hover_links(&mut main_thread, &document);
    links.retire();
    hover_link.withdraw(links.document, 0);
    let shows_advisory_information = lock(&hover_link.link).document_of_advisory_information == Some(links.document);
    if shows_advisory_information {
        // SAFETY: Guaranteed by the caller.
        unsafe { hover_link.show_advisory_information(page_client, None, &ak::Utf16String::default()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: i64 = 1;

    fn url(url: &str) -> Option<Url> {
        basic_parse(url, BasicParseOptions::new())
    }

    fn reporter_with_link(link: StyleNodeID) -> HoverLinkReporter {
        let links = DocumentHoverLinks::new(DOCUMENT);
        links.set_link(link, Some(ak::Utf16String::from_ascii(b"/")));
        {
            let mut links = lock(&links.links);
            links.base_url = url("https://example.com/").unwrap().into_url_without_blob_url_entry();
            links.encoding = "UTF-8";
        }
        HoverLinkReporter {
            page: Arc::default(),
            links: Arc::new(links),
        }
    }

    fn shown(page: &PageHoverLink) -> Option<String> {
        lock(&page.link).url.as_ref().map(|url| url.as_str().to_owned())
    }

    #[test]
    fn hover_reports_follow_pointer_moves_in_input_order() {
        let link = StyleNodeID::from_raw(1).unwrap();
        let reporter = reporter_with_link(link);
        let page = &reporter.page;
        let example = Some("https://example.com/".to_owned());

        reporter.report(Some(Some(link)), 1);
        reporter.report(Some(None), 2);
        reporter.report(Some(Some(link)), 3);
        assert!(page.request(None, DOCUMENT, 2));
        assert_eq!(shown(page), example);

        page.request(url("https://example.com/"), DOCUMENT, 4);
        reporter.withdraw(3);
        assert_eq!(shown(page), example);

        assert!(!page.request(None, DOCUMENT, 4));
        reporter.report(Some(Some(link)), 3);
        assert_eq!(shown(page), None);

        reporter.report(Some(Some(link)), 5);
        page.withdraw(DOCUMENT + 1, 0);
        assert_eq!(shown(page), example);
        page.withdraw(DOCUMENT, 0);
        assert_eq!(shown(page), None);

        page.reset_for_testing();
        reporter.report(Some(Some(link)), 1);
        assert_eq!(shown(page), example);
    }

    #[test]
    fn retired_document_reports_no_link() {
        let link = StyleNodeID::from_raw(1).unwrap();
        let reporter = reporter_with_link(link);
        assert!(reporter.is_link(link));
        reporter.links.retire();
        reporter.report(Some(Some(link)), 1);
        assert_eq!(shown(&reporter.page), None);
    }
}
