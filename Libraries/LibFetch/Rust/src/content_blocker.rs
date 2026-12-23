/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use adblock::request::Request;
use adblock::request::RequestError;
use adblock::resources::MimeType;
use adblock::resources::Resource;
use adblock::resources::ResourceType;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::ffi::c_void;

#[repr(C)]
#[derive(Default)]
pub struct ContentBlockerString {
    data: *mut u8,
    length: usize,
}

pub struct ContentBlockerEngine {
    engine: adblock::engine::Engine,
    generic_selector_list_rules: GenericSelectorListRules,
    text_filters: Vec<String>,
    has_cosmetic_rules: bool,
}

// The rules are compiled once, and every process that uses them maps the result and reads it in place. The compiled
// rules are:
//   - 1 byte: whether there are cosmetic rules
//   - 3 bytes: zero
//   - 4 bytes: the length of the selector lists, little endian
//   - the generic selector lists, a blank line, then the text filter step lists, one per line
//   - zero bytes up to a multiple of 8 bytes
//   - the serialized engine
const COMPILED_RULES_HEADER_LENGTH: usize = 8;

// The engine reads its rule data in place only where the serialized engine is aligned to 8 bytes. Otherwise it makes its
// own copy.
const SERIALIZED_ENGINE_ALIGNMENT: usize = 8;

/// Where the serialized engine begins in the compiled rules, or none where that is past any possible end.
fn serialized_engine_offset(selector_lists_length: usize) -> Option<usize> {
    COMPILED_RULES_HEADER_LENGTH
        .checked_add(selector_lists_length)?
        .checked_next_multiple_of(SERIALIZED_ENGINE_ALIGNMENT)
}

/// The compiled rules, which stay alive in C++ until this is dropped.
struct CompiledRules {
    data: *const u8,
    length: usize,
    serialized_engine_offset: usize,
    context: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
}

// SAFETY: Nothing changes the compiled rules, and C++ lets any thread release them.
unsafe impl Send for CompiledRules {}
unsafe impl Sync for CompiledRules {}

impl CompiledRules {
    fn bytes(&self) -> &[u8] {
        // SAFETY: The caller of `rust_content_blocker_create` promises that these bytes stay valid until `release`.
        unsafe { ak::slice_from_raw_parts(self.data, self.length) }
    }
}

impl AsRef<[u8]> for CompiledRules {
    /// The serialized engine.
    fn as_ref(&self) -> &[u8] {
        &self.bytes()[self.serialized_engine_offset..]
    }
}

impl Drop for CompiledRules {
    fn drop(&mut self) {
        // SAFETY: The caller of `rust_content_blocker_create` promises that `release` takes `context`.
        unsafe { (self.release)(self.context) };
    }
}

#[derive(Default)]
struct GenericSelectorListRules {
    always_needed: HashSet<String>,
    by_class: HashMap<String, Vec<String>>,
    by_id: HashMap<String, Vec<String>>,
}

enum SelectorKey {
    Class(String),
    Id(String),
}

/// The bytes as a string, or none where they are not UTF-8.
fn as_str(bytes: ak::Span<'_, u8>) -> Option<&str> {
    std::str::from_utf8(bytes.as_slice()).ok()
}

fn string_to_ffi(string: String) -> ContentBlockerString {
    bytes_to_ffi(string.into_bytes())
}

fn bytes_to_ffi(bytes: Vec<u8>) -> ContentBlockerString {
    if bytes.is_empty() {
        return ContentBlockerString {
            data: std::ptr::null_mut(),
            length: 0,
        };
    }

    let bytes = Box::leak(bytes.into_boxed_slice());
    let data = bytes.as_mut_ptr();
    let length = bytes.len();

    ContentBlockerString { data, length }
}

