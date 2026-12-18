/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The localized messages of a WebExtension, from the `_locales/<locale>/messages.json` files of its directory.
//!
//! https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Internationalization

use std::collections::HashMap;

use serde_json::Value;

use super::manifest::strip_line_comments;

/// The most bytes that a message may take once its placeholders are replaced. A placeholder can name content that is
/// longer than itself, so expanding them could otherwise take any amount of memory.
pub const MAX_MESSAGE_LENGTH: usize = 1024 * 1024;
/// The most bytes that the messages of one catalog may take together, once their placeholders are replaced.
pub const MAX_CATALOG_LENGTH: usize = 16 * 1024 * 1024;
/// The most bytes that a string of the manifest may take once its messages are put in.
pub const MAX_LOCALIZED_LENGTH: usize = 1024 * 1024;
/// What the name of a message follows in a text that localize() replaces it in, as in "__MSG_name__".
pub const MESSAGE_PREFIX: &str = "__MSG_";

/// The messages of one locale, by name in lowercase, as names are matched without regard to case. A message's named
/// placeholders are already replaced by their content, which leaves only its `$1` to `$9` substitutions and `$$`.
#[derive(Debug, Default)]
pub struct MessageCatalog {
    messages: HashMap<String, String>,
    /// The messages that have a "$", as they are with no substitutions. A manifest or a style sheet can name a message
    /// any number of times, and gets each from here.
    without_substitutions: HashMap<String, String>,
}

impl MessageCatalog {
    /// Parses the text of a messages.json file, which may start with a byte order mark and have "//" comments, as a
    /// manifest.json may. Names that start with "@@" are the browser's, so messages with such names are dropped.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = strip_line_comments(text.strip_prefix('\u{feff}').unwrap_or(text));
        let value: Value = serde_json::from_str(&text).map_err(|error| format!("Invalid JSON: {error}"))?;
        let Value::Object(entries) = value else {
            return Err("The messages are not a JSON object".to_owned());
        };

        let mut messages = HashMap::new();
        let mut without_substitutions = HashMap::new();
        let mut catalog_length = 0usize;
        for (name, entry) in entries {
            if name.starts_with("@@") {
                continue;
            }
            let Some(text) = entry.get("message").and_then(Value::as_str) else {
                return Err(format!("Message \"{name}\" has no \"message\" string"));
            };

            let mut placeholders = HashMap::new();
            if let Some(Value::Object(entries)) = entry.get("placeholders") {
                for (placeholder_name, placeholder) in entries {
                    let content = match placeholder.get("content") {
                        Some(Value::String(content)) => content.clone(),
                        _ => String::new(),
                    };
                    placeholders.insert(placeholder_name.to_lowercase(), content);
                }
            }

            let Some(message) = replace_placeholders(text, &placeholders) else {
                return Err(format!("Message \"{name}\" is longer than {MAX_MESSAGE_LENGTH} bytes"));
            };
            catalog_length += message.len();
            if catalog_length > MAX_CATALOG_LENGTH {
                return Err(format!("The messages are longer than {MAX_CATALOG_LENGTH} bytes"));
            }
            let name = name.to_lowercase();
            if message.contains('$')
                && let Some(text) = replace_substitutions(&message, &[])
            {
                without_substitutions.insert(name.clone(), text);
            }
            messages.insert(name, message);
        }
        Ok(Self {
            messages,
            without_substitutions,
        })
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.messages.get(name).map(String::as_str)
    }
}

fn is_placeholder_name_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '@' || character == '_'
}

