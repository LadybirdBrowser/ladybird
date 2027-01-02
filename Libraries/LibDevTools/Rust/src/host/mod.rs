/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the actors want from the browser.
//!
//! `Host` is the narrow part, which the embedder implements: it knows what is asked by an enumerator, and everything
//! else is JSON. `InspectedTab` and `Browser` are the wide part, which the actors use: a method with types for each
//! thing that can be asked, in the module of its topic.
//!
//! NB: Text from a page that is not valid UTF-16 has U+FFFD in place of each lone surrogate. Bytes that are text only
//!     by convention, such as the headers of a response, cross as the string with one code point for each byte.

pub mod console;
pub mod debugger;
pub mod dom;
pub mod layers;
pub mod navigation;
pub mod network;
pub mod saved_state;
pub mod sources;
pub mod storage;
pub mod styles;
pub(crate) mod time;

use std::cell::{Cell, RefCell};
use std::io::Write;
use std::rc::{Rc, Weak};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::json;
use crate::scope::Scope;
use crate::session::{Session, TAB_NOT_AVAILABLE};

/// The ID of a view, which a client knows as the browser ID of the tab.
pub type ViewId = u64;
/// A request that waits for its answer.
pub type WaitId = u64;
pub type SubscriptionId = u64;

/// The unique ID of a DOM node.
pub type NodeId = i64;

/// What runs the page that a tab shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetProcess {
    pub process_id: i64,
    /// Whether the page belongs to the browser, and may do more than one of the web.
    pub is_privileged: bool,
}

/// The browser, as the embedder implements it. The arguments and results are JSON, which each enumerator tells.
///
/// The host may call the server back during any of these calls.
pub trait Host {
    /// What the tab shows now, or nothing if there is no such tab, or nothing runs it.
    fn target_process(&self, view: ViewId) -> Option<TargetProcess>;

    /// Carries out the call at once. An error is a message for the user.
    fn call(&self, call: HostCall, view: ViewId, arguments: &str) -> Result<String, String>;

    /// Starts something that takes time. Its answer goes to `Server::complete()` once, now or later.
    fn request(&self, request: HostRequest, view: ViewId, wait: WaitId, arguments: &str);

    /// Sends the events of the topic to `Server::event()`, until they are unsubscribed from. `StorageChanges` and
    /// `IndexedDatabaseChanges` can have many subscribers in a tab. For any other topic, a new subscriber takes the
    /// place of the old one.
    fn subscribe(&self, topic: HostTopic, view: ViewId, subscription: SubscriptionId, arguments: &str);

    /// Does nothing if the subscription has lost its place to another one.
    fn unsubscribe(&self, topic: HostTopic, view: ViewId, subscription: SubscriptionId);
}

/// What the host does at once. Arguments are an object with the given members. `?` marks what may be missing or null.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostCall {
    // --- Of the browser. The view is that of the session, or 0.
    /// `{}` -> array of `TabDescription`.
    TabList,
    /// `{}` -> array of `CssProperty`.
    CssPropertyList,
    /// `{ source }` -> the ID of the extension that the URL belongs to, or null.
    ExtensionIdForSource,
    /// `{}` -> `DeviceDescription`.
    DeviceDescription,

    // --- Navigation
    /// `{ url }`, where the URL is what the user would type.
    NavigateTab,
    /// `{ bypassCache }`.
    ReloadTab,
    /// `{ delta }`.
    TraverseHistory,

    // --- Saved state
    /// `{ site }` -> what was saved for the site, or an empty string.
    SavedSiteState,
    /// `{ site, state }`.
    SaveSiteState,

    // --- Storage
    /// `{}` -> array of the cookies that are for the host of the page that the tab shows, as `Cookie`.
    Cookies,
    /// `{ oldCookie?, cookie }`: stores the cookie, in place of the old one if there is one.
    SetCookie,
    /// `{ cookies }`.
    DeleteCookies,
    /// `{ endpoint, host, key, value }` -> the old value, or null. The endpoint is a `StorageEndpoint`.
    SetStorageItem,
    /// `{ endpoint, host, key }` -> the old value, or null.
    RemoveStorageItem,
    /// `{ endpoint, host }`.
    ClearStorage,

    // --- DOM
    /// `{}`.
    ClearInspectedDomNode,
    /// `{}`.
    ClearNodePicker,
    /// `{ nodeId, pseudoElement? }`, where the pseudo-element is the number of a `CSS::PseudoElement`.
    HighlightDomNode,
    /// `{}`.
    ClearHighlightedDomNode,
    /// `{ nodeId, options }`.
    HighlightFlexbox,
    /// `{ nodeId }`.
    ClearFlexboxHighlight,
    /// `{ nodeId, options }`.
    HighlightGrid,
    /// `{ nodeId }`.
    ClearGridHighlight,

    // --- Compositor layers
    /// `LayersOptions`, which last as long as there is a subscriber of `CompositorLayers`.
    SetCompositorLayersOptions,
    /// `{}`.
    ResetCompositorLayerRasterCounts,

    // --- Debugger
    /// `DebuggerConfiguration`.
    ConfigureDebugger,
    /// `{}`.
    InterruptDebugger,
    /// `{ mode }`, a `DebuggerResumeMode`.
    ResumeDebugger,
    /// `{ url, ranges, operation }`: an array of `DebuggerBlackboxRange`, and a `DebuggerBlackboxingOperation`.
    UpdateDebuggerBlackboxing,

    // --- Console
    /// `{ messages, errors }`: which kinds the subscriber of `ConsoleMessages` wants, those that came already included.
    StartSendingConsoleOutput,
}