fn line_looks_like_supported_cosmetic_rule(line: &str) -> bool {
    let line = line.trim_ascii();
    if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
        return false;
    }

    let Some(sharp_index) = line.find('#') else {
        return false;
    };
    let Some(between_sharps_length) = line[sharp_index + 1..].find('#') else {
        return false;
    };

    let mut between_sharps = &line[sharp_index + 1..sharp_index + 1 + between_sharps_length];
    if let Some(rest) = between_sharps.strip_prefix('@') {
        if sharp_index == 0 {
            return false;
        }
        between_sharps = rest;
    }
    if let Some(rest) = between_sharps.strip_prefix('?') {
        between_sharps = rest;
    }

    between_sharps.is_empty()
}

fn selector_syntax(selector: &str) -> impl Iterator<Item = (usize, char)> {
    let mut characters = selector.char_indices();
    let mut in_attribute = false;
    std::iter::from_fn(move || {
        while let Some((index, ch)) = characters.next() {
            match ch {
                '\\' => {
                    characters.next();
                }
                '"' | '\'' => {
                    while let Some((_, c)) = characters.next() {
                        if c == '\\' {
                            characters.next();
                        } else if c == ch {
                            break;
                        }
                    }
                }
                '/' if characters.as_str().starts_with('*') => {
                    characters.next();
                    while let Some((_, c)) = characters.next() {
                        if c == '*' && characters.as_str().starts_with('/') {
                            characters.next();
                            break;
                        }
                    }
                }
                '[' => in_attribute = true,
                ']' => in_attribute = false,
                _ if !in_attribute => return Some((index, ch)),
                _ => {}
            }
        }
        None
    })
}

