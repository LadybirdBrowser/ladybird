/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The bookmarks API. The Hub checks the call here, asks the UI for the tree or to make one edit, and builds
//! the answer here from the tree or the item that changed.
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks

use serde_json::{Map, Value, json};

use liburl_rust::url::ExcludeFragment;

use super::api::expect_properties;
use super::parse_url;
use super::tabs::optional_string;

/// The longest JSON of the bookmarks that the Hub reads from the UI.
pub const MAX_TREE_JSON_LENGTH: usize = 64 * 1024 * 1024;

/// The most bookmarks and folders that the Hub reads from the UI.
const MAX_NODES: usize = 100_000;

/// The UI stores toolbar children; reserve the root and standard folders for the extension reader.
pub const MAX_BOOKMARK_ITEMS: usize = 99_995;
const _: () = assert!(MAX_BOOKMARK_ITEMS + 1 + STANDARD_FOLDERS.len() == MAX_NODES);

/// The most IDs that bookmarks.get() takes. The other browser gives a node for each ID, also for an ID given twice.
const MAX_IDS: usize = 10_000;

/// The longest JSON of an answer, which the Hub checks before it builds the answer, as a few IDs can name long titles
/// many times.
const MAX_ANSWER_LENGTH: usize = 16 * 1024 * 1024;

/// The bytes of JSON that a node takes besides its strings, at most.
const NODE_OVERHEAD: usize = 256;

/// The most bytes of JSON that the string takes, with each byte that JSON escapes taken at its longest escape.
fn json_length(string: &str) -> usize {
    string
        .bytes()
        .map(|byte| {
            if byte < 0x20 || byte == b'"' || byte == b'\\' {
                6
            } else {
                1
            }
        })
        .sum()
}

/// The longest text that bookmarks.search() takes, in characters.
pub const MAX_QUERY_LENGTH: usize = 1024;

const NOT_FOUND: &str = "Bookmark not found";

const ROOT_ID: &str = "root________";
const TOOLBAR_ID: &str = "toolbar_____";

/// The folders that the root always has in other browsers, with their IDs, indexes and titles there, which extensions
/// look for. The bookmarks of the browser are those of the toolbar, as the browser shows them in its bookmarks bar.
const STANDARD_FOLDERS: [(&str, usize, &str); 4] = [
    ("menu________", 0, "Bookmarks Menu"),
    (TOOLBAR_ID, 1, "Bookmarks Toolbar"),
    ("unfiled_____", 3, "Other Bookmarks"),
    ("mobile______", 4, "Mobile Bookmarks"),
];

struct Node {
    id: String,
    parent: Option<usize>,
    index: usize,
    title: String,
    url: Option<String>,
    date_added: i64,
    date_modified: i64,
    /// The positions of the children of a folder in the tree. A bookmark has none.
    children: Option<Vec<usize>>,
}

// A node as the API gives it, without its children. The node of a removal event has no dates.
fn node_json(
    id: &str,
    title: &str,
    index: usize,
    parent: Option<&str>,
    url: Option<&str>,
    dates: Option<(i64, i64)>,
) -> Value {
    let mut object = json!({ "id": id, "title": title, "index": index });
    if let Some((added, _)) = dates {
        object["dateAdded"] = json!(added);
    }
    if let Some(parent) = parent {
        object["parentId"] = json!(parent);
    }
    if let Some(url) = url {
        object["type"] = json!("bookmark");
        object["url"] = json!(url);
    } else {
        object["type"] = json!("folder");
        if let Some((_, modified)) = dates {
            object["dateGroupModified"] = json!(modified);
        }
    }
    object
}

// A single item returned by the UI after editing it, or included in a bookmark event.
fn edited_node(item: &Value, with_dates: bool) -> Option<Value> {
    let text = |key: &str| item.get(key).and_then(Value::as_str);
    let time = |key: &str| item.get(key).and_then(Value::as_i64).unwrap_or_default();
    Some(node_json(
        text("id")?,
        text("title").unwrap_or_default(),
        item.get("index")?.as_u64()? as usize,
        Some(text("parentId").unwrap_or(TOOLBAR_ID)),
        text("url"),
        with_dates.then(|| (time("dateAdded"), time("lastModified"))),
    ))
}