// Replaces each "$name$" of a message by the content of its placeholder with that name, or by nothing if it has none.
// Nothing if the message would be longer than MAX_MESSAGE_LENGTH.
fn replace_placeholders(text: &str, placeholders: &HashMap<String, String>) -> Option<String> {
    let mut result = String::with_capacity(text.len().min(MAX_MESSAGE_LENGTH));
    let mut rest = text;
    let push = |result: &mut String, text: &str| {
        if result.len() + text.len() > MAX_MESSAGE_LENGTH {
            return None;
        }
        result.push_str(text);
        Some(())
    };
    while let Some(start) = rest.find('$') {
        push(&mut result, &rest[..start])?;
        let after_dollar = &rest[start + 1..];
        let name_length = after_dollar
            .find(|character| !is_placeholder_name_character(character))
            .unwrap_or(after_dollar.len());
        if name_length > 0 && after_dollar[name_length..].starts_with('$') {
            let name = after_dollar[..name_length].to_lowercase();
            if let Some(content) = placeholders.get(&name) {
                push(&mut result, content)?;
            }
            rest = &after_dollar[name_length + 1..];
        } else {
            push(&mut result, "$")?;
            rest = after_dollar;
        }
    }
    push(&mut result, rest)?;
    Some(result)
}

// Replaces "$1" and on by the substitution with that number, or by nothing if there is none, and drops the first "$" of
// each run of them. Nothing if the result would be longer than MAX_LOCALIZED_LENGTH.
fn replace_substitutions(text: &str, substitutions: &[String]) -> Option<String> {
    let mut result = String::with_capacity(text.len().min(MAX_LOCALIZED_LENGTH));
    let push = |result: &mut String, text: &str| {
        if result.len() + text.len() > MAX_LOCALIZED_LENGTH {
            return None;
        }
        result.push_str(text);
        Some(())
    };
    let mut rest = text;
    while let Some(start) = rest.find('$') {
        push(&mut result, &rest[..start])?;
        let after_dollar = &rest[start + 1..];
        let digits = after_dollar
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(after_dollar.len());
        if digits > 0 && !after_dollar.starts_with('0') {
            let index = after_dollar[..digits].parse::<usize>().unwrap_or(usize::MAX);
            if let Some(substitution) = substitutions.get(index - 1) {
                push(&mut result, substitution)?;
            }
            rest = &after_dollar[digits..];
            continue;
        }
        let dollars = after_dollar
            .find(|character| character != '$')
            .unwrap_or(after_dollar.len());
        if dollars > 0 {
            push(&mut result, &after_dollar[..dollars])?;
            rest = &after_dollar[dollars..];
        } else {
            push(&mut result, "$")?;
            rest = after_dollar;
        }
    }
    push(&mut result, rest)?;
    Some(result)
}

// Languages that are written from right to left, for the bidi messages.
const RIGHT_TO_LEFT_LANGUAGES: &[&str] = &["ar", "ckb", "fa", "he", "ps", "ur", "yi"];

/// The messages of an extension in the locales it is shown in, best first.
#[derive(Debug, Default)]
pub struct LocalizedMessages {
    catalogs: Vec<(String, MessageCatalog)>,
    ui_locale: String,
    extension_uuid: String,
}

impl LocalizedMessages {
    pub fn new(catalogs: Vec<(String, MessageCatalog)>, ui_locale: &str, extension_uuid: &str) -> Self {
        Self {
            catalogs,
            ui_locale: ui_locale.to_owned(),
            extension_uuid: extension_uuid.to_owned(),
        }
    }

    /// The locale that the user sees the browser in, such as "en-US".
    pub fn ui_locale(&self) -> &str {
        &self.ui_locale
    }

    /// Every message, by name in lowercase, from the best locale that has it, with the predefined messages. The
    /// named placeholders are replaced, and the "$1" substitutions are left for whoever gets the message.
    pub fn bootstrap_catalog(&self) -> serde_json::Map<String, Value> {
        let mut catalog = serde_json::Map::new();
        for (_, locale_catalog) in &self.catalogs {
            for (name, text) in &locale_catalog.messages {
                if !catalog.contains_key(name) {
                    catalog.insert(name.clone(), Value::String(text.clone()));
                }
            }
        }
        for name in [
            "@@extension_id",
            "@@ui_locale",
            "@@bidi_dir",
            "@@bidi_reversed_dir",
            "@@bidi_start_edge",
            "@@bidi_end_edge",
        ] {
            if let Some(message) = self.predefined_message(name) {
                catalog.insert(name.to_owned(), Value::String(message));
            }
        }
        catalog
    }