fn for_each_selector_list_item(selector: &str, mut callback: impl FnMut(&str)) {
    let mut start = 0;
    let mut parenthesis_depth: u32 = 0;
    for (index, character) in selector_syntax(selector) {
        match character {
            '(' => parenthesis_depth += 1,
            ')' => parenthesis_depth = parenthesis_depth.saturating_sub(1),
            ',' if parenthesis_depth == 0 => {
                callback(&selector[start..index]);
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }

    callback(&selector[start..]);
}

fn selector_key_from_start(selector: &str) -> Option<SelectorKey> {
    let selector = selector.trim_start();
    let marker = selector.chars().next()?;
    if marker != '.' && marker != '#' {
        return None;
    }

    let mut end = marker.len_utf8();
    for (offset, character) in selector[end..].char_indices() {
        if character == '\\' {
            return None;
        }
        if !character.is_alphanumeric() && character != '_' && character != '-' {
            break;
        }
        end = marker.len_utf8() + offset + character.len_utf8();
    }

    if end == marker.len_utf8() {
        return None;
    }

    let key = selector[marker.len_utf8()..end].to_string();
    match marker {
        '.' => Some(SelectorKey::Class(key)),
        '#' => Some(SelectorKey::Id(key)),
        _ => None,
    }
}

impl GenericSelectorListRules {
    fn from_rules(rules: &str) -> Self {
        let mut selector_list_rules = Self::default();

        for line in rules.lines() {
            let trimmed_line = line.trim();
            if trimmed_line.is_empty() || trimmed_line.starts_with('!') || trimmed_line.starts_with('[') {
                continue;
            }

            let Ok(filter) = adblock::filters::cosmetic::CosmeticFilter::parse(
                trimmed_line,
                false,
                adblock::resources::PermissionMask::default(),
            ) else {
                continue;
            };

            let generic_filter = if filter.has_hostname_constraint() {
                filter.hidden_generic_rule()
            } else {
                Some(filter)
            };

            let Some(generic_filter) = generic_filter else {
                continue;
            };
            let Some(selector) = generic_filter.plain_css_selector() else {
                continue;
            };
            selector_list_rules.add_selector(selector);
        }

        selector_list_rules
    }

    fn from_selector_lists(selector_lists: &str) -> Self {
        let mut selector_list_rules = Self::default();
        for selector in selector_lists.lines() {
            selector_list_rules.add_selector(selector);
        }
        selector_list_rules
    }

    fn selector_lists(&self) -> BTreeSet<&str> {
        self.always_needed
            .iter()
            .chain(self.by_class.values().flatten())
            .chain(self.by_id.values().flatten())
            .map(String::as_str)
            .collect()
    }

    fn add_selector(&mut self, selector: &str) {
        let mut selector_list_item_count = 0;
        let mut has_unkeyable_item = false;
        let mut class_keys = HashSet::new();
        let mut id_keys = HashSet::new();
        for_each_selector_list_item(selector, |selector_list_item| {
            selector_list_item_count += 1;

            match selector_key_from_start(selector_list_item) {
                Some(SelectorKey::Class(class)) => {
                    class_keys.insert(class);
                }
                Some(SelectorKey::Id(id)) => {
                    id_keys.insert(id);
                }
                None => has_unkeyable_item = true,
            }
        });

        if selector_list_item_count < 2 {
            return;
        }

        let selector = selector.to_string();
        if has_unkeyable_item {
            self.always_needed.insert(selector);
            return;
        }

        for class in class_keys {
            self.by_class.entry(class).or_default().push(selector.clone());
        }
        for id in id_keys {
            self.by_id.entry(id).or_default().push(selector.clone());
        }
    }

    fn hidden_selectors(
        &self,
        classes: impl IntoIterator<Item = impl AsRef<str>>,
        ids: impl IntoIterator<Item = impl AsRef<str>>,
        exceptions: &HashSet<String>,
    ) -> Vec<String> {
        let mut selectors: Vec<_> = self
            .always_needed
            .iter()
            .filter(|selector| !exceptions.contains(*selector))
            .cloned()
            .collect();

        for class in classes {
            if let Some(class_selectors) = self.by_class.get(class.as_ref()) {
                selectors.extend(
                    class_selectors
                        .iter()
                        .filter(|selector| !exceptions.contains(*selector))
                        .cloned(),
                );
            }
        }

        for id in ids {
            if let Some(id_selectors) = self.by_id.get(id.as_ref()) {
                selectors.extend(
                    id_selectors
                        .iter()
                        .filter(|selector| !exceptions.contains(*selector))
                        .cloned(),
                );
            }
        }

        selectors
    }

    fn has_hidden_selectors_for_class_or_id(
        &self,
        classes: impl IntoIterator<Item = impl AsRef<str>>,
        ids: impl IntoIterator<Item = impl AsRef<str>>,
        exceptions: &HashSet<String>,
    ) -> bool {
        for class in classes {
            if let Some(class_selectors) = self.by_class.get(class.as_ref())
                && class_selectors.iter().any(|selector| !exceptions.contains(selector))
            {
                return true;
            }
        }

        for id in ids {
            if let Some(id_selectors) = self.by_id.get(id.as_ref())
                && id_selectors.iter().any(|selector| !exceptions.contains(selector))
            {
                return true;
            }
        }

        false
    }
}

const HAS_TEXT: &str = ":has-text(";
/// Tells an index into the serialized step lists from the text of a rule that isn't indexed.
const TEXT_FILTER_INDEX: &str = "ladybird-text-filter-";

fn has_text_operator(selector: &str) -> bool {
    selector_syntax(selector).any(|(index, ch)| ch == ':' && selector[index..].starts_with(HAS_TEXT))
}

fn text_argument_end(input: &str) -> Option<usize> {
    if let Some(pattern) = input.strip_prefix('/') {
        let mut in_class = false;
        let mut chars = pattern.char_indices();
        while let Some((_, ch)) = chars.next() {
            match ch {
                '\\' => {
                    chars.next();
                }
                '[' => in_class = true,
                ']' => in_class = false,
                '/' if !in_class => {
                    let rest = chars.as_str().trim_start_matches(|ch: char| ch.is_ascii_alphabetic());
                    if rest.starts_with(')') {
                        return Some(input.len() - rest.len());
                    }
                    break;
                }
                _ => {}
            }
        }
    }
    let mut chars = input.char_indices();
    let quote = input.chars().next().filter(|ch| matches!(ch, '"' | '\''));
    let mut depth = 1;
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' {
            chars.next();
        } else if let Some(quote) = quote {
            if index != 0 && ch == quote && chars.as_str().starts_with(')') {
                return Some(index + 1);
            }
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
        }
    }
    None
}

