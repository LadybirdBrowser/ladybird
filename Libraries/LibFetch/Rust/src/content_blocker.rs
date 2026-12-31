/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::rust_panic::abort_on_panic;
use adblock::cosmetic_filter_cache::ProceduralOrActionFilter;
use adblock::filters::cosmetic::CosmeticFilterAction;
use adblock::filters::cosmetic::CosmeticFilterOperator;
use adblock::lists::FilterSet;
use adblock::lists::ParseOptions;
use adblock::lists::ParsedLine;
use adblock::lists::parse_filter;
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
    has_cosmetic_rules: bool,
}

// The rules are compiled once, and every process that uses them maps the result and reads it in place. The compiled
// rules are:
//   - 1 byte: whether there are cosmetic rules
//   - 3 bytes: zero
//   - 4 bytes: the length of the selector lists, little endian
//   - the selector lists of the generic rules, one per line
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

fn quote_text_arguments(line: &str, output: &mut String) -> Option<()> {
    const OPERATOR: &[u8] = b":has-text(";
    let mut candidates = line.as_bytes().windows(OPERATOR.len());
    if !candidates.any(|name| name.eq_ignore_ascii_case(OPERATOR)) || !line_looks_like_supported_cosmetic_rule(line) {
        output.push_str(line);
        return Some(());
    }
    const CSS_WHITESPACE: [char; 5] = [' ', '\t', '\r', '\n', '\x0c'];
    let line = line.trim_matches(CSS_WHITESPACE);
    let (_, suffix) = line.split_once('#')?;
    let (_, selector) = suffix.split_once('#')?;
    let mut rest = selector.trim_matches(CSS_WHITESPACE);
    if rest.starts_with("+js(") {
        output.push_str(line);
        return Some(());
    }
    let rule_start = output.len();
    let mut quoted = false;
    output.push_str(&line[..line.len() - selector.len()]);
    // The filter parser trims Unicode whitespace, including characters that belong to CSS identifiers.
    if let Some(ch) = rest.chars().next().filter(|ch| ch.is_whitespace()) {
        output.push_str(&format!("\\{:x} ", ch as u32));
        rest = &rest[ch.len_utf8()..];
    }
    while let Some((index, _)) = selector_syntax(rest).find(|&(index, _)| {
        let name = rest.as_bytes()[index..].get(..OPERATOR.len());
        name.is_some_and(|name| name.eq_ignore_ascii_case(OPERATOR))
    }) {
        quoted = true;
        let start = index + OPERATOR.len();
        output.push_str(&rest[..start]);
        let argument = &rest[start..];
        let end = text_argument_end(argument)?;
        output.push('"');
        for ch in argument[..end].chars() {
            match ch {
                '"' | '\\' => {
                    output.push('\\');
                    output.push(ch);
                }
                ':' => output.push_str("\\3a "),
                '\x0c' => output.push_str("\\c "),
                _ => output.push(ch),
            }
        }
        output.push('"');
        rest = &argument[end..];
    }
    if let Some(ch) = rest.chars().next_back().filter(|ch| ch.is_whitespace()) {
        let before = &rest[..rest.len() - ch.len_utf8()];
        let is_escaped = (before.len() - before.trim_end_matches('\\').len()) % 2 == 1;
        output.push_str(&before[..before.len() - usize::from(is_escaped)]);
        output.push_str(&format!("\\{:x}", ch as u32));
    } else {
        output.push_str(rest);
    }
    if quoted {
        let filter = adblock::filters::cosmetic::CosmeticFilter::parse(
            &output[rule_start..],
            false,
            adblock::resources::PermissionMask::default(),
        )
        .ok()?;
        if filter.action.is_some() || (filter.hostnames.is_none() && filter.entities.is_none()) {
            return None;
        }
    }
    Some(())
}