/// The events for one edit reported by the UI. Items at the top level belong to the toolbar folder.
/// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks#events
pub fn events(change_json: &str, mut emit: impl FnMut(&str, String)) {
    if change_json.len() > MAX_ANSWER_LENGTH {
        return;
    }
    let Ok(change @ Value::Object(_)) = serde_json::from_str(change_json) else {
        return;
    };
    let text = |key: &str| change.get(key).and_then(Value::as_str);
    let Some(id) = text("id") else { return };
    let kind = text("kind");
    if kind == Some("changed") {
        // Firefox reports changes to the title and URL separately, including when both changed in one edit.
        for key in ["title", "url"] {
            if let Some(value) = text(key) {
                emit("bookmarks.onChanged", json!([id, { (key): value }]).to_string());
            }
        }
        return;
    }
    let Some(index) = change.get("index").and_then(Value::as_u64) else {
        return;
    };
    let parent = text("parentId").unwrap_or(TOOLBAR_ID);
    let location = || json!({ "parentId": parent, "index": index });
    match kind {
        Some("created") => {
            if let Some(item) = edited_node(&change, true) {
                emit("bookmarks.onCreated", json!([id, item]).to_string());
            }
        }
        Some("removed") => {
            let mut info = location();
            info["node"] = edited_node(&change, false).unwrap_or_default();
            emit("bookmarks.onRemoved", json!([id, info]).to_string());
        }
        Some("moved") => {
            let Some(old_index) = change.get("oldIndex").and_then(Value::as_u64) else {
                return;
            };
            let mut info = location();
            info["oldParentId"] = json!(text("oldParentId").unwrap_or(TOOLBAR_ID));
            info["oldIndex"] = json!(old_index);
            emit("bookmarks.onMoved", json!([id, info]).to_string());
        }
        _ => {}
    }
}

/// The bookmarks of the browser, as a tree of nodes in the order of a walk, the root first.
struct Tree {
    nodes: Vec<Node>,
}

impl Tree {
    /// Reads the bookmarks that the UI gives as a JSON array of items, see BookmarkStore::serialize_items().
    fn read(items_json: &str) -> Result<Tree, String> {
        let unreadable = || "The bookmarks cannot be read".to_owned();
        if items_json.len() > MAX_TREE_JSON_LENGTH {
            return Err(unreadable());
        }
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(items_json) else {
            return Err(unreadable());
        };
        let mut tree = Tree { nodes: Vec::new() };
        tree.add_folder(ROOT_ID, None, 0, "", (0, 0));
        let mut toolbar = None;
        for (id, index, title) in STANDARD_FOLDERS {
            let folder = tree.add_folder(id, Some(0), index, title, (0, 0));
            if id == TOOLBAR_ID {
                toolbar = Some(folder);
            }
        }
        tree.add_items(toolbar.ok_or_else(unreadable)?, &items)
            .ok_or_else(unreadable)?;
        Ok(tree)
    }

    fn add_folder(&mut self, id: &str, parent: Option<usize>, index: usize, title: &str, dates: (i64, i64)) -> usize {
        self.add(Node {
            id: id.to_owned(),
            parent,
            index,
            title: title.to_owned(),
            url: None,
            date_added: dates.0,
            date_modified: dates.1,
            children: Some(Vec::new()),
        })
    }

    fn add(&mut self, node: Node) -> usize {
        let position = self.nodes.len();
        if let Some(parent) = node.parent
            && let Some(children) = &mut self.nodes[parent].children
        {
            children.push(position);
        }
        self.nodes.push(node);
        position
    }

    /// Adds the items to the folder, or gives none if they are not bookmarks and folders, or too many.
    fn add_items(&mut self, folder: usize, items: &[Value]) -> Option<()> {
        for (index, item) in items.iter().enumerate() {
            if self.nodes.len() >= MAX_NODES {
                return None;
            }
            let id = item.get("id")?.as_str()?;
            let title = item.get("title").and_then(Value::as_str).unwrap_or_default();
            let added = item.get("dateAdded").and_then(Value::as_i64).unwrap_or_default();
            let modified = item.get("lastModified").and_then(Value::as_i64).unwrap_or_default();
            match item.get("type")?.as_str()? {
                "folder" => {
                    let position = self.add_folder(id, Some(folder), index, title, (added, modified));
                    self.add_items(position, item.get("children")?.as_array()?)?;
                }
                "bookmark" => {
                    self.add(Node {
                        id: id.to_owned(),
                        parent: Some(folder),
                        index,
                        title: title.to_owned(),
                        url: Some(item.get("url")?.as_str()?.to_owned()),
                        date_added: added,
                        date_modified: modified,
                        children: None,
                    });
                }
                _ => return None,
            }
        }
        Some(())
    }