fn matching_parenthesis(input: &str) -> Option<usize> {
    let mut depth = 1;
    let mut rest = input;
    loop {
        let (index, ch) = selector_syntax(rest).find(|(_, ch)| matches!(ch, ':' | '(' | ')'))?;
        rest = &rest[index..];
        if let Some(after) = rest.strip_prefix(HAS_TEXT) {
            rest = &after[text_argument_end(after)? + 1..];
            continue;
        }
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(input.len() - rest.len());
            }
        }
        rest = &rest[1..];
    }
}

fn ends_with_combinator(css: &str) -> bool {
    let Some(css) = css.strip_suffix(' ') else {
        return false;
    };
    // The space can also end a hexadecimal escape, as in ".\31 ".
    let before_digits = css.trim_end_matches(|ch: char| ch.is_ascii_hexdigit());
    let digits = css.len() - before_digits.len();
    let backslashes = before_digits.len() - before_digits.trim_end_matches('\\').len();
    !(1..=6).contains(&digits) || backslashes.is_multiple_of(2)
}

// CSS serialization can lose escapes in a nested regular expression. Give the parser an indexed text operator
// for each nested test and let it split the CSS, combinators and text operators into steps as usual.
fn text_filter_steps(selector: &str, depth: usize) -> Option<serde_json::Value> {
    use adblock::filters::cosmetic::{CosmeticFilter, CosmeticFilterOperator};
    use serde_json::json;

    if depth > 16 {
        return None;
    }
    let mut rule = String::from("example.test#?#");
    let mut tests = Vec::new();
    let mut rest = selector;
    while let Some((index, _)) = selector_syntax(rest).find(|&(_, ch)| ch == ':') {
        rule.push_str(&rest[..index]);
        rest = &rest[index..];
        let Some(name) = [":has(", ":not(", HAS_TEXT]
            .into_iter()
            .find(|name| rest.starts_with(name))
        else {
            rule.push(':');
            rest = &rest[1..];
            continue;
        };
        let after = &rest[name.len()..];
        let end = if name == HAS_TEXT {
            text_argument_end(after)?
        } else {
            matching_parenthesis(after)?
        };
        let argument = &after[..end];
        let step = match name {
            HAS_TEXT => json!(["text", argument]),
            _ if has_text_operator(argument) => {
                let inner = argument.trim();
                let inner = if inner.starts_with(['>', '+', '~']) {
                    format!(":scope {inner}")
                } else {
                    inner.to_owned()
                };
                json!([&name[1..name.len() - 1], text_filter_steps(&inner, depth + 1)?])
            }
            _ => {
                rule.push_str(&rest[..name.len() + end + 1]);
                rest = &after[end + 1..];
                continue;
            }
        };
        rule.push_str(&format!(":has-text({})", tests.len()));
        tests.push(step);
        rest = &after[end + 1..];
    }
    rule.push_str(rest);
    let filter = CosmeticFilter::parse(&rule, false, Default::default()).ok()?;
    if filter.action.is_some() || tests.is_empty() {
        return None;
    }
    let mut steps = Vec::new();
    let mut seen = 0;
    for operator in filter.selector {
        match operator {
            CosmeticFilterOperator::CssSelector(mut css) => {
                // A combinator immediately before a text test has an implicit universal selector.
                if ends_with_combinator(&css) {
                    css.push('*');
                }
                steps.push(json!(["css", css]));
            }
            CosmeticFilterOperator::HasText(index) if index.parse::<usize>().ok() == Some(seen) => {
                steps.push(tests.get_mut(seen)?.take());
                seen += 1;
            }
            _ => return None,
        }
    }
    (seen == tests.len()).then(|| serde_json::Value::Array(steps))
}