    /// The locales whose messages there are, best first.
    pub fn locales(&self) -> impl Iterator<Item = &str> {
        self.catalogs.iter().map(|(locale, _)| locale.as_str())
    }

    /// The message with the name in the best locale that has it, with its substitutions made. Names are matched
    /// without regard to case. Nothing if the message would be longer than MAX_LOCALIZED_LENGTH.
    pub fn get_message(&self, name: &str, substitutions: &[String]) -> Option<String> {
        let name = name.to_lowercase();
        let message = self
            .catalogs
            .iter()
            .find_map(|(_, catalog)| Some((catalog, catalog.get(&name)?)));
        if let Some((catalog, text)) = message {
            if !text.contains('$') {
                return Some(text.to_owned());
            }
            if substitutions.is_empty() {
                return catalog.without_substitutions.get(&name).cloned();
            }
            return replace_substitutions(text, substitutions);
        }
        self.predefined_message(&name)
    }

    fn predefined_message(&self, name: &str) -> Option<String> {
        let language = self.ui_locale.split(['-', '_']).next().unwrap_or("");
        let is_right_to_left = RIGHT_TO_LEFT_LANGUAGES.contains(&language);
        let message = match name {
            "@@extension_id" => self.extension_uuid.as_str(),
            "@@ui_locale" => return Some(self.ui_locale.replace('-', "_")),
            "@@bidi_dir" if is_right_to_left => "rtl",
            "@@bidi_dir" => "ltr",
            "@@bidi_reversed_dir" if is_right_to_left => "ltr",
            "@@bidi_reversed_dir" => "rtl",
            "@@bidi_start_edge" if is_right_to_left => "right",
            "@@bidi_start_edge" => "left",
            "@@bidi_end_edge" if is_right_to_left => "left",
            "@@bidi_end_edge" => "right",
            _ => return None,
        };
        Some(message.to_owned())
    }

    /// Replaces each "__MSG_name__" of the text by the message with that name, and keeps one with no such message.
    /// Nothing if the text would be longer than MAX_LOCALIZED_LENGTH.
    pub fn localize(&self, text: &str) -> Option<String> {
        self.localize_within(text, MAX_LOCALIZED_LENGTH)
    }

    /// As localize() does, for a text that may be as long as the length.
    pub fn localize_within(&self, text: &str, max_length: usize) -> Option<String> {
        const PREFIX: &str = MESSAGE_PREFIX;
        const SUFFIX: &str = "__";

        let mut result = String::with_capacity(text.len().min(max_length));
        let push = |result: &mut String, text: &str| {
            if result.len() + text.len() > max_length {
                return None;
            }
            result.push_str(text);
            Some(())
        };
        let mut rest = text;
        while let Some(start) = rest.find(PREFIX) {
            push(&mut result, &rest[..start])?;
            let after_prefix = &rest[start + PREFIX.len()..];
            // The name is the shortest run of name characters that the suffix follows.
            let name_end = after_prefix.char_indices().find_map(|(index, character)| {
                if index > 0 && after_prefix[index..].starts_with(SUFFIX) {
                    return Some(Some(index));
                }
                (!is_placeholder_name_character(character)).then_some(None)
            });
            match name_end.flatten() {
                Some(name_end) => {
                    let name = &after_prefix[..name_end];
                    match self.get_message(name, &[]) {
                        Some(message) => push(&mut result, &message)?,
                        None => push(
                            &mut result,
                            &rest[start..start + PREFIX.len() + name_end + SUFFIX.len()],
                        )?,
                    }
                    rest = &after_prefix[name_end + SUFFIX.len()..];
                }
                None => {
                    push(&mut result, PREFIX)?;
                    rest = after_prefix;
                }
            }
        }
        push(&mut result, rest)?;
        Some(result)
    }
}

