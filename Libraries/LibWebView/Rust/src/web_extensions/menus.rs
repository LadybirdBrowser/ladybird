/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The items that an extension adds to the context menus of the browser, through the menus API or its other name,
//! contextMenus. The Hub keeps them for as long as the extension is loaded, and decides which of them a context menu
//! shows.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus

use std::collections::HashMap;

use liburl_rust::url::ExtensionFlavor;
use liburl_rust::{BasicParseOptions, basic_parse};
use libwebcommon_rust::web_extensions::match_pattern::MatchPatternSet;
use serde_json::{Map, Value, json};

use super::parse_url;
use super::tabs::{optional_bool, optional_string};
use super::toolbar::TOOLBAR_ICON_SIZE;
use super::web_request::DocumentKey;

/// The most items that an extension may have.
pub const MAX_ITEMS: usize = 1000;

/// The most items above an item, as deep as a menu goes.
const MAX_DEPTH: usize = 8;

/// The longest title of an item, in characters.
const MAX_TITLE_LENGTH: usize = 1024;

// Icons may include entire images as data URLs. Keep only the best size and bound the
// total text kept for one extension. A missing icon leaves the command usable.
const MAX_ICON_URL_BYTES: usize = 64 * 1024;
const MAX_ICON_BYTES: usize = 1024 * 1024;

/// The longest string ID of an item, in bytes.
pub const MAX_ID_LENGTH: usize = 1024;

/// The most patterns of one list of an item.
const MAX_PATTERNS: usize = 256;

/// The most characters of the selection that a title shows for "%s", as the other browser shows.
const MAX_TITLE_SELECTION_LENGTH: usize = 64;

/// The most characters of a selection or link label that a menu event reports.
const MAX_MENU_TEXT_LENGTH: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Normal,
    Checkbox,
    Radio,
    Separator,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Normal => "normal",
            Kind::Checkbox => "checkbox",
            Kind::Radio => "radio",
            Kind::Separator => "separator",
        }
    }
}

/// The contexts that a context menu of the browser can be for, as bits.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/ContextType
const CONTEXTS: [(&str, u16); 8] = [
    ("page", 1 << 0),
    ("audio", 1 << 1),
    ("editable", 1 << 2),
    ("frame", 1 << 3),
    ("image", 1 << 4),
    ("link", 1 << 5),
    ("selection", 1 << 6),
    ("video", 1 << 7),
];

/// "all" stands for every context of a page and both action buttons.
const ALL_CONTEXTS: u16 = (1 << 8) - 1;

/// The context of the menu of the extension's toolbar button, which "all" stands for too, as in other browsers. Its name
/// depends on the manifest, see ExtensionMenus::new().
const BUTTON_CONTEXT: u16 = 1 << 8;

/// The menu of a tab in the tab strip. "all" does not include this context.
const TAB_CONTEXT: u16 = 1 << 9;
const BOOKMARK_CONTEXT: u16 = 1 << 10;
const TOOLS_CONTEXT: u16 = 1 << 11;
const PAGE_ACTION_CONTEXT: u16 = 1 << 12;

/// The most top-level items of the extension that the menu of its toolbar button shows, as other browsers show.
const MAX_BUTTON_TOP_LEVEL_ITEMS: usize = 6;

/// The contexts that the other browser takes, but that no menu of this browser is for, so an item for them alone is
/// never shown.
const OTHER_CONTEXTS: [&str; 4] = ["action", "browser_action", "password", "launcher"];

#[derive(Clone, Debug)]
struct Item {
    /// A string, or an integer that a page of the extension chose for an item without one.
    id: Value,
    parent: Option<Value>,
    kind: Kind,
    title: String,
    icon_path: Option<String>,
    command: Option<String>,
    contexts: u16,
    /// Empty when no view type filter was supplied.
    view_types: Vec<&'static str>,
    document_patterns: Option<MatchPatternSet>,
    target_patterns: Option<MatchPatternSet>,
    enabled: bool,
    visible: bool,
    checked: bool,
    /// The document whose onclick of the item runs on a click. The pages of the extension each keep the onclick that
    /// they gave, so only the last one to give or clear it may run its own.
    onclick_document: Option<DocumentKey>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MenuLocation<'a> {
    #[default]
    Page,
    Button,
    PageAction,
    Tab,
    Tools,
    Bookmark(&'a str),
}

/// What a context menu is for, as the Hub knows it.
#[derive(Debug, Default)]
pub struct MenuContext<'a> {
    pub location: MenuLocation<'a>,
    /// The view containing the document. The browser's own menus have none.
    pub view_type: Option<&'a str>,
    /// The document that overrode its menu to point to a tab or bookmark.
    pub original_view_url: Option<&'a str>,
    pub page_url: &'a str,
    /// The URL of the document in a frame that the menu is for, and the ID of the frame. The menu of the page itself
    /// has none, and frame ID 0.
    pub frame_url: Option<&'a str>,
    pub frame_id: u64,
    pub target_element_id: Option<u64>,
    pub link_url: Option<&'a str>,
    pub link_text: Option<&'a str>,
    /// The URL of the image, video or audio.
    pub src_url: Option<&'a str>,
    /// "image", "video" or "audio".
    pub media_type: Option<&'a str>,
    pub selection_text: Option<&'a str>,
    pub editable: bool,
}

/// What the extension may learn of what a context menu is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageAccess {
    /// The URL of the page of the tab.
    pub page: bool,
    /// The extension holds an activeTab grant for the page.
    pub active_tab: bool,
    /// What comes from the documents that the menu may be for: the link, the media and the selected text.
    pub documents: bool,
}