// The engine applies the domain constraints and exceptions to an index into the serialized step lists.
fn index_text_filters(rules: &str, side_table: &mut String) -> String {
    let mut indexed = String::with_capacity(rules.len());
    let mut indices = HashMap::new();
    for line in rules.lines() {
        let text_rule =
            line.contains(HAS_TEXT) && line_looks_like_supported_cosmetic_rule(line) && has_text_operator(line);
        if text_rule {
            let Some((index, _)) = line.match_indices('#').nth(1) else {
                continue;
            };
            let (domains, selector) = line.split_at(index + 1);
            let Some(steps) = text_filter_steps(selector.trim(), 0) else {
                continue;
            };
            let next = indices.len();
            let index = indices.entry(steps.to_string()).or_insert_with_key(|steps| {
                side_table.push_str(steps);
                side_table.push('\n');
                next
            });
            indexed.push_str(domains);
            indexed.push_str(&format!(":has-text({TEXT_FILTER_INDEX}{index})"));
        } else {
            indexed.push_str(line);
        }
        indexed.push('\n');
    }
    indexed
}

fn cosmetic_css_for_url(
    engine: &ContentBlockerEngine,
    url: &str,
    classes: &[&str],
    ids: &[&str],
    text_filters: Option<&mut ContentBlockerString>,
) -> String {
    let resources = engine.engine.url_cosmetic_resources(url);
    let mut selectors = resources.hide_selectors;

    if !resources.generichide {
        selectors.extend(engine.engine.hidden_class_id_selectors(
            classes.iter().copied(),
            ids.iter().copied(),
            &resources.exceptions,
        ));
        selectors.extend(engine.generic_selector_list_rules.hidden_selectors(
            classes.iter().copied(),
            ids.iter().copied(),
            &resources.exceptions,
        ));
    }

    let mut selector_styles: Vec<_> = selectors
        .into_iter()
        .map(|selector| (selector, "display: none !important".to_string()))
        .collect();

    let mut rules = String::new();
    for action in resources.procedural_actions {
        let Ok(filter) = serde_json::from_str::<adblock::cosmetic_filter_cache::ProceduralOrActionFilter>(&action)
        else {
            continue;
        };
        if let Some((selector, style)) = filter.as_css() {
            selector_styles.push((selector, style));
        } else if text_filters.is_some()
            && filter.action.is_none()
            && let [adblock::filters::cosmetic::CosmeticFilterOperator::HasText(index)] = &filter.selector[..]
            && let Some(index) = index.strip_prefix(TEXT_FILTER_INDEX)
            && let Ok(index) = index.parse::<usize>()
            && let Some(steps) = engine.text_filters.get(index)
        {
            rules.push_str(steps);
            rules.push('\n');
        }
    }
    if let Some(out) = text_filters {
        *out = string_to_ffi(rules);
    }

    selector_styles.sort_unstable();
    selector_styles.dedup();

    let mut css = String::new();
    for (selector, style) in selector_styles {
        css.push_str(&selector);
        css.push_str(" { ");
        css.push_str(&style);
        if !style.trim_end().ends_with(';') {
            css.push(';');
        }
        css.push_str(" }\n");
    }
    css
}

fn has_generic_cosmetic_selectors_for_url(
    engine: &ContentBlockerEngine,
    url: &str,
    classes: &[&str],
    ids: &[&str],
) -> bool {
    let resources = engine.engine.url_cosmetic_resources(url);
    if resources.generichide {
        return false;
    }

    !engine
        .engine
        .hidden_class_id_selectors(classes.iter().copied(), ids.iter().copied(), &resources.exceptions)
        .is_empty()
        || engine.generic_selector_list_rules.has_hidden_selectors_for_class_or_id(
            classes.iter().copied(),
            ids.iter().copied(),
            &resources.exceptions,
        )
}