/// The locales to look for messages in, best first: the user's locale, then its less specific forms, then the default
/// locale of the extension. Locales are written with "-" between their parts.
pub fn locale_fallback_chain(ui_locale: &str, default_locale: &str) -> Vec<String> {
    let mut chain = Vec::new();
    let ui_locale = ui_locale.replace('_', "-");
    let mut parts: Vec<&str> = ui_locale.split('-').filter(|part| !part.is_empty()).collect();
    while !parts.is_empty() {
        chain.push(parts.join("-"));
        parts.pop();
    }
    let default_locale = default_locale.replace('_', "-");
    if !chain.iter().any(|locale| locale.eq_ignore_ascii_case(&default_locale)) {
        chain.push(default_locale);
    }
    chain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages(json: &str) -> LocalizedMessages {
        LocalizedMessages::new(
            vec![("en".to_owned(), MessageCatalog::parse(json).unwrap())],
            "en-US",
            "uuid",
        )
    }

    #[test]
    fn messages_are_found_without_regard_to_case() {
        let messages = messages(r#"{ "extName": { "message": "Blocker", "description": "The name" } }"#);
        assert_eq!(messages.get_message("extname", &[]).as_deref(), Some("Blocker"));
        assert_eq!(messages.get_message("EXTNAME", &[]).as_deref(), Some("Blocker"));
        assert_eq!(messages.get_message("other", &[]), None);
    }

    #[test]
    fn placeholders_and_substitutions_are_replaced() {
        let messages = messages(
            r#"{
                "greeting": {
                    "message": "Hello, $Who$! You have $COUNT$ new $$ and $1.",
                    "placeholders": {
                        "who": { "content": "$1", "example": "Ann" },
                        "count": { "content": "$2" }
                    }
                },
                "missing": { "message": "[$nothing$] [$3] [$] [$$$]" }
            }"#,
        );
        let substitutions = ["Ann".to_owned(), "5".to_owned()];
        assert_eq!(
            messages.get_message("greeting", &substitutions).as_deref(),
            Some("Hello, Ann! You have 5 new $ and Ann.")
        );
        assert_eq!(
            messages.get_message("missing", &substitutions).as_deref(),
            Some("[] [] [$] [$$]")
        );
    }

    #[test]
    fn better_locales_come_first() {
        let messages = LocalizedMessages::new(
            vec![
                (
                    "de-AT".to_owned(),
                    MessageCatalog::parse(r#"{ "a": { "message": "a de-AT" } }"#).unwrap(),
                ),
                (
                    "de".to_owned(),
                    MessageCatalog::parse(r#"{ "a": { "message": "a de" }, "b": { "message": "b de" } }"#).unwrap(),
                ),
                (
                    "en".to_owned(),
                    MessageCatalog::parse(r#"{ "b": { "message": "b en" }, "c": { "message": "c en" } }"#).unwrap(),
                ),
            ],
            "de-AT",
            "uuid",
        );
        assert_eq!(messages.get_message("a", &[]).as_deref(), Some("a de-AT"));
        assert_eq!(messages.get_message("b", &[]).as_deref(), Some("b de"));
        assert_eq!(messages.get_message("c", &[]).as_deref(), Some("c en"));
        assert_eq!(messages.get_message("@@ui_locale", &[]).as_deref(), Some("de_AT"));
        assert_eq!(messages.get_message("@@bidi_dir", &[]).as_deref(), Some("ltr"));
        assert_eq!(messages.get_message("@@extension_id", &[]).as_deref(), Some("uuid"));
        let sorani = LocalizedMessages::new(Vec::new(), "ckb-IQ", "uuid");
        assert_eq!(sorani.get_message("@@bidi_dir", &[]).as_deref(), Some("rtl"));
    }

    #[test]
    fn manifest_strings_are_localized() {
        let messages = messages(r#"{ "name": { "message": "Blocker" }, "desc": { "message": "Blocks $$ ads" } }"#);
        assert_eq!(messages.localize("__MSG_name__").as_deref(), Some("Blocker"));
        assert_eq!(
            messages.localize("x __MSG_NAME__ y __MSG_desc__").as_deref(),
            Some("x Blocker y Blocks $ ads")
        );
        assert_eq!(messages.localize("__MSG_unknown__").as_deref(), Some("__MSG_unknown__"));
        assert_eq!(
            messages.localize("__MSG_ __MSG___ __MSG_name").as_deref(),
            Some("__MSG_ __MSG___ __MSG_name")
        );
        assert_eq!(messages.localize("__MSG_@@bidi_dir__").as_deref(), Some("ltr"));
    }

    #[test]
    fn expansion_is_bounded() {
        // A placeholder that names a long content, many times over.
        let content = "x".repeat(1024);
        let references = "$p$".repeat(MAX_MESSAGE_LENGTH / 1024 + 1);
        let catalog = format!(
            r#"{{ "a": {{ "message": "{references}", "placeholders": {{ "p": {{ "content": "{content}" }} }} }} }}"#
        );
        assert!(MessageCatalog::parse(&catalog).is_err());

        // Messages that are each short enough, but too long together.
        let message = "y".repeat(MAX_MESSAGE_LENGTH / 2);
        let entries: Vec<String> = (0..MAX_CATALOG_LENGTH / message.len() + 1)
            .map(|index| format!(r#""m{index}": {{ "message": "{message}" }}"#))
            .collect();
        assert!(MessageCatalog::parse(&format!("{{ {} }}", entries.join(", "))).is_err());

        // A manifest string that names a long message many times over.
        let messages = messages(&format!(r#"{{ "long": {{ "message": "{}" }} }}"#, "z".repeat(1024)));
        assert!(
            messages
                .localize(&"__MSG_long__".repeat(MAX_LOCALIZED_LENGTH / 1024 + 1))
                .is_none()
        );
        assert!(
            messages
                .localize(&"__MSG_long__".repeat(MAX_LOCALIZED_LENGTH / 1024))
                .is_some()
        );
    }

    #[test]
    fn substitutions_are_bounded() {
        let messages = messages(&format!(r#"{{ "many": {{ "message": "{}" }} }}"#, "$1 ".repeat(1024)));
        let substitution = "x".repeat(MAX_LOCALIZED_LENGTH / 1024 - 1);
        assert_eq!(
            messages
                .get_message("many", &[substitution.clone()])
                .map(|message| message.len()),
            Some(MAX_LOCALIZED_LENGTH)
        );
        assert_eq!(messages.get_message("many", &[format!("{substitution}x")]), None);
    }

    #[test]
    fn catalogs_cannot_shadow_the_predefined_messages() {
        let messages = messages(
            r#"{ "@@extension_id": { "message": "fake" }, "@@UI_locale": { "message": "fake" }, "a": { "message": "a" } }"#,
        );
        assert_eq!(messages.get_message("@@extension_id", &[]).as_deref(), Some("uuid"));
        assert_eq!(messages.get_message("@@ui_locale", &[]).as_deref(), Some("en_US"));
        assert_eq!(messages.localize("__MSG_@@extension_id__").as_deref(), Some("uuid"));
        assert_eq!(messages.get_message("a", &[]).as_deref(), Some("a"));
    }

    #[test]
    fn catalogs_may_have_a_byte_order_mark_and_comments() {
        let catalog =
            MessageCatalog::parse("\u{feff}{\n  // The name.\n  \"name\": { \"message\": \"a // b\" }\n}").unwrap();
        assert_eq!(catalog.get("name"), Some("a // b"));
    }

    #[test]
    fn invalid_catalogs_are_errors() {
        assert!(MessageCatalog::parse("[]").is_err());
        assert!(MessageCatalog::parse(r#"{ "a": { "description": "no message" } }"#).is_err());
        assert!(MessageCatalog::parse(r#"{ "a": "#).is_err());
    }

    #[test]
    fn the_fallback_chain_ends_with_the_default_locale() {
        assert_eq!(locale_fallback_chain("en-US", "en"), ["en-US", "en"]);
        assert_eq!(locale_fallback_chain("pt_BR", "en"), ["pt-BR", "pt", "en"]);
        assert_eq!(locale_fallback_chain("", "fr"), ["fr"]);
    }
}