impl MenuContext<'_> {
    fn contexts(&self) -> u16 {
        match self.location {
            MenuLocation::Button => return BUTTON_CONTEXT,
            MenuLocation::PageAction => return PAGE_ACTION_CONTEXT,
            MenuLocation::Tab => return TAB_CONTEXT,
            MenuLocation::Tools => return TOOLS_CONTEXT,
            MenuLocation::Bookmark(_) => return BOOKMARK_CONTEXT,
            MenuLocation::Page => {}
        }
        let bit = |name: &str| {
            CONTEXTS
                .iter()
                .find(|(context, _)| *context == name)
                .map_or(0, |(_, bit)| *bit)
        };
        let mut contexts = 0;
        if self.link_url.is_some() {
            contexts |= bit("link");
        }
        if let Some(media_type) = self.media_type {
            contexts |= bit(media_type);
        }
        if self.selection_text.is_some_and(|text| !text.is_empty()) {
            contexts |= bit("selection");
        }
        if self.editable {
            contexts |= bit("editable");
        }
        if self.frame_url.is_some() {
            contexts |= bit("frame");
        }
        // NB: As in the other browser, "page" is for a menu that is for nothing more specific.
        if contexts == 0 {
            contexts = bit("page");
        }
        contexts
    }

    // Both onShown and onClicked describe the menu, but only a click can grant activeTab access.
    fn fill_event_info(&self, info: &mut Map<String, Value>, access: PageAccess, clicked: bool) {
        if let Some(view_type) = self.view_type {
            info.insert("viewType".to_owned(), json!(view_type));
        }
        if let Some(url) = self.original_view_url {
            info.insert("frameUrl".to_owned(), json!(url));
        }
        if let MenuLocation::Bookmark(id) = self.location {
            info.insert("bookmarkId".to_owned(), json!(id));
        }
        if let Some(media_type) = self.media_type {
            info.insert("mediaType".to_owned(), json!(media_type));
        }
        info.insert("editable".to_owned(), json!(self.editable));
        if self.location == MenuLocation::Page {
            info.insert("frameId".to_owned(), json!(self.frame_id));
        }
        if access.page {
            info.insert("pageUrl".to_owned(), json!(self.page_url));
        }
        // The user can grant host access in response to the click. The opaque ID alone
        // does not allow access to the document: a script must be running in it to look up the element.
        if (access.documents || clicked)
            && let Some(id) = self.target_element_id
        {
            info.insert("targetElementId".to_owned(), json!(id));
        }
        // A click on the extension's item with activeTab can still report the clicked link,
        // media and selection. Its link label always requires access to the source document.
        if access.documents || (clicked && access.active_tab) {
            if let Some(frame_url) = self.frame_url {
                info.insert("frameUrl".to_owned(), json!(frame_url));
            }
            if let Some(link_url) = self.link_url {
                info.insert("linkUrl".to_owned(), json!(link_url));
                if access.documents
                    && let Some(label) = self.link_text
                {
                    let text: String = label.chars().take(MAX_MENU_TEXT_LENGTH).collect();
                    info.insert("linkText".to_owned(), json!(text));
                }
            }
            if let Some(src_url) = self.src_url {
                info.insert("srcUrl".to_owned(), json!(src_url));
            }
            if let Some(text) = self.selection_text.filter(|text| !text.is_empty()) {
                let text: String = text.chars().take(MAX_MENU_TEXT_LENGTH).collect();
                info.insert("selectionText".to_owned(), json!(text));
            }
        }
    }
}

/// The menu items of one extension, in their order. The items under one item are in that order too.
#[derive(Debug)]
pub struct ExtensionMenus {
    items: Vec<Item>,
    /// The name of the context of the menu of the toolbar button.
    button_context: &'static str,
    /// The host of the URLs of the extension's pages.
    extension_host: String,
    flavor: ExtensionFlavor,
}

impl Default for ExtensionMenus {
    fn default() -> Self {
        Self::new("action", "", ExtensionFlavor::Firefox)
    }
}

fn is_valid_id(id: &Value) -> bool {
    match id {
        Value::String(id) => id.len() <= MAX_ID_LENGTH,
        Value::Number(id) => id.is_i64(),
        _ => false,
    }
}

/// The ID as a key of a map, which tells a string from an integer.
fn key_of(id: &Value) -> String {
    id.to_string()
}