    fn find(&self, id: &str) -> Result<usize, String> {
        self.nodes
            .iter()
            .position(|node| node.id == id)
            .ok_or_else(|| NOT_FOUND.to_owned())
    }

    /// The BookmarkTreeNode of the node, with its children if `with_children` and it is a folder.
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/BookmarkTreeNode
    fn json(&self, position: usize, with_children: bool) -> Value {
        let node = &self.nodes[position];
        let mut object = node_json(
            &node.id,
            &node.title,
            node.index,
            node.parent.map(|parent| self.nodes[parent].id.as_str()),
            node.url.as_deref(),
            Some((node.date_added, node.date_modified)),
        );
        if with_children && let Some(children) = &node.children {
            object["children"] = Value::Array(children.iter().map(|&child| self.json(child, true)).collect());
        }
        object
    }

    /// Adds the most bytes of JSON of the node, with its children if `with_children`, to `length`. Stops once `length`
    /// passes the limit, as many copies of one ID would scan a long title once per copy.
    fn add_json_length(&self, position: usize, with_children: bool, length: &mut usize) {
        let node = &self.nodes[position];
        let parent_id = node.parent.map_or(0, |parent| json_length(&self.nodes[parent].id));
        *length = length.saturating_add(NODE_OVERHEAD + json_length(&node.id) + parent_id);
        for string in [Some(node.title.as_str()), node.url.as_deref()].into_iter().flatten() {
            if *length > MAX_ANSWER_LENGTH {
                return;
            }
            *length = length.saturating_add(json_length(string));
        }
        if with_children {
            for &child in node.children.iter().flatten() {
                if *length > MAX_ANSWER_LENGTH {
                    return;
                }
                self.add_json_length(child, true, length);
            }
        }
    }

    /// The JSON array of the nodes, with their children if `with_children`, or an error if it would be too long.
    fn answer(&self, positions: &[usize], with_children: bool) -> Result<Value, String> {
        let mut length = 0;
        for &position in positions {
            self.add_json_length(position, with_children, &mut length);
            if length > MAX_ANSWER_LENGTH {
                return Err("The bookmarks are too many to answer with".to_owned());
            }
        }
        Ok(Value::Array(
            positions
                .iter()
                .map(|&position| self.json(position, with_children))
                .collect(),
        ))
    }
}

fn id_argument(arguments: &[Value]) -> Result<&str, String> {
    match arguments {
        [Value::String(id)] => Ok(id),
        _ => Err("The ID is not a string".to_owned()),
    }
}

fn ids_of(arguments: &[Value]) -> Result<Vec<&str>, String> {
    match arguments {
        [Value::String(id)] => Ok(vec![id]),
        [Value::Array(ids)] if ids.is_empty() => Err("At least one bookmark ID is required".to_owned()),
        [Value::Array(ids)] if ids.len() <= MAX_IDS => ids
            .iter()
            .map(|id| id.as_str().ok_or_else(|| "An ID is not a string".to_owned()))
            .collect(),
        _ => Err("The IDs are not a string or an array of strings".to_owned()),
    }
}

fn count_of(arguments: &[Value]) -> Result<usize, String> {
    match arguments {
        [Value::Number(count)] => match count.as_u64() {
            Some(count) if count >= 1 => Ok(count.min(MAX_NODES as u64) as usize),
            _ => Err("numberOfItems must be an integer of at least 1".to_owned()),
        },
        _ => Err("numberOfItems must be an integer of at least 1".to_owned()),
    }
}

/// What bookmarks.search() looks for: bookmarks whose URL or title contain each word of the query, in any case, and
/// bookmarks and folders with exactly the URL and the title.
struct Search {
    words: Vec<String>,
    url: Option<String>,
    title: Option<String>,
}

fn text_of(value: Option<&Value>, name: &str) -> Result<Option<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= MAX_QUERY_LENGTH => Ok(Some(text.clone())),
        Some(Value::String(_)) => Err(format!("The {name} is longer than {MAX_QUERY_LENGTH} characters")),
        Some(_) => Err(format!("The {name} is not a string")),
    }
}