fn redirect_resources() -> [Resource; 6] {
    fn resource(name: &str, aliases: &[&str], mime: MimeType, content: &str) -> Resource {
        Resource {
            name: name.to_owned(),
            aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
            kind: ResourceType::Mime(mime),
            content: content.to_owned(),
            dependencies: Vec::new(),
            permission: Default::default(),
        }
    }

    const TRANSPARENT_GIF: &str = "R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==";
    [
        resource(
            "noop.js",
            &["noopjs", "abp-resource:blank-js"],
            MimeType::ApplicationJavascript,
            "",
        ),
        resource("noop.txt", &["nooptext"], MimeType::TextPlain, ""),
        resource("noop.html", &["noopframe"], MimeType::TextHtml, ""),
        resource("noop.css", &[], MimeType::TextCss, ""),
        resource("empty", &[], MimeType::TextPlain, ""),
        resource("1x1.gif", &["1x1-transparent.gif"], MimeType::ImageGif, TRANSPARENT_GIF),
    ]
}

/// The compiled form of `rules`, which C++ frees with `rust_content_blocker_free_string`. Empty where the rules are not
/// UTF-8.
#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_compile(rules: ak::Span<'_, u8>) -> ContentBlockerString {
    abort_on_panic(|| {
        let Some(rules) = as_str(rules) else {
            return ContentBlockerString::default();
        };

        let mut text_filters = String::new();
        let indexed = index_text_filters(rules, &mut text_filters);
        let generic_selector_list_rules = GenericSelectorListRules::from_rules(&indexed);
        let mut selector_lists = String::new();
        for selector in generic_selector_list_rules.selector_lists() {
            selector_lists.push_str(selector);
            selector_lists.push('\n');
        }
        if !text_filters.is_empty() {
            selector_lists.push('\n');
            selector_lists.push_str(&text_filters);
        }
        let Ok(selector_lists_length) = u32::try_from(selector_lists.len()) else {
            return ContentBlockerString::default();
        };
        let Some(serialized_engine_offset) = serialized_engine_offset(selector_lists.len()) else {
            return ContentBlockerString::default();
        };

        let mut filter_set = adblock::lists::FilterSet::new(false);
        filter_set.add_filter_list(indexed, adblock::lists::ParseOptions::default());
        let serialized_engine = adblock::engine::Engine::new_with_filter_set(filter_set).serialize();

        let mut compiled_rules = Vec::with_capacity(serialized_engine_offset + serialized_engine.len());
        let has_cosmetic_rules = rules.split('\n').any(line_looks_like_supported_cosmetic_rule);
        compiled_rules.extend_from_slice(&[u8::from(has_cosmetic_rules), 0, 0, 0]);
        compiled_rules.extend_from_slice(&selector_lists_length.to_le_bytes());
        compiled_rules.extend_from_slice(selector_lists.as_bytes());
        compiled_rules.resize(serialized_engine_offset, 0);
        compiled_rules.extend_from_slice(&serialized_engine);
        bytes_to_ffi(compiled_rules)
    })
}