fn for_each_selector_list_item(selector: &str, mut callback: impl FnMut(&str)) {
    let mut start = 0;
    let mut parenthesis_depth: u32 = 0;
    let mut bracket_depth: u32 = 0;
    let mut quote = None;
    let mut escaped = false;

    for (index, character) in selector.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }

        if character == '\\' {
            escaped = true;
            continue;
        }

        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            }
            continue;
        }

        match character {
            '"' | '\'' => quote = Some(character),
            '(' => parenthesis_depth += 1,
            ')' => parenthesis_depth = parenthesis_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if parenthesis_depth == 0 && bracket_depth == 0 => {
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

/// Whether `text` leaves no string or bracket open, and has no braces, at-keywords, comments or unquoted URLs outside its
/// strings. So, in a style sheet, it can't end the rule that it's part of, or change what the rules after it mean.
fn is_self_contained(text: &str) -> bool {
    let mut open_brackets = Vec::new();
    let mut quote = None;
    // NB: What follows "url(" isn't tokenized as usual: A quote in it needn't start a string.
    let mut name = String::new();
    let mut name_has_escape = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\\' {
            if characters.next().is_none() {
                return false;
            }
            name_has_escape = true;
            continue;
        }
        if matches!(character, '\n' | '\r' | '\u{c}') {
            return false;
        }
        if quote.is_some() {
            if quote == Some(character) {
                quote = None;
            }
            continue;
        }
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') || !character.is_ascii() {
            name.push(character);
            continue;
        }
        if name_has_escape && matches!(character, ' ' | '\t') {
            // NB: A space can be the end of an escape, rather than of the name.
            continue;
        }
        match character {
            '"' | '\'' => quote = Some(character),
            '(' if name_has_escape || name.eq_ignore_ascii_case("url") => return false,
            '(' => open_brackets.push(')'),
            '[' => open_brackets.push(']'),
            ')' | ']' if open_brackets.pop() != Some(character) => return false,
            '{' | '}' | '@' => return false,
            '/' if characters.peek() == Some(&'*') => return false,
            '<' if characters.peek() == Some(&'!') => return false,
            _ => {}
        }
        name.clear();
        name_has_escape = false;
    }
    quote.is_none() && open_brackets.is_empty()
}

/// Whether a style sheet can have a rule with this selector and style from a filter list. Filter lists can restyle an
/// element, but can't make the page load anything.
fn is_cosmetic_rule_allowed(selector: &str, style: &str) -> bool {
    const LOADING_FUNCTIONS: [&str; 4] = ["url(", "src(", "image(", "image-set("];
    // NB: Escapes could spell the name of any function.
    if style.contains('\\') || !is_self_contained(selector) || !is_self_contained(style) {
        return false;
    }
    // The page's own style can use a custom property in a function that loads what a string names.
    // A value can have semicolons of its own, so a string anywhere in the style counts.
    let sets_custom_property = style.split(';').any(|part| part.trim_start().starts_with("--"));
    if sets_custom_property && style.contains(['"', '\'']) {
        return false;
    }
    let style = style.to_ascii_lowercase();
    !LOADING_FUNCTIONS.iter().any(|function| style.contains(function))
}

fn cosmetic_css_for_url(engine: &ContentBlockerEngine, url: &str, classes: &[&str], ids: &[&str]) -> String {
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

    for action in resources.procedural_actions {
        let Ok(filter) = serde_json::from_str::<ProceduralOrActionFilter>(&action) else {
            continue;
        };
        if let Some((selector, style)) = filter.as_css() {
            selector_styles.push((selector, style));
        }
    }

    selector_styles.retain(|(selector, style)| is_cosmetic_rule_allowed(selector, style));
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

fn removal_resource(name: &str, alias: &str, marker: &str) -> Resource {
    Resource {
        name: format!("{name}.js"),
        aliases: vec![format!("{alias}.js")],
        kind: ResourceType::Template,
        content: ak::base64::encode_to_string(marker.as_bytes(), ak::base64::Alphabet::Standard, false),
        dependencies: Vec::new(),
        permission: Default::default(),
    }
}

fn content_blocker_resources() -> [Resource; 8] {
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
        removal_resource("remove-class", "rc", "function removeClass() {}"),
        removal_resource("remove-attr", "ra", "function removeAttr() {}"),
        resource("noop.txt", &["nooptext"], MimeType::TextPlain, ""),
        resource("noop.html", &["noopframe"], MimeType::TextHtml, ""),
        resource("noop.css", &[], MimeType::TextCss, ""),
        resource("empty", &[], MimeType::TextPlain, ""),
        resource("1x1.gif", &["1x1-transparent.gif"], MimeType::ImageGif, TRANSPARENT_GIF),
    ]
}

/// Whether the rule adds a policy to a page that has the page's violations reported somewhere. Filter lists can restrict
/// what a page does, but can't have reports about it sent.
fn adds_policy_with_reports(line: &str) -> bool {
    // OPTIMIZATION: Few rules add a policy, and parsing every rule twice is expensive.
    if !line.contains("csp") {
        return false;
    }
    let Ok(ParsedLine::Network(filter)) = parse_filter(line, false, ParseOptions::default()) else {
        return false;
    };
    filter.is_csp()
        && filter.modifier_option.is_some_and(|policies| {
            policies
                .split([',', ';'])
                .filter_map(|directive| directive.split_ascii_whitespace().next())
                .any(|name| name.eq_ignore_ascii_case("report-uri") || name.eq_ignore_ascii_case("report-to"))
        })
}