fn search_of(arguments: &[Value]) -> Result<Search, String> {
    let (query, url, title) = match arguments {
        [query @ Value::String(_)] => (text_of(Some(query), "query")?, None, None),
        [Value::Object(object)] => {
            expect_properties(object, &["query", "url", "title"])?;
            (
                text_of(object.get("query"), "query")?,
                text_of(object.get("url"), "URL")?,
                text_of(object.get("title"), "title")?,
            )
        }
        _ => return Err("Query must be an object or a string".to_owned()),
    };
    let url = match url {
        Some(url) if url.is_empty() => return Err("The URL is empty".to_owned()),
        Some(url) => Some(
            parse_url(&url)
                .ok_or_else(|| format!("Invalid URL: {url}"))?
                .serialize(ExcludeFragment::No)
                .to_owned(),
        ),
        None => None,
    };
    let words = query
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    Ok(Search {
        words,
        url,
        title: title.filter(|title| !title.is_empty()),
    })
}

impl Search {
    fn matches(&self, node: &Node) -> bool {
        // NB: As in the other browser, a folder is found by its title.
        if !self.words.is_empty() {
            let url = node.url.as_deref().unwrap_or_default().to_lowercase();
            let title = node.title.to_lowercase();
            if !self.words.iter().all(|word| url.contains(word) || title.contains(word)) {
                return false;
            }
        }
        self.url.as_ref().is_none_or(|url| node.url.as_ref() == Some(url))
            && self.title.as_ref().is_none_or(|title| &node.title == title)
    }
}