impl HostCall {
    /// Whether the call only ends what the session did to a tab, which it may do as it closes, or whatever the tab
    /// shows by then.
    pub(crate) fn only_takes_back(self) -> bool {
        matches!(
            self,
            Self::ClearInspectedDomNode
                | Self::ClearNodePicker
                | Self::ClearHighlightedDomNode
                | Self::ClearFlexboxHighlight
                | Self::ClearGridHighlight
        )
    }
}

/// What the host answers later. Arguments are an object with the given members. `?` marks what may be missing or null.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostRequest {
    // --- Storage
    /// `{ endpoint }` -> array of `StorageItem`.
    InspectStorage,
    /// `{}` -> object.
    InspectIndexedDatabaseStorage,
    /// `{ host, names?, options }` -> object.
    InspectIndexedDatabaseObjects,
    /// `{ host, name }` -> object.
    DeleteIndexedDatabase,
    /// `{ host, name }` -> object.
    ClearIndexedDatabaseObjectStore,
    /// `{ host, name }` -> object.
    DeleteIndexedDatabaseRecord,

    // --- DOM
    /// A request about the DOM or the style rules, which the page answers. `dom::devtools_requests` of
    /// LibWeb has the JSON of both.
    AnswerRequest,
    /// `{}` -> the accessibility tree.
    InspectAccessibilityTree,
    /// `{ property, nodeId, pseudoElement?, options }` -> what `DomNodeProperty` says.
    InspectDomNode,
    /// `{ nodeId }` -> array of objects.
    InspectGridLayouts,
    /// `{ nodeId }` -> object or null.
    InspectCurrentGrid,
    /// `{ nodeId, onlyLookAtParents }` -> object or null.
    InspectCurrentFlexbox,
    /// `{ nodeId }` -> string.
    GetDomNodeInnerHtml,
    /// `{ nodeId }` -> string.
    GetDomNodeOuterHtml,
    /// `{ nodeId, html }` -> the ID of the node to select.
    SetDomNodeOuterHtml,
    /// `{ nodeId, text }` -> node ID.
    SetDomNodeText,
    /// `{ nodeId, tag }` -> node ID.
    SetDomNodeTag,
    /// `{ nodeId, attributes }` -> node ID. The attributes are an array of `Attribute`.
    AddDomNodeAttributes,
    /// `{ nodeId, name, attributes }` -> node ID.
    ReplaceDomNodeAttribute,
    /// `{ nodeId }` -> node ID.
    CreateChildElement,
    /// `{ nodeId, parentNodeId, siblingNodeId? }` -> node ID.
    InsertDomNodeBefore,
    /// `{ nodeId }` -> node ID.
    CloneDomNode,
    /// `{ nodeId }` -> node ID.
    RemoveDomNode,
    /// `{ nodeId?, url }` -> the absolute URL.
    ResolveDomNodeUrl,

    // --- Style sheets
    /// `{}` -> array of `StyleSheetIdentifier`.
    RetrieveStyleSheets,
    /// `StyleSheetIdentifier` -> string.
    RetrieveStyleSheetSource,

    // --- Sources
    /// `{}` -> array of `SourceDescription`.
    RetrieveSources,
    /// `SourceIdentifier` -> `SourceContent`.
    RetrieveSource,

    // --- Compositor layers
    /// `{ layerId, maximumSize }` -> `PictureOfLayer`, or null where the layer is gone or holds nothing.
    TakeCompositorLayerPicture,

    // --- Debugger
    /// `{ location, options }`: a `DebuggerBreakpointLocation` and `DebuggerBreakpointOptions`.
    SetDebuggerBreakpoint,
    /// `{ location }`.
    RemoveDebuggerBreakpoint,
    /// `{ frameId }` -> array of `DebuggerEnvironment`.
    RetrieveDebuggerEnvironments,
    /// `{ frameId, source }` -> `DebuggerEvaluationResult`.
    EvaluateJavaScriptInDebuggerFrame,
    /// `{ objectId, scope }`, with a `DebuggerObjectScope` -> `DebuggerObjectProperties`.
    RetrieveDebuggerObjectProperties,
    /// `SourceIdentifier` -> array of `DebuggerSourcePosition`.
    RetrieveDebuggerSourcePositions,

    // --- Console
    /// `{ source }` -> `DebuggerValue`. What the source throws goes to the console of the page.
    EvaluateJavaScript,
    /// `{ source }` -> `DebuggerEvaluationResult`, with what the source throws, which the page does not hear of.
    EvaluateConsoleInput,
    /// `{ input }` -> `ConsoleInputCompletion`.
    CompleteConsoleInput,
}