fn allowed_rules(rules: &str) -> String {
    let mut allowed_rules = String::with_capacity(rules.len());
    for line in rules.lines().filter(|line| !adds_policy_with_reports(line)) {
        let start = allowed_rules.len();
        if quote_text_arguments(line, &mut allowed_rules).is_none() {
            allowed_rules.truncate(start);
            continue;
        }
        allowed_rules.push('\n');
    }
    allowed_rules
}

/// The compiled form of `rules`, which C++ frees with `rust_content_blocker_free_string`. Empty where the rules are not
/// UTF-8.
#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_compile(rules: ak::Span<'_, u8>) -> ContentBlockerString {
    abort_on_panic(|| {
        let Some(rules) = as_str(rules) else {
            return ContentBlockerString::default();
        };

        let rules = allowed_rules(rules);
        let generic_selector_list_rules = GenericSelectorListRules::from_rules(&rules);
        let mut selector_lists = String::new();
        for selector in generic_selector_list_rules.selector_lists() {
            selector_lists.push_str(selector);
            selector_lists.push('\n');
        }
        let Ok(selector_lists_length) = u32::try_from(selector_lists.len()) else {
            return ContentBlockerString::default();
        };
        let Some(serialized_engine_offset) = serialized_engine_offset(selector_lists.len()) else {
            return ContentBlockerString::default();
        };

        let has_cosmetic_rules = rules.split('\n').any(line_looks_like_supported_cosmetic_rule);
        let mut filter_set = FilterSet::new(false);
        filter_set.add_filter_list(rules, ParseOptions::default());
        let serialized_engine = adblock::engine::Engine::new_with_filter_set(filter_set).serialize();

        let mut compiled_rules = Vec::with_capacity(serialized_engine_offset + serialized_engine.len());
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
        let generic_selector_list_rules = GenericSelectorListRules::from_selector_lists(selector_lists);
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
        engine.use_resources(content_blocker_resources());
        Box::into_raw(Box::new(ContentBlockerEngine {
            engine,
            generic_selector_list_rules,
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
        string_to_ffi(cosmetic_css_for_url(engine, url, &classes, &ids))
    })
}

// Without these attributes, a frame or a script can do more than the page allowed it to do.
fn is_security_attribute(name: &str) -> bool {
    name.eq_ignore_ascii_case("integrity") || name.eq_ignore_ascii_case("sandbox")
}

/// Those of `names`, which are separated by "|", that a rule may remove from elements, in the same form.
fn removable_names(names: &str, are_attributes: bool) -> String {
    let names: Vec<_> = (names.split('|'))
        .filter(|name| !name.is_empty() && !name.contains([' ', '\t', '\n', '\x0c', '\r']))
        .filter(|name| !(are_attributes && is_security_attribute(name)))
        .collect();
    names.join("|")
}

/// Calls `append` with `context` and each rule that removes classes or attributes at `url`: their names, separated by
/// "|", a selector, whether the names are of attributes, and whether the rule applies only once the document has loaded
/// completely, and to later changes of the document too.
#[unsafe(no_mangle)]
pub extern "C" fn rust_content_blocker_removal_rules(
    engine: Option<&ContentBlockerEngine>,
    url: ak::Span<'_, u8>,
    context: *mut c_void,
    append: extern "C" fn(*mut c_void, ak::Span<'_, u8>, ak::Span<'_, u8>, bool, bool, bool),
) {
    abort_on_panic(|| {
        let (Some(engine), Some(url)) = (engine, as_str(url)) else {
            return;
        };
        let append = |names: &str, selector: &str, attribute, complete, stay| {
            let names = removable_names(names, attribute);
            if !names.is_empty() {
                let (names, selector) = (names.as_bytes(), selector.as_bytes());
                append(
                    context,
                    ak::Span::new(names),
                    ak::Span::new(selector),
                    attribute,
                    complete,
                    stay,
                );
            }
        };
        let mut resources = engine.engine.url_cosmetic_resources(url);
        let mut lines = resources.injected_script.lines().collect::<Vec<_>>();
        lines.sort_unstable();
        for line in lines {
            let Some((marker, arguments)) = line.strip_suffix(')').and_then(|line| line.split_once('(')) else {
                continue;
            };
            let attribute = match marker {
                "removeClass" => false,
                "removeAttr" => true,
                _ => continue,
            };
            let Ok(args) = serde_json::from_str::<Vec<String>>(&format!("[{arguments}]")) else {
                continue;
            };
            let Some(names) = args.first() else {
                continue;
            };
            let selector = args.get(1).map_or("", String::as_str);
            let when = args.get(2).map_or("", String::as_str);
            append(
                names,
                selector,
                attribute,
                when.split_ascii_whitespace().any(|word| word == "complete"),
                when.split_ascii_whitespace().any(|word| word == "stay"),
            );
        }

        let mut actions = resources.procedural_actions.drain().collect::<Vec<_>>();
        actions.sort_unstable();
        for action in actions {
            let Ok(filter) = serde_json::from_str::<ProceduralOrActionFilter>(&action) else {
                continue;
            };
            let [CosmeticFilterOperator::CssSelector(selector)] = &filter.selector[..] else {
                continue;
            };
            let (name, attribute) = match &filter.action {
                Some(CosmeticFilterAction::RemoveClass(name)) => (name, false),
                Some(CosmeticFilterAction::RemoveAttr(name)) => (name, true),
                _ => continue,
            };
            append(name, selector, attribute, false, true);
        }
    });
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
    use super::{adds_policy_with_reports, content_blocker_resources, is_cosmetic_rule_allowed};
    use adblock::engine::Engine;
    use adblock::lists::FilterSet;
    use adblock::request::Request;

    #[test]
    fn cosmetic_rules_stay_within_their_own_rule() {
        for (selector, allowed) in [
            ("#a > .b, c::before", true),
            (r#"a[title="}{ /* ( "]:not([href='"'])"#, true),
            (r"#a\{b", true),
            ("a[href*='@']", true),
            (r"a\@b", true),
            ("a { color: red } b", false),
            (r#"@import "style.css"; a"#, false),
            ("a[style*='url(']:not(.b)", true),
            (r".a\:b:not(.c\(d)", true),
            (r#"a:is(url(b"){} c{}"))"#, false),
            (r#"a:is(URL(b"){} c{}"))"#, false),
            (r#"a:is(u\72 l(b"){} c{}"))"#, false),
            (r#"<!--url(b"){} c{}")"#, false),
            ("a /* b", false),
            ("a:not(.b", false),
            ("a[b]]", false),
            ("a[b)", false),
            (r#"a[b="c]"#, false),
            (r"a\", false),
        ] {
            assert_eq!(is_cosmetic_rule_allowed(selector, "color: red"), allowed, "{selector}");
        }
    }

    #[test]
    fn cosmetic_rules_do_not_set_custom_properties_to_strings() {
        for (style, allowed) in [
            ("--width: 0 !important", true),
            ("content: 'text'", true),
            ("width: var(--width, 0)", true),
            ("--image: 'image.png'", false),
            ("color: red;\t--image: \"image.png\" 1x", false),
            ("color: red; --image: 1x, 'image.png'; width: 0", false),
            ("--image: if(media(print): 1; else: 'image.png')", false),
        ] {
            assert_eq!(is_cosmetic_rule_allowed("a", style), allowed, "{style}");
        }
    }

    #[test]
    fn rules_cannot_add_policies_with_reports() {
        for (rule, adds_reports) in [
            ("||example.com^$csp=script-src 'none'", false),
            ("||example.com^$csp=report-uri https://example.org/", true),
            (
                "||example.com^$csp=script-src 'none'; report-uri https://example.org/",
                true,
            ),
            ("||example.com^$csp=script-src 'none';REPORT-TO group", true),
            ("||example.com^$csp=script-src 'none';\treport-uri\t/reports", true),
            (
                "||example.com^$third-party,csp=img-src 'none'; report-to group,domain=example.net",
                true,
            ),
            ("  ||example.com^$csp=report-uri /reports  ", true),
            ("@@||example.com^$csp=report-uri /reports", true),
            ("||example.com^$csp=script-src report-uri.example.org", false),
            ("||example.com^$csp=script-src 'report-sample'", false),
            ("||example.com/csp/report-uri^", false),
            ("||example.com^$csp", false),
            ("example.com###csp-report-uri", false),
        ] {
            assert_eq!(adds_policy_with_reports(rule), adds_reports, "{rule}");
        }
    }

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
            engine.use_resources(content_blocker_resources());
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