fn destination(details: &Map<String, Value>) -> Result<(Option<&str>, Option<u32>), String> {
    let index = match details.get("index") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("Invalid bookmark index")?,
        ),
    };
    let parent = match optional_string(details, "parentId")? {
        // The store uses the top level for the toolbar. An omitted parent leaves the choice to the operation.
        Some(TOOLBAR_ID) => Some(""),
        Some("") => return Err(NOT_FOUND.to_owned()),
        Some(id) if id == ROOT_ID || STANDARD_FOLDERS.iter().any(|folder| folder.0 == id) => {
            return Err("Cannot write to this bookmark folder".to_owned());
        }
        other => other,
    };
    Ok((parent, index))
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/create
fn create(arguments: &[Value]) -> Result<Value, String> {
    let [Value::Object(details)] = arguments else {
        return Err("bookmarks.create() takes a bookmark object".to_owned());
    };
    expect_properties(details, &["title", "url", "type", "parentId", "index"])?;
    let (parent, index) = destination(details)?;
    let title = optional_string(details, "title")?.unwrap_or_default();
    let url = optional_string(details, "url")?;
    let url = match optional_string(details, "type")? {
        Some("folder") => None,
        Some("bookmark") if url.is_none() => return Err("A bookmark needs a URL".to_owned()),
        Some("bookmark") | None => url,
        _ => return Err("Unsupported bookmark type".to_owned()),
    };
    Ok(json!({ "operation": "create", "parentId": parent, "index": index, "title": title, "url": url }))
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/update
fn update(arguments: &[Value]) -> Result<Value, String> {
    let [Value::String(id), Value::Object(changes)] = arguments else {
        return Err("bookmarks.update() takes an ID and a changes object".to_owned());
    };
    expect_properties(changes, &["title", "url"])?;
    let title = optional_string(changes, "title")?;
    let url = optional_string(changes, "url")?;
    if title.is_none() && url.is_none() {
        return Err("Expected a title or a URL".to_owned());
    }
    Ok(json!({ "operation": "update", "id": id, "title": title, "url": url }))
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/move
fn move_bookmark(arguments: &[Value]) -> Result<Value, String> {
    let [Value::String(id), Value::Object(details)] = arguments else {
        return Err("bookmarks.move() takes an ID and a destination".to_owned());
    };
    expect_properties(details, &["parentId", "index"])?;
    let (parent, index) = destination(details)?;
    Ok(json!({ "operation": "move", "id": id, "parentId": parent, "index": index }))
}

/// Checks a call before asking the UI for the bookmark tree. For a write, returns the edit to send instead.
pub fn request(function: &str, arguments: &[Value]) -> Result<Option<Value>, String> {
    match function {
        "create" => return create(arguments).map(Some),
        "update" => return update(arguments).map(Some),
        "move" => return move_bookmark(arguments).map(Some),
        "remove" | "removeTree" => {
            let id = id_argument(arguments)?;
            return Ok(Some(json!({ "operation": function, "id": id })));
        }
        "getTree" => Ok(()),
        "getSubTree" | "getChildren" => id_argument(arguments).map(|_| ()),
        "get" => ids_of(arguments).map(|_| ()),
        "search" => search_of(arguments).map(|_| ()),
        "getRecent" => count_of(arguments).map(|_| ()),
        _ => Err(format!("bookmarks.{function}() is not supported")),
    }?;
    Ok(None)
}

fn edit_result(function: &str, json: &str) -> Result<Value, String> {
    let item: Value = serde_json::from_str(json).map_err(|_| "Could not read the edited bookmark")?;
    if let Some(error) = item.get("error").and_then(Value::as_str) {
        return Err(error.to_owned());
    }
    if matches!(function, "remove" | "removeTree") && item.as_object().is_some_and(Map::is_empty) {
        return Ok(Value::Null);
    }
    edited_node(&item, true).ok_or_else(|| "Could not read the edited bookmark".to_owned())
}

/// Runs the function of the bookmarks API with its arguments on the bookmarks that the UI gave, see Tree::read().
pub fn handle(function: &str, arguments: &[Value], items_json: &str) -> Result<Value, String> {
    if request(function, arguments)?.is_some() {
        return edit_result(function, items_json);
    }
    let tree = Tree::read(items_json)?;
    match function {
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/getTree
        "getTree" => tree.answer(&[0], true),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/getSubTree
        "getSubTree" => tree.answer(&[tree.find(id_argument(arguments)?)?], true),
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/getChildren
        "getChildren" => {
            let position = tree.find(id_argument(arguments)?)?;
            let children = tree.nodes[position].children.as_deref().unwrap_or_default();
            tree.answer(children, false)
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/get
        "get" => {
            let positions = ids_of(arguments)?
                .into_iter()
                .map(|id| tree.find(id))
                .collect::<Result<Vec<_>, _>>()?;
            tree.answer(&positions, false)
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/search
        // NB: The root is never found.
        "search" => {
            let search = search_of(arguments)?;
            let mut found: Vec<usize> = (1..tree.nodes.len())
                .filter(|&position| search.matches(&tree.nodes[position]))
                .collect();
            // Search results are in creation order, even after a bookmark has moved.
            found.sort_by_key(|&position| tree.nodes[position].date_added);
            tree.answer(&found, false)
        }
        // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/bookmarks/getRecent
        "getRecent" => {
            let mut bookmarks: Vec<usize> = (0..tree.nodes.len())
                .filter(|&position| tree.nodes[position].url.is_some())
                .collect();
            bookmarks.sort_by_key(|&position| std::cmp::Reverse(tree.nodes[position].date_added));
            bookmarks.truncate(count_of(arguments)?);
            tree.answer(&bookmarks, false)
        }
        _ => Err(format!("bookmarks.{function}() is not supported")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> String {
        json!([
            { "id": "a", "type": "bookmark", "url": "https://a.example/", "title": "Alpha Page", "dateAdded": 10 },
            { "id": "f", "type": "folder", "title": "Folder", "dateAdded": 20, "lastModified": 40, "children": [
                { "id": "b", "type": "bookmark", "url": "https://b.example/path", "dateAdded": 30 },
            ] },
        ])
        .to_string()
    }

    fn run(function: &str, arguments: Value) -> Result<Value, String> {
        handle(function, arguments.as_array().unwrap(), &items())
    }

    fn ids(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn tree_has_the_standard_folders() {
        let tree = run("getTree", json!([])).unwrap();
        let root = &tree[0];
        assert_eq!(root["id"], ROOT_ID);
        assert!(root.get("parentId").is_none());
        assert_eq!(
            ids(&root["children"]),
            ["menu________", TOOLBAR_ID, "unfiled_____", "mobile______"]
        );
        let toolbar = &root["children"][1];
        assert_eq!(toolbar["index"], 1);
        assert_eq!(ids(&toolbar["children"]), ["a", "f"]);
        let folder = &toolbar["children"][1];
        assert_eq!(folder["type"], "folder");
        assert_eq!(folder["dateGroupModified"], 40);
        assert_eq!(folder["parentId"], TOOLBAR_ID);
        let bookmark = &folder["children"][0];
        assert_eq!(bookmark["url"], "https://b.example/path");
        assert_eq!(bookmark["title"], "");
        assert_eq!(bookmark["index"], 0);
        assert!(bookmark.get("children").is_none());
    }

    #[test]
    fn functions_find_nodes_by_id() {
        assert_eq!(ids(&run("getSubTree", json!(["f"])).unwrap()), ["f"]);
        assert_eq!(ids(&run("getChildren", json!(["f"])).unwrap()), ["b"]);
        assert!(ids(&run("getChildren", json!(["a"])).unwrap()).is_empty());
        assert!(
            run("getChildren", json!([TOOLBAR_ID])).unwrap()[1]
                .get("children")
                .is_none()
        );
        assert_eq!(ids(&run("get", json!([["b", "a"]])).unwrap()), ["b", "a"]);
        assert_eq!(run("get", json!(["missing"])), Err(NOT_FOUND.to_owned()));
        assert_eq!(run("getSubTree", json!(["missing"])), Err(NOT_FOUND.to_owned()));
        assert!(run("getSubTree", json!([1])).is_err());
    }

    #[test]
    fn search_and_recent() {
        assert_eq!(ids(&run("search", json!(["alpha"])).unwrap()), ["a"]);
        assert_eq!(ids(&run("search", json!(["EXAMPLE path"])).unwrap()), ["b"]);
        assert_eq!(ids(&run("search", json!([{ "title": "Folder" }])).unwrap()), ["f"]);
        assert_eq!(
            ids(&run("search", json!([{ "url": "https://a.example" }])).unwrap()),
            ["a"]
        );
        assert!(run("search", json!([{ "url": "not a URL" }])).is_err());
        assert!(run("search", json!([7])).is_err());
        assert!(run("search", json!(["x".repeat(MAX_QUERY_LENGTH + 1)])).is_err());
        assert_eq!(ids(&run("getRecent", json!([1])).unwrap()), ["b"]);
        assert_eq!(ids(&run("getRecent", json!([5])).unwrap()), ["b", "a"]);
        assert!(run("getRecent", json!([0])).is_err());
    }

    #[test]
    fn bad_or_huge_bookmarks_are_not_read() {
        assert!(handle("getTree", &[], "{}").is_err());
        assert!(handle("getTree", &[], r#"[{"id":"x","type":"separator"}]"#).is_err());
        let item = r#"{"id":"x","type":"folder","children":[]}"#;
        let mut many = format!("[{}]", vec![item; MAX_BOOKMARK_ITEMS].join(","));
        assert_eq!(Tree::read(&many).unwrap().nodes.len(), MAX_NODES);
        many.pop();
        many.push(',');
        many.push_str(item);
        many.push(']');
        assert!(Tree::read(&many).is_err());
        let mut deep = json!([]);
        for _ in 0..200 {
            deep = json!([{ "id": "d", "type": "folder", "children": deep }]);
        }
        assert!(handle("getTree", &[], &deep.to_string()).is_err());
        assert!(request("create", &[]).is_err());
    }

    #[test]
    fn answers_are_bounded_before_they_are_built() {
        let long =
            json!([{ "id": "l", "type": "bookmark", "url": "https://a.example/", "title": "t".repeat(1024 * 1024) }])
                .to_string();
        let ids = |count: usize| json!([vec!["l"; count]]);
        assert_eq!(
            handle("get", ids(15).as_array().unwrap(), &long)
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            15
        );
        assert!(handle("get", ids(17).as_array().unwrap(), &long).is_err());
        assert!(handle("get", ids(MAX_IDS + 1).as_array().unwrap(), &items()).is_err());
        let escaped = json!([{ "id": "e", "type": "bookmark", "url": "https://a.example/", "title": "\u{1}".repeat(3 * 1024 * 1024) }])
            .to_string();
        assert!(handle("getTree", &[], &escaped).is_err());

        let parent_id = "\"".repeat(128 * 1024);
        let children: Vec<Value> = (0..30)
            .map(|index| json!({ "id": index.to_string(), "type": "bookmark", "url": "https://a.example/", "title": "" }))
            .collect();
        let quoted = json!([{ "id": parent_id, "type": "folder", "title": "", "children": children }]).to_string();
        assert!(handle("getChildren", &[json!(parent_id)], &quoted).is_err());
    }
}