fn patterns(
    properties: &Map<String, Value>,
    key: &str,
    extension_host: &str,
) -> Result<Option<Option<MatchPatternSet>>, String> {
    match properties.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::Array(patterns)) if patterns.len() <= MAX_PATTERNS => {
            let patterns = patterns
                .iter()
                .map(|pattern| {
                    pattern
                        .as_str()
                        .ok_or_else(|| format!("{key} has an item that is not a string"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            // NB: As other browsers do, the patterns of link targets may name any scheme, as they only select links.
            let set = if key == "targetUrlPatterns" {
                MatchPatternSet::parse_link_targets(patterns)?
            } else {
                MatchPatternSet::parse_documents(patterns, extension_host)?
            };
            Ok(Some(Some(set)))
        }
        Some(_) => Err(format!("{key} is not a list of at most {MAX_PATTERNS} patterns")),
    }
}

/// The items at the top, and the items under each item by the key of its ID, each list in the order of the items.
struct Tree {
    roots: Vec<usize>,
    children: HashMap<String, Vec<usize>>,
}

impl Tree {
    fn children_of(&self, item: &Item) -> &[usize] {
        self.children.get(&key_of(&item.id)).map_or(&[], Vec::as_slice)
    }
}

impl ExtensionMenus {
    /// The menus of an extension whose toolbar button is for the context of the name: "action" in Manifest V3, and
    /// "browser_action" before it. A page action has a menu of its own.
    /// The host is that of the URLs of the extension's pages.
    pub fn new(button_context: &'static str, extension_host: &str, flavor: ExtensionFlavor) -> Self {
        Self {
            items: Vec::new(),
            button_context,
            extension_host: extension_host.to_owned(),
            flavor,
        }
    }

    // Prefer the smallest size at least as large as the menu icon, otherwise the largest.
    // Resolve paths against the extension root, never the document that made the item.
    fn icon_path(&self, icons: &Value) -> Option<String> {
        let (_, path) = icons
            .as_object()?
            .iter()
            .filter_map(|(size, path)| Some((size.parse::<u32>().ok()?, path.as_str()?)))
            .filter(|(size, _)| *size > 0)
            .min_by_key(|(size, _)| (*size < TOOLBAR_ICON_SIZE, size.abs_diff(TOOLBAR_ICON_SIZE)))?;
        if path.is_empty() || path.len() > MAX_ICON_URL_BYTES {
            return None;
        }
        let base = parse_url(&format!("{}://{}/", self.flavor.scheme(), self.extension_host))?;
        let url = basic_parse(path, BasicParseOptions::new().base_url(&base))?;
        if url.scheme() == "data" {
            return Some(url.as_str().to_owned());
        }
        if url.scheme() != base.scheme()
            || url.serialized_host() != base.serialized_host()
            || url.includes_credentials()
            || url.port().is_some()
        {
            return None;
        }
        Some(url.serialize_path().to_owned())
    }

    /// Forgets all items, as removeAll() does.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    fn find(&self, id: &Value) -> Option<usize> {
        self.items.iter().position(|item| item.id == *id)
    }

    fn tree(&self) -> Tree {
        let mut tree = Tree {
            roots: Vec::new(),
            children: HashMap::new(),
        };
        for (index, item) in self.items.iter().enumerate() {
            match &item.parent {
                Some(parent) => tree.children.entry(key_of(parent)).or_default().push(index),
                None => tree.roots.push(index),
            }
        }
        tree
    }

    /// The item and all items under it.
    fn subtree(&self, index: usize, tree: &Tree) -> Vec<usize> {
        let mut subtree = vec![index];
        let mut next = 0;
        while let Some(&index) = subtree.get(next) {
            subtree.extend_from_slice(tree.children_of(&self.items[index]));
            next += 1;
        }
        subtree
    }

    /// How many levels of items are under the item.
    fn height(&self, index: usize, tree: &Tree) -> usize {
        tree.children_of(&self.items[index])
            .iter()
            .map(|&child| 1 + self.height(child, tree))
            .max()
            .unwrap_or(0)
    }

    fn depth_of(&self, parent: Option<&Value>) -> usize {
        let mut depth = 0;
        let mut parent = parent.cloned();
        while let Some(id) = parent {
            depth += 1;
            parent = self.find(&id).and_then(|index| self.items[index].parent.clone());
        }
        depth
    }

    /// Sets the properties of the item, with the properties that create() or update() gave. The caller stores the item
    /// only if this succeeds.
    fn apply(&self, item: &mut Item, properties: &Map<String, Value>, is_new: bool) -> Result<(), String> {
        if let Some(kind) = optional_string(properties, "type")? {
            item.kind = match kind {
                "normal" => Kind::Normal,
                "checkbox" => Kind::Checkbox,
                "radio" => Kind::Radio,
                "separator" => Kind::Separator,
                _ => return Err(format!("Invalid enumeration value \"{kind}\" for type")),
            };
        }
        if let Some(title) = optional_string(properties, "title")? {
            if title.chars().count() > MAX_TITLE_LENGTH {
                return Err(format!("The title is longer than {MAX_TITLE_LENGTH} characters"));
            }
            title.clone_into(&mut item.title);
        }
        if let Some(icons) = properties.get("icons") {
            item.icon_path = self.icon_path(icons).filter(|path| {
                let other_bytes: usize = self
                    .items
                    .iter()
                    .filter(|other| other.id != item.id)
                    .filter_map(|other| other.icon_path.as_ref())
                    .map(String::len)
                    .sum();
                path.len() <= MAX_ICON_URL_BYTES && path.len() + other_bytes <= MAX_ICON_BYTES
            });
        }
        if let Some(contexts) = properties.get("contexts").filter(|contexts| !contexts.is_null()) {
            let Some(contexts) = contexts.as_array().filter(|contexts| !contexts.is_empty()) else {
                return Err("contexts is not a list of contexts".to_owned());
            };
            item.contexts = 0;
            for context in contexts {
                let name = context.as_str().unwrap_or_default();
                if name == "all" {
                    item.contexts |= ALL_CONTEXTS | BUTTON_CONTEXT | PAGE_ACTION_CONTEXT;
                } else if name == "page_action" {
                    item.contexts |= PAGE_ACTION_CONTEXT;
                } else if name == self.button_context {
                    item.contexts |= BUTTON_CONTEXT;
                } else if name == "tab" {
                    item.contexts |= TAB_CONTEXT;
                } else if name == "tools_menu" {
                    item.contexts |= TOOLS_CONTEXT;
                } else if name == "bookmark" {
                    item.contexts |= BOOKMARK_CONTEXT;
                } else if let Some((_, bit)) = CONTEXTS.iter().find(|(context, _)| *context == name) {
                    item.contexts |= bit;
                } else if !OTHER_CONTEXTS.contains(&name) {
                    return Err(format!("Invalid enumeration value {context} for contexts"));
                }
            }
        }
        if let Some(view_types) = properties.get("viewTypes").filter(|value| !value.is_null()) {
            let Some(view_types) = view_types.as_array().filter(|types| !types.is_empty()) else {
                return Err("viewTypes is not a nonempty list of view types".to_owned());
            };
            item.view_types.clear();
            for value in view_types {
                let Some(name) = ["tab", "popup", "sidebar"]
                    .into_iter()
                    .find(|&name| value.as_str() == Some(name))
                else {
                    return Err(format!("Invalid enumeration value {value} for viewTypes"));
                };
                if !item.view_types.contains(&name) {
                    item.view_types.push(name);
                }
            }
        }
        if let Some(patterns) = patterns(properties, "documentUrlPatterns", &self.extension_host)? {
            item.document_patterns = patterns;
        }
        if let Some(patterns) = patterns(properties, "targetUrlPatterns", &self.extension_host)? {
            item.target_patterns = patterns;
        }
        for (key, value) in [("enabled", &mut item.enabled), ("visible", &mut item.visible)] {
            if let Some(new_value) = optional_bool(properties, key)? {
                *value = new_value;
            }
        }
        if let Some(checked) = optional_bool(properties, "checked")? {
            // NB: As other browsers do, a radio item stays the checked one of its group until another one is.
            if is_new || checked || item.kind != Kind::Radio {
                item.checked = checked;
            }
        }
        if let Some(parent) = properties.get("parentId") {
            let parent = (!parent.is_null()).then(|| parent.clone());
            if let Some(parent) = &parent {
                let Some(index) = self.find(parent) else {
                    return Err(format!("Cannot find menu item with id {parent}"));
                };
                if self.items[index].kind == Kind::Separator {
                    return Err("A separator cannot have menu items".to_owned());
                }
                let mut ancestor = Some(parent.clone());
                while let Some(id) = ancestor {
                    if !is_new && id == item.id {
                        return Err("MenuItem cannot be an ancestor (or self) of its new parent.".to_owned());
                    }
                    ancestor = self.find(&id).and_then(|index| self.items[index].parent.clone());
                }
                // NB: The items under the item move with it.
                let height = if is_new {
                    0
                } else {
                    self.find(&item.id).map_or(0, |index| self.height(index, &self.tree()))
                };
                if self.depth_of(Some(parent)) + height > MAX_DEPTH {
                    return Err(format!("A menu goes at most {MAX_DEPTH} levels deep"));
                }
                // When creating or moving an item, omitted contexts are inherited from its parent.
                if properties.get("contexts").is_none_or(Value::is_null) {
                    item.contexts = self.items[index].contexts;
                }
            }
            item.parent = parent;
        }
        if item.kind == Kind::Separator
            && !is_new
            && self.items.iter().any(|other| other.parent.as_ref() == Some(&item.id))
        {
            return Err("A separator cannot have menu items".to_owned());
        }
        Ok(())
    }

    /// Makes each radio group have one checked item, as other browsers do: the preferred item if it is in the group,
    /// else the last checked one, else the first. A radio group is a run of radio items among the items under one item.
    fn check_one_of_each_radio_group(&mut self, preferred: Option<&Value>) {
        let tree = self.tree();
        for siblings in std::iter::once(&tree.roots).chain(tree.children.values()) {
            let mut start = 0;
            while start < siblings.len() {
                let mut end = start;
                while end < siblings.len() && self.items[siblings[end]].kind == Kind::Radio {
                    end += 1;
                }
                let Some(run) = siblings.get(start..end).filter(|run| !run.is_empty()) else {
                    start += 1;
                    continue;
                };
                let checked = run
                    .iter()
                    .find(|&&index| preferred == Some(&self.items[index].id))
                    .or_else(|| run.iter().rev().find(|&&index| self.items[index].checked))
                    .unwrap_or(&run[0]);
                let checked = *checked;
                for &index in run {
                    self.items[index].checked = index == checked;
                }
                start = end;
            }
        }
    }

    /// Runs the function of the menus API that the document of the extension called, with its arguments. remove()
    /// answers with the IDs of the items that it removed, the item and those under it. The properties of create() and
    /// update() have "onclick" only where the page gave one: true for a function, and false for null.
    pub fn handle(&mut self, document: DocumentKey, function: &str, arguments: &[Value]) -> Result<Value, String> {
        let properties_of = |value: &Value| -> Result<Map<String, Value>, String> {
            value
                .as_object()
                .cloned()
                .ok_or_else(|| "The properties are not an object".to_owned())
        };
        match (function, arguments) {
            // NB: The page chose the ID of an item without one, as create() returns it at once.
            ("create", [properties]) => {
                let properties = properties_of(properties)?;
                let id = properties.get("id").cloned().unwrap_or(Value::Null);
                if !is_valid_id(&id) {
                    return Err("The ID of a menu item is not a string or an integer".to_owned());
                }
                if self.find(&id).is_some() {
                    return Err(format!("ID already exists: {}", id_text(&id)));
                }
                if self.items.len() >= MAX_ITEMS {
                    return Err(format!("An extension has at most {MAX_ITEMS} menu items"));
                }
                let mut item = Item {
                    id,
                    parent: None,
                    kind: Kind::Normal,
                    title: String::new(),
                    icon_path: None,
                    command: optional_string(&properties, "command")?
                        .filter(|command| command.len() <= MAX_ID_LENGTH)
                        .map(str::to_owned),
                    contexts: CONTEXTS[0].1,
                    view_types: Vec::new(),
                    document_patterns: None,
                    target_patterns: None,
                    enabled: true,
                    visible: true,
                    checked: false,
                    onclick_document: None,
                };
                self.apply(&mut item, &properties, true)?;
                if let Some(onclick) = optional_bool(&properties, "onclick")? {
                    item.onclick_document = onclick.then_some(document);
                }
                self.items.push(item);
                // NB: The new item is the last of the items under its parent, so it is checked if it says so.
                self.check_one_of_each_radio_group(None);
                Ok(Value::Null)
            }
            ("update", [id, properties]) => {
                let properties = properties_of(properties)?;
                let index = self
                    .find(id)
                    .ok_or_else(|| format!("Cannot find menu item with id {}", id_text(id)))?;
                let mut item = self.items[index].clone();
                self.apply(&mut item, &properties, false)?;
                if let Some(onclick) = optional_bool(&properties, "onclick")? {
                    item.onclick_document = onclick.then_some(document);
                }
                // NB: As in other browsers, an item that moves comes after the items that are under its new parent.
                if properties.contains_key("parentId") {
                    self.items.remove(index);
                    self.items.push(item);
                } else {
                    self.items[index] = item;
                }
                let checks = properties.get("checked") == Some(&Value::Bool(true));
                self.check_one_of_each_radio_group(checks.then_some(id));
                Ok(Value::Null)
            }
            ("remove", [id]) => {
                let index = self
                    .find(id)
                    .ok_or_else(|| format!("Cannot find menu item with id {}", id_text(id)))?;
                // NB: The items under it go with it.
                let subtree = self.subtree(index, &self.tree());
                let mut removed = vec![false; self.items.len()];
                let ids: Vec<Value> = subtree
                    .iter()
                    .map(|&index| {
                        removed[index] = true;
                        self.items[index].id.clone()
                    })
                    .collect();
                let mut removed = removed.into_iter();
                self.items.retain(|_| !removed.next().unwrap_or(false));
                self.check_one_of_each_radio_group(None);
                Ok(Value::Array(ids))
            }
            ("removeAll", []) => {
                self.clear();
                Ok(Value::Null)
            }
            // NB: The browser builds each menu as it opens, from what the items are then, so a menu that is open
            //     already shows what it showed.
            ("refresh", []) => Ok(Value::Null),
            _ => Err(format!("menus.{function}() is not supported")),
        }
    }

    /// The items that a context menu for the context shows, each before the items under it, which keep their order.
    fn shown_order(&self, context: &MenuContext) -> Vec<usize> {
        let contexts = context.contexts();
        // NB: As in other browsers, the patterns of documents match the document that the menu is for.
        let document_url = parse_url(context.frame_url.unwrap_or(context.page_url));
        let original_view_url = context.original_view_url.and_then(parse_url);
        let target_urls: Vec<_> = [context.link_url, context.src_url]
            .into_iter()
            .flatten()
            .filter_map(parse_url)
            .collect();
        let shows = |item: &Item| {
            if !item.visible || item.contexts & contexts == 0 {
                return false;
            }
            // Copy as Markdown probes a context by creating an untitled item and immediately removing it.
            // Keep such entries available for update and removal without showing a blank row in the menu.
            if item.kind != Kind::Separator && item.title.is_empty() {
                return false;
            }
            if !item.view_types.is_empty() && !context.view_type.is_some_and(|name| item.view_types.contains(&name)) {
                return false;
            }
            // With viewTypes, documentUrlPatterns applies to the document that opened the menu,
            // even if the extension chose the context of a tab or a bookmark.
            let bookmark = matches!(context.location, MenuLocation::Bookmark(_));
            if let Some(patterns) = &item.document_patterns {
                if !item.view_types.is_empty() && context.original_view_url.is_some() {
                    if !original_view_url.as_ref().is_some_and(|url| patterns.matches(url)) {
                        return false;
                    }
                } else if !bookmark && !document_url.as_ref().is_some_and(|url| patterns.matches(url)) {
                    return false;
                }
            }
            bookmark
                || item
                    .target_patterns
                    .as_ref()
                    .is_none_or(|patterns| target_urls.iter().any(|url| patterns.matches(url)))
        };
        let tree = self.tree();
        let mut shown = Vec::new();
        let mut shown_top_level_items = 0;
        // NB: A menu shows no item under an item that it does not show.
        let mut stack: Vec<usize> = tree.roots.iter().rev().copied().collect();
        while let Some(index) = stack.pop() {
            let item = &self.items[index];
            if shows(item) {
                if matches!(context.location, MenuLocation::Button | MenuLocation::PageAction) && item.parent.is_none()
                {
                    if shown_top_level_items == MAX_BUTTON_TOP_LEVEL_ITEMS {
                        continue;
                    }
                    shown_top_level_items += 1;
                }
                shown.push(index);
                stack.extend(tree.children_of(item).iter().rev());
            }
        }
        shown
    }

    /// The items that a context menu for the context shows, as a JSON list, each before the items under it, with its
    /// ID, the ID of its parent, its type, its title, and whether it is enabled and checked.
    pub fn shown_items(&self, context: &MenuContext) -> Value {
        // NB: As in the other browser, "%s" in a title stands for the selected text only where there is some.
        let selection: Option<String> = context.selection_text.filter(|text| !text.is_empty()).map(|text| {
            let text = text.trim();
            let mut shown: String = text.chars().take(MAX_TITLE_SELECTION_LENGTH).collect();
            if text.chars().count() > MAX_TITLE_SELECTION_LENGTH {
                shown.push('\u{2026}');
            }
            shown
        });
        let items: Vec<Value> = self
            .shown_order(context)
            .into_iter()
            .map(|index| {
                let item = &self.items[index];
                json!({
                    "id": item.id,
                    "parentId": item.parent,
                    "type": item.kind.name(),
                    "title": selection.as_ref().map_or_else(|| item.title.clone(), |selection| item.title.replace("%s", selection)),
                    "enabled": item.enabled,
                    "checked": item.checked,
                    "iconPath": item.icon_path,
                })
            })
            .collect();
        Value::Array(items)
    }

    /// The OnShownData of the items actually shown, even if none of the extension's items matched.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/onShown
    pub fn shown_info(&self, context: &MenuContext, items: &Value, access: PageAccess) -> Value {
        let mask = context.contexts();
        let mut contexts = Vec::new();
        match context.location {
            MenuLocation::Tab => contexts.push("tab"),
            MenuLocation::Tools => contexts.push("tools_menu"),
            MenuLocation::Bookmark(_) => contexts.push("bookmark"),
            MenuLocation::Button => contexts.extend([self.button_context, "all"]),
            MenuLocation::PageAction => contexts.extend(["page_action", "all"]),
            MenuLocation::Page => {
                for (name, bit) in CONTEXTS {
                    if mask & bit != 0 {
                        contexts.push(name);
                    }
                }
                contexts.push("all");
            }
        }
        let ids: Vec<_> = items.as_array().into_iter().flatten().map(|item| &item["id"]).collect();
        let mut info = Map::new();
        info.insert("menuIds".to_owned(), json!(ids));
        info.insert("contexts".to_owned(), json!(contexts));
        context.fill_event_info(&mut info, access, false);
        Value::Object(info)
    }

    /// A menu may also invoke a built-in action command before dispatching menus.onClicked.
    pub fn command(&self, id: &Value) -> Option<&str> {
        self.items[self.find(id)?].command.as_deref()
    }

    /// The document whose onclick runs when the user clicks the item with the ID, see Item::onclick_document.
    pub fn onclick_document(&self, id: &Value) -> Option<DocumentKey> {
        self.items[self.find(id)?].onclick_document
    }

    /// The user clicked the item with the ID in a context menu for the context. A checkbox changes its state, and a
    /// radio item becomes the checked one of its group. Returns the OnClickData of menus.onClicked without the
    /// modifiers and the button, or none if the item is gone, or no longer shown for the context. The URL of the page
    /// is there only with `PageAccess::page`, and the link, the media and the selected text only with
    /// `PageAccess::documents`.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/menus/OnClickData
    /// Whether the menu for the context shows the item, enabled, so that a click on it counts.
    pub fn can_click(&self, id: &Value, context: &MenuContext) -> bool {
        self.find(id)
            .is_some_and(|index| self.items[index].enabled && self.shown_order(context).contains(&index))
    }

    pub fn click(&mut self, id: &Value, context: &MenuContext, access: PageAccess) -> Option<Map<String, Value>> {
        if !self.can_click(id, context) {
            return None;
        }
        let index = self.find(id)?;
        let was_checked = self.items[index].checked;
        match self.items[index].kind {
            Kind::Checkbox => self.items[index].checked = !was_checked,
            Kind::Radio => {
                self.items[index].checked = true;
                self.check_one_of_each_radio_group(Some(id));
            }
            Kind::Normal | Kind::Separator => {}
        }
        let item = &self.items[index];
        let mut info = Map::new();
        info.insert("menuItemId".to_owned(), item.id.clone());
        if let Some(parent) = &item.parent {
            info.insert("parentMenuItemId".to_owned(), parent.clone());
        }
        context.fill_event_info(&mut info, access, true);
        if matches!(item.kind, Kind::Checkbox | Kind::Radio) {
            info.insert("wasChecked".to_owned(), json!(was_checked));
            info.insert("checked".to_owned(), json!(item.checked));
        }
        Some(info)
    }
}

/// The ID as the errors of the other browser name it.
fn id_text(id: &Value) -> String {
    match id {
        Value::String(id) => id.clone(),
        id => id.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOCUMENT: DocumentKey = (1, 1);

    fn create(menus: &mut ExtensionMenus, properties: Value) -> Result<Value, String> {
        menus.handle(DOCUMENT, "create", &[properties])
    }

    const PAGE: MenuContext = MenuContext {
        location: MenuLocation::Page,
        view_type: Some("tab"),
        original_view_url: None,
        page_url: "https://a.example/",
        frame_url: None,
        frame_id: 0,
        link_url: None,
        link_text: None,
        target_element_id: None,
        src_url: None,
        media_type: None,
        selection_text: None,
        editable: false,
    };

    const SEES: PageAccess = PageAccess {
        page: true,
        active_tab: false,
        documents: true,
    };

    fn ids(shown: &Value) -> Vec<Value> {
        shown
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].clone())
            .collect()
    }

    #[test]
    fn the_menu_of_the_toolbar_button_shows_its_own_items_and_at_most_six_at_the_top() {
        let button = MenuContext {
            location: MenuLocation::Button,
            view_type: None,
            ..PAGE
        };
        let mut menus = ExtensionMenus::new("browser_action", "", ExtensionFlavor::Firefox);
        for (id, contexts) in [
            ("page", json!(["page"])),
            ("all", json!(["all"])),
            ("action", json!(["action"])),
            ("page_action", json!(["page_action"])),
            ("button", json!(["browser_action"])),
            ("both", json!(["page", "browser_action"])),
        ] {
            assert!(create(&mut menus, json!({ "id": id, "title": id, "contexts": contexts })).is_ok());
        }
        assert!(
            create(
                &mut menus,
                json!({ "id": "child", "title": "Child", "parentId": "button" })
            )
            .is_ok()
        );
        assert_eq!(
            ids(&menus.shown_items(&button)),
            [json!("all"), json!("button"), json!("child"), json!("both")]
        );
        assert_eq!(
            ids(&menus.shown_items(&PAGE)),
            [json!("page"), json!("all"), json!("both")]
        );
        for n in 0..6 {
            let id = format!("more {n}");
            assert!(
                create(
                    &mut menus,
                    json!({ "id": id, "title": id, "contexts": ["browser_action"] })
                )
                .is_ok()
            );
        }
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("both"), json!({ "visible": false })])
                .is_ok()
        );
        let shown = ids(&menus.shown_items(&button));
        assert_eq!(
            shown,
            [
                json!("all"),
                json!("button"),
                json!("child"),
                json!("more 0"),
                json!("more 1"),
                json!("more 2"),
                json!("more 3")
            ]
        );
        assert!(!menus.can_click(&json!("more 4"), &button));
        let info = menus.click(&json!("child"), &button, SEES).unwrap();
        assert_eq!(info.get("pageUrl"), Some(&json!("https://a.example/")));
        assert_eq!(info.get("frameId"), None);
        assert_eq!(info.get("viewType"), None);
        // NB: Manifest V3 names the button "action".
        let mut menus = ExtensionMenus::default();
        assert!(
            create(
                &mut menus,
                json!({ "id": "v3", "title": "V3", "contexts": ["action", "browser_action"] })
            )
            .is_ok()
        );
        assert!(
            create(
                &mut menus,
                json!({ "id": "v2", "title": "V2", "contexts": ["browser_action"] })
            )
            .is_ok()
        );
        assert_eq!(ids(&menus.shown_items(&button)), [json!("v3")]);
    }

    #[test]
    fn menu_icon_paths_belong_to_the_extension_and_follow_the_item() {
        let mut menus = ExtensionMenus::new("action", "own", ExtensionFlavor::Firefox);
        let icons = json!({ "16": "small.png", "64": "large.png", "48": "icons/../medium.svg?version=1" });
        create(&mut menus, json!({ "id": "item", "title": "Open", "icons": icons })).unwrap();
        assert_eq!(menus.shown_items(&PAGE)[0]["iconPath"], "/medium.svg");
        menus
            .handle((2, 1), "update", &[json!("item"), json!({ "title": "Renamed" })])
            .unwrap();
        assert_eq!(menus.shown_items(&PAGE)[0]["iconPath"], "/medium.svg");
        for (icons, expected) in [
            (
                json!({ "16": "/small.svg", "24": "moz-extension://own/larger.svg" }),
                json!("/larger.svg"),
            ),
            (Value::Null, Value::Null),
            (
                json!({ "32": "data:image/png;base64,IA==" }),
                json!("data:image/png;base64,IA=="),
            ),
            (json!({}), Value::Null),
            (json!({ "16": "https://example.org/icon.png" }), Value::Null),
            (json!({ "16": "moz-extension://other/icon.png" }), Value::Null),
            (json!({ "16": "x".repeat(MAX_ICON_URL_BYTES + 1) }), Value::Null),
        ] {
            menus
                .handle(DOCUMENT, "update", &[json!("item"), json!({ "icons": icons })])
                .unwrap();
            let items = menus.shown_items(&PAGE);
            assert_eq!(items[0]["iconPath"], expected);
            assert_eq!(items[0]["title"], "Renamed");
        }
    }

    #[test]
    fn items_are_checked_as_they_are_made() {
        let mut menus = ExtensionMenus::default();
        assert!(create(&mut menus, json!({ "id": "a", "title": "A" })).is_ok());
        assert_eq!(
            create(&mut menus, json!({ "id": "a", "title": "A" })),
            Err("ID already exists: a".to_owned())
        );
        assert!(create(&mut menus, json!({ "id": "b" })).is_ok());
        assert!(create(&mut menus, json!({ "id": 1, "type": "separator" })).is_ok());
        assert_eq!(
            create(&mut menus, json!({ "id": "c", "title": "C", "parentId": 1 })),
            Err("A separator cannot have menu items".to_owned())
        );
        assert_eq!(
            create(&mut menus, json!({ "id": "d", "title": "D", "parentId": "nothing" })),
            Err("Cannot find menu item with id \"nothing\"".to_owned())
        );
        assert!(create(&mut menus, json!({ "id": "e", "title": "E", "contexts": ["bogus"] })).is_err());
        assert!(create(&mut menus, json!({ "id": "f", "title": "F", "parentId": "a" })).is_ok());
        assert_eq!(
            menus.handle(DOCUMENT, "update", &[json!("a"), json!({ "parentId": "f" })]),
            Err("MenuItem cannot be an ancestor (or self) of its new parent.".to_owned())
        );
        assert!(menus.handle(DOCUMENT, "remove", &[json!("a")]).is_ok());
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("f"), json!({ "title": "F" })])
                .is_err()
        );
        let mut parent = json!("a");
        assert!(create(&mut menus, json!({ "id": "a", "title": "A" })).is_ok());
        for depth in 0..MAX_DEPTH {
            let id = json!(format!("level {depth}"));
            assert!(create(&mut menus, json!({ "id": id, "title": "T", "parentId": parent })).is_ok());
            parent = id;
        }
        assert!(create(&mut menus, json!({ "id": "deep", "title": "T", "parentId": parent })).is_err());
    }

    #[test]
    fn menus_show_the_items_for_their_context() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "page", "title": "Page" })).unwrap();
        create(
            &mut menus,
            json!({ "id": "link", "title": "Link", "contexts": ["link"] }),
        )
        .unwrap();
        create(
            &mut menus,
            json!({ "id": "child", "title": "Child", "parentId": "link" }),
        )
        .unwrap();
        create(
            &mut menus,
            json!({ "id": "sel", "title": "Find %s", "contexts": ["selection"] }),
        )
        .unwrap();
        create(
            &mut menus,
            json!({ "id": "b", "title": "B", "contexts": ["all"], "documentUrlPatterns": ["https://b.example/*"] }),
        )
        .unwrap();
        create(&mut menus, json!({ "id": "hidden", "title": "H", "visible": false })).unwrap();
        create(&mut menus, json!({ "id": "tab", "title": "T", "contexts": ["tab"] })).unwrap();
        assert_eq!(ids(&menus.shown_items(&PAGE)), [json!("page")]);
        let link = MenuContext {
            link_url: Some("https://c.example/"),
            ..PAGE
        };
        assert_eq!(ids(&menus.shown_items(&link)), [json!("link"), json!("child")]);
        let selection = MenuContext {
            selection_text: Some(" word "),
            page_url: "https://b.example/x",
            ..PAGE
        };
        let shown = menus.shown_items(&selection);
        assert_eq!(ids(&shown), [json!("sel"), json!("b")]);
        assert_eq!(shown[0]["title"], "Find word");
    }

    #[test]
    fn document_patterns_may_name_the_pages_of_the_extension() {
        let mut menus = ExtensionMenus::new("action", "own", ExtensionFlavor::Firefox);
        for (id, pattern) in [
            ("any", "moz-extension://*/*"),
            ("own", "moz-extension://own/*"),
            ("other", "moz-extension://other/*"),
            ("web", "https://*/*"),
        ] {
            create(
                &mut menus,
                json!({ "id": id, "title": id, "documentUrlPatterns": [pattern] }),
            )
            .unwrap();
        }
        let page = |url| MenuContext { page_url: url, ..PAGE };
        assert_eq!(
            ids(&menus.shown_items(&page("moz-extension://own/page.html"))),
            [json!("any"), json!("own")]
        );
        assert!(ids(&menus.shown_items(&page("moz-extension://other/page.html"))).is_empty());
        assert_eq!(ids(&menus.shown_items(&PAGE)), [json!("web")]);
    }

    #[test]
    fn link_targets_may_have_any_scheme() {
        let mut menus = ExtensionMenus::default();
        create(
            &mut menus,
            json!({ "id": "abp", "title": "Subscribe", "contexts": ["link"], "targetUrlPatterns": ["abp:*", "https://*/*abp=*"] }),
        )
        .unwrap();
        assert!(
            create(
                &mut menus,
                json!({ "id": "bad", "title": "B", "documentUrlPatterns": ["abp:*"] })
            )
            .is_err()
        );
        assert!(
            create(
                &mut menus,
                json!({ "id": "bad", "title": "B", "targetUrlPatterns": ["abp:"] })
            )
            .is_err()
        );
        for pattern in ["1bad:*", "a b:*", "-x:*"] {
            assert!(
                create(
                    &mut menus,
                    json!({ "id": "bad", "title": "B", "targetUrlPatterns": [pattern] })
                )
                .is_err()
            );
        }
        let link = |url| MenuContext {
            link_url: Some(url),
            ..PAGE
        };
        assert_eq!(
            ids(&menus.shown_items(&link("abp:subscribe?location=https://a.example/list.txt"))),
            [json!("abp")]
        );
        assert_eq!(
            ids(&menus.shown_items(&link("abp://subscribe/?location=https://a.example/list.txt"))),
            [json!("abp")]
        );
        assert!(ids(&menus.shown_items(&link("https://c.example/"))).is_empty());
        assert_eq!(
            ids(&menus.shown_items(&link("https://c.example/?abp=1"))),
            [json!("abp")]
        );
    }

    #[test]
    fn menus_of_frames_match_the_document_of_the_frame() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "page", "title": "Page" })).unwrap();
        create(
            &mut menus,
            json!({ "id": "frame", "title": "Frame", "contexts": ["frame"] }),
        )
        .unwrap();
        create(
            &mut menus,
            json!({ "id": "b", "title": "B", "contexts": ["all"], "documentUrlPatterns": ["https://b.example/*"] }),
        )
        .unwrap();
        let frame = MenuContext {
            frame_url: Some("https://b.example/frame"),
            frame_id: 7,
            ..PAGE
        };
        assert_eq!(ids(&menus.shown_items(&frame)), [json!("frame"), json!("b")]);
        let info = menus.click(&json!("frame"), &frame, SEES).unwrap();
        assert_eq!(
            (info["frameId"].clone(), info["frameUrl"].clone()),
            (json!(7), json!("https://b.example/frame"))
        );
        let info = menus.click(&json!("frame"), &frame, PageAccess::default()).unwrap();
        assert_eq!(info["frameId"], 7);
        assert!(!info.contains_key("frameUrl"));
    }

    #[test]
    fn only_the_last_document_to_give_an_onclick_runs_it() {
        let mut menus = ExtensionMenus::default();
        let other = (1, 2);
        create(&mut menus, json!({ "id": "a", "title": "A", "onclick": true })).unwrap();
        assert_eq!(menus.onclick_document(&json!("a")), Some(DOCUMENT));
        menus
            .handle(other, "update", &[json!("a"), json!({ "onclick": true })])
            .unwrap();
        assert_eq!(menus.onclick_document(&json!("a")), Some(other));
        assert!(
            menus
                .handle(
                    DOCUMENT,
                    "update",
                    &[json!("a"), json!({ "type": "x", "onclick": false })]
                )
                .is_err()
        );
        assert_eq!(menus.onclick_document(&json!("a")), Some(other));
        menus
            .handle(DOCUMENT, "update", &[json!("a"), json!({ "title": "B" })])
            .unwrap();
        assert_eq!(menus.onclick_document(&json!("a")), Some(other));
        menus
            .handle(DOCUMENT, "update", &[json!("a"), json!({ "onclick": false })])
            .unwrap();
        assert_eq!(menus.onclick_document(&json!("a")), None);
    }

    #[test]
    fn clicks_change_checkboxes_and_radio_groups() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "box", "title": "Box", "type": "checkbox" })).unwrap();
        create(
            &mut menus,
            json!({ "id": "r1", "title": "R1", "type": "radio", "checked": true }),
        )
        .unwrap();
        create(&mut menus, json!({ "id": "r2", "title": "R2", "type": "radio" })).unwrap();
        create(&mut menus, json!({ "id": "off", "title": "Off", "enabled": false })).unwrap();
        let info = menus.click(&json!("box"), &PAGE, SEES).unwrap();
        assert_eq!(
            (info["wasChecked"].clone(), info["checked"].clone()),
            (json!(false), json!(true))
        );
        assert_eq!(info["pageUrl"], "https://a.example/");
        let info = menus.click(&json!("r2"), &PAGE, SEES).unwrap();
        assert_eq!(info["checked"], true);
        let shown = menus.shown_items(&PAGE);
        assert_eq!(shown[1]["checked"], false);
        assert_eq!(shown[2]["checked"], true);
        assert!(menus.click(&json!("off"), &PAGE, SEES).is_none());
        assert!(menus.click(&json!("nothing"), &PAGE, SEES).is_none());
    }

    #[test]
    fn clicks_hide_the_page_without_access() {
        let mut menus = ExtensionMenus::default();
        create(
            &mut menus,
            json!({ "id": "a", "title": "A", "contexts": ["link", "selection"] }),
        )
        .unwrap();
        let context = MenuContext {
            link_url: Some("https://c.example/"),
            selection_text: Some("word"),
            ..PAGE
        };
        let info = menus.click(&json!("a"), &context, PageAccess::default()).unwrap();
        assert_eq!(info["menuItemId"], "a");
        for key in ["pageUrl", "frameUrl", "linkUrl", "srcUrl", "selectionText"] {
            assert!(!info.contains_key(key), "{key}");
        }
        let info = menus.click(&json!("a"), &context, SEES).unwrap();
        assert_eq!(
            (info["linkUrl"].clone(), info["selectionText"].clone()),
            (json!("https://c.example/"), json!("word"))
        );
    }

    #[test]
    fn clicks_tell_the_page_and_the_documents_apart() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "a", "title": "A", "contexts": ["link"] })).unwrap();
        let context = MenuContext {
            link_url: Some("https://c.example/"),
            ..PAGE
        };
        let page_only = PageAccess {
            page: true,
            active_tab: false,
            documents: false,
        };
        let info = menus.click(&json!("a"), &context, page_only).unwrap();
        assert_eq!(info["pageUrl"], "https://a.example/");
        assert!(!info.contains_key("linkUrl"));
    }

    #[test]
    fn failed_updates_change_nothing() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "a", "title": "A" })).unwrap();
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("a"), json!({ "title": 42 })])
                .is_err()
        );
        assert!(
            menus
                .handle(
                    DOCUMENT,
                    "update",
                    &[
                        json!("a"),
                        json!({ "visible": false, "type": "separator", "parentId": "missing" })
                    ]
                )
                .is_err()
        );
        let shown = menus.shown_items(&PAGE);
        assert_eq!(
            (shown[0]["title"].clone(), shown[0]["type"].clone()),
            (json!("A"), json!("normal"))
        );
    }

    #[test]
    fn moves_keep_menus_within_their_depth() {
        let mut menus = ExtensionMenus::default();
        for chain in ["a", "b"] {
            let mut parent = Value::Null;
            for level in 0..MAX_DEPTH {
                let id = json!(format!("{chain}{level}"));
                create(&mut menus, json!({ "id": id, "title": "T", "parentId": parent })).unwrap();
                parent = id;
            }
        }
        assert_eq!(
            menus.handle(DOCUMENT, "update", &[json!("b0"), json!({ "parentId": "a7" })]),
            Err(format!("A menu goes at most {MAX_DEPTH} levels deep"))
        );
        // NB: The deepest item that moves would have MAX_DEPTH items above it.
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("b6"), json!({ "parentId": "a6" })])
                .is_ok()
        );
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("b4"), json!({ "parentId": "a7" })])
                .is_err()
        );
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("b5"), json!({ "parentId": "a7" })])
                .is_ok()
        );
    }

    #[test]
    fn parents_come_before_the_items_under_them() {
        let mut menus = ExtensionMenus::default();
        for id in ["a", "b", "c"] {
            create(&mut menus, json!({ "id": id, "title": id })).unwrap();
        }
        create(&mut menus, json!({ "id": "a1", "title": "A1", "parentId": "a" })).unwrap();
        create(&mut menus, json!({ "id": "c1", "title": "C1", "parentId": "c" })).unwrap();
        menus
            .handle(DOCUMENT, "update", &[json!("a"), json!({ "parentId": "c" })])
            .unwrap();
        // NB: An item that moves goes after the items under its new parent, and the other items keep their order.
        assert_eq!(
            ids(&menus.shown_items(&PAGE)),
            [json!("b"), json!("c"), json!("c1"), json!("a"), json!("a1")]
        );
        assert_eq!(
            menus.handle(DOCUMENT, "remove", &[json!("c")]),
            Ok(json!(["c", "c1", "a", "a1"]))
        );
        assert_eq!(ids(&menus.shown_items(&PAGE)), [json!("b")]);
    }

    #[test]
    fn separators_have_no_items_under_them() {
        let mut menus = ExtensionMenus::default();
        create(&mut menus, json!({ "id": "p", "title": "P" })).unwrap();
        create(&mut menus, json!({ "id": "c", "title": "C", "parentId": "p" })).unwrap();
        assert_eq!(
            menus.handle(DOCUMENT, "update", &[json!("p"), json!({ "type": "separator" })]),
            Err("A separator cannot have menu items".to_owned())
        );
        assert!(
            menus
                .handle(DOCUMENT, "update", &[json!("c"), json!({ "type": "separator" })])
                .is_ok()
        );
    }

    #[test]
    fn each_radio_group_has_one_checked_item() {
        let mut menus = ExtensionMenus::default();
        let checked = |menus: &ExtensionMenus| -> Vec<Value> {
            menus
                .shown_items(&PAGE)
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["checked"] == true)
                .map(|item| item["id"].clone())
                .collect()
        };
        create(&mut menus, json!({ "id": "p", "title": "P" })).unwrap();
        create(
            &mut menus,
            json!({ "id": "r1", "title": "R1", "type": "radio", "parentId": "p" }),
        )
        .unwrap();
        // NB: An item of another menu does not split the group.
        create(&mut menus, json!({ "id": "x", "title": "X" })).unwrap();
        create(
            &mut menus,
            json!({ "id": "r2", "title": "R2", "type": "radio", "parentId": "p" }),
        )
        .unwrap();
        assert_eq!(checked(&menus), [json!("r1")]);
        menus
            .handle(DOCUMENT, "update", &[json!("r2"), json!({ "checked": true })])
            .unwrap();
        assert_eq!(checked(&menus), [json!("r2")]);
        menus
            .handle(DOCUMENT, "update", &[json!("r2"), json!({ "checked": false })])
            .unwrap();
        assert_eq!(checked(&menus), [json!("r2")]);
        create(
            &mut menus,
            json!({ "id": "r3", "title": "R3", "type": "radio", "parentId": "p", "checked": true }),
        )
        .unwrap();
        assert_eq!(checked(&menus), [json!("r3")]);
        menus.click(&json!("r1"), &PAGE, SEES).unwrap();
        assert_eq!(checked(&menus), [json!("r1")]);
        // NB: An item of another type between them makes two groups.
        menus
            .handle(DOCUMENT, "update", &[json!("r2"), json!({ "type": "normal" })])
            .unwrap();
        assert_eq!(checked(&menus), [json!("r1"), json!("r3")]);
        menus.handle(DOCUMENT, "remove", &[json!("r1")]).unwrap();
        assert_eq!(checked(&menus), [json!("r3")]);
    }
}