/// An engine that reads the compiled rules in place, which C++ frees with `rust_content_blocker_free`, or null where the
/// compiled rules are not valid. Calls `release` with `context` when it no longer reads the compiled rules, which is
/// before it returns where it returns null.
///
/// # Safety
/// - `data` must be valid for reads of `length` bytes, and aligned to 8 bytes
/// - those bytes must not change, and must stay valid until `release` is called with `context`
/// - any thread must be able to call `release`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_content_blocker_create(
    data: *const u8,
    length: usize,
    context: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
) -> *mut ContentBlockerEngine {
    abort_on_panic(|| {
        let mut compiled_rules = CompiledRules {
            data,
            length,
            serialized_engine_offset: 0,
            context,
            release,
        };
        assert!(data.addr().is_multiple_of(SERIALIZED_ENGINE_ALIGNMENT));

        let bytes = compiled_rules.bytes();
        let Some((header, rest)) = bytes.split_at_checked(COMPILED_RULES_HEADER_LENGTH) else {
            return std::ptr::null_mut();
        };
        let has_cosmetic_rules = header[0] != 0;
        let selector_lists_length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let Some(selector_lists) = rest
            .get(..selector_lists_length)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            return std::ptr::null_mut();
        };
        let (selector_lists, text_filters) = selector_lists
            .split_once("\n\n")
            .or_else(|| selector_lists.strip_prefix('\n').map(|text| ("", text)))
            .unwrap_or((selector_lists, ""));
        let generic_selector_list_rules = GenericSelectorListRules::from_selector_lists(selector_lists);
        let text_filters = text_filters.lines().map(str::to_owned).collect();
        let Some(serialized_engine_offset) = serialized_engine_offset(selector_lists_length) else {
            return std::ptr::null_mut();
        };
        if serialized_engine_offset > length {
            return std::ptr::null_mut();
        }
        compiled_rules.serialized_engine_offset = serialized_engine_offset;

        let mut engine = adblock::engine::Engine::default();
        // SAFETY: The caller promises that the compiled rules do not change while the engine reads them.
        if unsafe { engine.deserialize_from_owner(compiled_rules) }.is_err() {
            return std::ptr::null_mut();
        }
        engine.use_resources(redirect_resources());
        Box::into_raw(Box::new(ContentBlockerEngine {
            engine,
            generic_selector_list_rules,
            text_filters,
            has_cosmetic_rules,
        }))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_has_cosmetic_rules(engine: Option<&ContentBlockerEngine>) -> bool {
    abort_on_panic(|| engine.is_some_and(|engine| engine.has_cosmetic_rules))
}

/// # Safety
/// - `engine` must be null or a valid pointer returned by `rust_content_blocker_create`
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_content_blocker_free(engine: *mut ContentBlockerEngine) {
    abort_on_panic(|| {
        if !engine.is_null() {
            drop(unsafe { Box::from_raw(engine) });
        }
    });
}

#[repr(C)]
#[derive(Default)]
pub struct ContentBlockerResult {
    blocked: bool,
    rewritten_url: ContentBlockerString,
    redirect: ContentBlockerString,
}

fn network_request(
    url: ak::Span<'_, u8>,
    source_url: ak::Span<'_, u8>,
    request_type: ak::Span<'_, u8>,
    method: ak::Span<'_, u8>,
) -> Option<Request> {
    let (url, request_type, method) = (as_str(url)?, as_str(request_type)?, as_str(method)?);
    match Request::new(url, as_str(source_url)?, request_type, method) {
        // A document without a host, such as one with a data: URL, is third-party to every request it makes.
        Err(RequestError::SourceHostnameParseError) => Request::new(url, "", request_type, method).ok(),
        request => request.ok(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_csp_directives(
    engine: Option<&ContentBlockerEngine>,
    url: ak::Span<'_, u8>,
    source_url: ak::Span<'_, u8>,
    request_type: ak::Span<'_, u8>,
    method: ak::Span<'_, u8>,
) -> ContentBlockerString {
    abort_on_panic(|| {
        let Some(engine) = engine else {
            return ContentBlockerString::default();
        };
        let Some(request) = network_request(url, source_url, request_type, method) else {
            return ContentBlockerString::default();
        };
        string_to_ffi(engine.engine.get_csp_directives(&request).unwrap_or_default())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_check(
    engine: Option<&ContentBlockerEngine>,
    url: ak::Span<'_, u8>,
    source_url: ak::Span<'_, u8>,
    request_type: ak::Span<'_, u8>,
    method: ak::Span<'_, u8>,
) -> ContentBlockerResult {
    abort_on_panic(|| {
        let Some(engine) = engine else {
            return ContentBlockerResult::default();
        };
        let Some(request) = network_request(url, source_url, request_type, method) else {
            return ContentBlockerResult::default();
        };

        let result = engine.engine.check_network_request(&request);
        if result.should_block() {
            ContentBlockerResult {
                blocked: true,
                redirect: string_to_ffi(result.redirect.unwrap_or_default()),
                ..Default::default()
            }
        } else {
            ContentBlockerResult {
                rewritten_url: string_to_ffi(result.rewritten_url.unwrap_or_default()),
                ..Default::default()
            }
        }
    })
}

/// C++ frees the returned string with `rust_content_blocker_free_string`.
#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_cosmetic_css(
    engine: Option<&ContentBlockerEngine>,
    url: ak::Span<'_, u8>,
    classes: ak::Span<'_, u8>,
    ids: ak::Span<'_, u8>,
    text_filters: Option<&mut ContentBlockerString>,
) -> ContentBlockerString {
    abort_on_panic(|| {
        let Some(engine) = engine else {
            return string_to_ffi(String::new());
        };
        let Some(url) = as_str(url) else {
            return string_to_ffi(String::new());
        };
        let Some(classes) = as_str(classes) else {
            return string_to_ffi(String::new());
        };
        let Some(ids) = as_str(ids) else {
            return string_to_ffi(String::new());
        };

        let classes: Vec<_> = classes.lines().collect();
        let ids: Vec<_> = ids.lines().collect();
        string_to_ffi(cosmetic_css_for_url(engine, url, &classes, &ids, text_filters))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_has_generic_cosmetic_selectors(
    engine: Option<&ContentBlockerEngine>,
    url: ak::Span<'_, u8>,
    classes: ak::Span<'_, u8>,
    ids: ak::Span<'_, u8>,
) -> bool {
    abort_on_panic(|| {
        let Some(engine) = engine else {
            return false;
        };
        let Some(url) = as_str(url) else {
            return false;
        };
        let Some(classes) = as_str(classes) else {
            return false;
        };
        let Some(ids) = as_str(ids) else {
            return false;
        };

        let classes: Vec<_> = classes.lines().collect();
        let ids: Vec<_> = ids.lines().collect();
        has_generic_cosmetic_selectors_for_url(engine, url, &classes, &ids)
    })
}

/// # Safety
/// - `data` and `length` must match a string returned by the content blocker
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_content_blocker_free_string(data: *mut u8, length: usize) {
    abort_on_panic(|| {
        if !data.is_null() {
            drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, length)) });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::redirect_resources;
    use adblock::engine::Engine;
    use adblock::lists::FilterSet;
    use adblock::request::Request;

    #[test]
    fn redirect_resource_names_and_mime_types() {
        for (name, mime) in [
            ("noopjs", "application/javascript"),
            ("noopframe", "text/html"),
            ("nooptext", "text/plain"),
            ("empty", "text/plain"),
            ("noop.css", "text/css"),
            ("1x1-transparent.gif", "image/gif"),
        ] {
            let mut filters = FilterSet::new(false);
            filters.add_filter_list(format!("||example.com^$xhr,redirect={name}"), Default::default());
            let mut engine = Engine::new_with_filter_set(filters);
            engine.use_resources(redirect_resources());
            let request =
                Request::new("https://example.com/", "https://example.com/", "xmlhttprequest", "GET").unwrap();
            let result = engine.check_network_request(&request);
            assert!(result.should_block());
            let data = result.redirect.unwrap();
            let body = data.strip_prefix(&format!("data:{mime};base64,")).unwrap();
            assert_eq!(body.is_empty(), mime != "image/gif");
        }
    }
}