/// What the host tells of, without being asked each time.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HostTopic {
    /// Nothing is told. The host keeps what a client needs for as long as this lasts, and shows that one is there.
    Client,
    /// `NavigationEvent`.
    NavigationEvents,
    /// The array of the cookies that changed, as `Cookie`, those of other sites included. A deleted one has expired.
    HostCookieChanges,
    /// `StorageChange`.
    StorageChanges,
    /// Object.
    IndexedDatabaseChanges,
    /// Array of the changes to the DOM since the last ones, as the page writes them.
    DomChanges,
    /// `NodePickerEvent`. The node picker is on for as long as this lasts.
    NodePicker,
    /// `PointPickerEvent`. Takes the place of the node picker for as long as this lasts.
    PointPicker,
    /// `LayersDescription`. The compositor describes the layers of the page for as long as this lasts.
    CompositorLayers,
    /// The ID of the node that the user asked to inspect.
    InspectElementRequests,
    /// `SourceDescription`.
    Sources,
    /// `DebuggerEvent`. The debugger is attached for as long as this lasts.
    Debugger,
    /// `ConsoleOutput`.
    ConsoleMessages,
    /// `NetworkEvent`, where the bytes of a body come beside the JSON.
    NetworkEvents,
}

/// Keeps events coming until it is dropped.
#[must_use = "dropping a subscription ends it"]
#[derive(Default)]
pub struct Subscription {
    session: Weak<Session>,
    id: Option<SubscriptionId>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let (Some(session), Some(id)) = (self.session.upgrade(), self.id) {
            session.unsubscribe(id);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabDescription {
    pub id: ViewId,
    pub title: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CssProperty {
    pub name: String,
    pub is_inherited: bool,
}

/// The browser, and the machine that it runs on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDescription {
    pub name: String,
    pub version: String,
    pub build_id: String,
    pub user_agent: String,
    pub os: String,
    pub arch: String,
}

/// What does not belong to one tab, from `ActorContext::browser()`.
pub struct Browser {
    session: Weak<Session>,
}

impl Browser {
    pub(crate) fn new(session: Weak<Session>) -> Self {
        Self { session }
    }

    /// The tabs that the session can reach.
    pub fn tab_list(&self) -> Result<Vec<TabDescription>, String> {
        let session = self.session.upgrade().ok_or(TAB_NOT_AVAILABLE)?;
        let mut tabs: Vec<TabDescription> = self.call(HostCall::TabList, &json!({}))?;
        tabs.retain(|tab| session.scope().includes(tab.id));
        Ok(tabs)
    }

    pub fn css_property_list(&self) -> Vec<CssProperty> {
        self.call(HostCall::CssPropertyList, &json!({})).unwrap_or_default()
    }

    /// The ID of the extension that the URL belongs to.
    pub fn extension_id_for_source(&self, source: &str) -> Option<String> {
        self.call(HostCall::ExtensionIdForSource, &json!({ "source": source }))
            .ok()
            .flatten()
    }

    pub fn device_description(&self) -> Result<DeviceDescription, String> {
        self.call(HostCall::DeviceDescription, &json!({}))
    }

    /// Whether the session is for one tab alone.
    pub fn is_limited_to_one_tab(&self) -> bool {
        self.session
            .upgrade()
            .is_none_or(|session| matches!(session.scope(), Scope::OneTab(_)))
    }

    fn call<T: DeserializeOwned>(&self, call: HostCall, arguments: &Value) -> Result<T, String> {
        let session = self.session.upgrade().ok_or(TAB_NOT_AVAILABLE)?;
        let view = match session.scope() {
            Scope::AllTabs => 0,
            Scope::OneTab(view) => view,
        };
        read_answer(&session.call_host(call, view, arguments)?)
    }
}

/// The tab that a client inspects, which the actors of the tab share.
#[derive(Clone)]
pub struct InspectedTab {
    session: Weak<Session>,
    state: Rc<TabState>,
}

struct TabState {
    id: ViewId,
    title: RefCell<String>,
    url: RefCell<String>,
    /// Counts the pages that the tab has shown, from 1.
    inner_window_id: Cell<u64>,
}

impl InspectedTab {
    pub(crate) fn new(session: Weak<Session>, description: TabDescription) -> Self {
        Self {
            session,
            state: Rc::new(TabState {
                id: description.id,
                title: RefCell::new(description.title),
                url: RefCell::new(description.url),
                inner_window_id: Cell::new(1),
            }),
        }
    }

    pub fn id(&self) -> ViewId {
        self.state.id
    }

    pub fn title(&self) -> String {
        self.state.title.borrow().clone()
    }

    pub fn url(&self) -> String {
        self.state.url.borrow().clone()
    }

    pub fn inner_window_id(&self) -> u64 {
        self.state.inner_window_id.get()
    }

    pub(crate) fn set_description(&self, description: TabDescription) {
        self.state.title.replace(description.title);
        self.state.url.replace(description.url);
    }

    /// The tab shows another page now.
    pub fn navigate_to(&self, url: String, title: String) {
        self.state.url.replace(url);
        self.state.title.replace(title);
        self.state.inner_window_id.update(|id| id + 1);
    }

    /// Forgets the node that is highlighted or inspected.
    pub fn reset_selected_node(&self) {
        self.clear_highlighted_dom_node();
        self.clear_inspected_dom_node();
    }

    /// Lets the host keep what a client needs, and show that one is there.
    pub fn connect_client(&self) -> Subscription {
        self.subscribe(HostTopic::Client, &json!({}), |()| {})
    }

    fn call<T: DeserializeOwned>(&self, call: HostCall, arguments: &Value) -> Result<T, String> {
        let session = self.session.upgrade().ok_or(TAB_NOT_AVAILABLE)?;
        read_answer(&session.call_host(call, self.id(), arguments)?)
    }

    /// A call that has nothing to say, whether it worked or not.
    fn tell(&self, call: HostCall, arguments: &Value) {
        if let Some(session) = self.session.upgrade() {
            let _ = session.call_host(call, self.id(), arguments);
        }
    }

    fn request<T: DeserializeOwned>(
        &self,
        request: HostRequest,
        arguments: &Value,
        on_answer: impl FnOnce(Result<T, String>) + 'static,
    ) {
        self.request_json(request, arguments, |answer| on_answer(answer.and_then(read_answer)));
    }

    /// A request whose answer may be deeper than other JSON.
    fn request_tree(
        &self,
        request: HostRequest,
        arguments: &Value,
        on_answer: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        self.request_json(request, arguments, |answer| {
            on_answer(answer.and_then(|tree| json::parse_tree(tree).map_err(unreadable)));
        });
    }

    fn request_json(
        &self,
        request: HostRequest,
        arguments: &Value,
        on_answer: impl FnOnce(Result<&str, String>) + 'static,
    ) {
        match self.session.upgrade() {
            Some(session) => session.request_from_host(request, self.id(), arguments, Box::new(on_answer)),
            None => on_answer(Err(TAB_NOT_AVAILABLE.to_owned())),
        }
    }

    fn subscribe<T: DeserializeOwned>(
        &self,
        topic: HostTopic,
        arguments: &Value,
        on_event: impl Fn(T) + 'static,
    ) -> Subscription {
        self.subscribe_with_bytes(topic, arguments, move |event, _| on_event(event))
    }

    /// Events that cannot be read are ignored.
    fn subscribe_with_bytes<T: DeserializeOwned>(
        &self,
        topic: HostTopic,
        arguments: &Value,
        on_event: impl Fn(T, &[u8]) + 'static,
    ) -> Subscription {
        let Some(session) = self.session.upgrade() else {
            return Subscription::default();
        };
        let on_event = move |event: &str, bytes: &[u8]| {
            if let Ok(event) = read_answer(event) {
                on_event(event, bytes);
            }
        };
        Subscription {
            id: session.subscribe(topic, self.id(), arguments, Rc::new(on_event)),
            session: self.session.clone(),
        }
    }
}

/// Reads what the host says, which is nothing at all when there is nothing to say.
fn read_answer<T: DeserializeOwned>(answer: &str) -> Result<T, String> {
    json::parse(if answer.is_empty() { "null" } else { answer }).map_err(unreadable)
}

fn unreadable(error: serde_json::Error) -> String {
    // NB: eprintln!() panics if it cannot write.
    let _ = writeln!(
        std::io::stderr(),
        "DevTools: Unable to read what the browser says: {error}"
    );
    "Unable to read the answer".to_owned()
}
