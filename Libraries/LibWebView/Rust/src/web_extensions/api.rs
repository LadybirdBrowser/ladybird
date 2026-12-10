/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The Hub's side of the APIs that extension pages call through the `browser` and `chrome` objects. The renderer that
//! sends a request may be compromised, so each request is checked here before the Hub acts on it.

use serde_json::{Value, json};

use super::registry::Extension;

/// The longest JSON of the arguments of a request that the Hub reads.
pub const MAX_ARGUMENTS_LENGTH: usize = 64 * 1024 * 1024;

/// What the pages of the extension need from their start, as JSON, from which the renderer builds their API: the
/// extension's ID, the base of its URLs, its manifest, and its messages in the user's locale.
pub fn bootstrap(extension: &Extension, base_url: &str) -> String {
    json!({
        "id": extension.id,
        "baseURL": base_url,
        "manifest": extension.manifest_json,
        "messages": extension.messages.bootstrap_catalog(),
        "uiLanguage": extension.messages.ui_locale(),
    })
    .to_string()
}

/// What the Hub does for a request.
#[derive(Debug, PartialEq)]
pub enum Answer {
    /// The call resolves with the JSON.
    Result(String),
    /// The call rejects with the message.
    Error(String),
    /// The message, as JSON, goes to the other pages of the extension, whose answer the call resolves with.
    SendMessage(String),
}

/// The error of a message that nothing receives.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
pub const NO_RECEIVER_ERROR: &str = "Could not establish connection. Receiving end does not exist.";

/// Runs the function of the namespace that a page of the extension with the ID called, with the arguments, a JSON
/// array.
pub fn handle_request(extension_id: &str, namespace: &str, function: &str, arguments_json: &str) -> Answer {
    let arguments = match parse_json(arguments_json, "The arguments are") {
        Ok(Value::Array(arguments)) => arguments,
        Ok(_) => return Answer::Error("The arguments are not a list".to_owned()),
        Err(error) => return Answer::Error(error),
    };
    let answer = match (namespace, function) {
        ("runtime", "getPlatformInfo") => {
            expect_no_arguments(&arguments).map(|()| Answer::Result(platform_info().to_string()))
        }
        ("runtime", "sendMessage") => send_message(extension_id, &arguments),
        _ => Err(format!("{namespace}.{function}() is not supported")),
    };
    answer.unwrap_or_else(Answer::Error)
}

/// Parses JSON that a page sent, or says why the Hub does not read it, with the subject of the error, such as "The
/// arguments are".
// NB: The page counts the length of JSON in UTF-16 code units, and the Hub in bytes of UTF-8, so JSON with characters
//     outside ASCII can pass the page's check and fail the Hub's. serde_json also refuses JSON that nests deeper than
//     128, and the escape of a lone surrogate, which JSON.stringify() makes of a string with one.
fn parse_json(json: &str, subject: &str) -> Result<Value, String> {
    if json.len() > MAX_ARGUMENTS_LENGTH {
        return Err(format!("{subject} longer than {MAX_ARGUMENTS_LENGTH} bytes of UTF-8"));
    }
    serde_json::from_str::<Value>(json).map_err(|error| format!("{subject} not valid JSON: {error}"))
}

/// Why the text is not JSON that a page may answer a message with, if it is not.
pub fn response_error(json: &str) -> Option<String> {
    parse_json(json, "The response is").err()
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/sendMessage
fn send_message(extension_id: &str, arguments: &[Value]) -> Result<Answer, String> {
    let [target, message, options] = arguments else {
        return Err("Wrong number of arguments".to_owned());
    };
    if !options.is_null() && !options.is_object() {
        return Err("The options are not an object".to_owned());
    }
    // FIXME: Let extensions send messages to other extensions.
    if !target.is_null() && target.as_str() != Some(extension_id) {
        return Err(NO_RECEIVER_ERROR.to_owned());
    }
    Ok(Answer::SendMessage(message.to_string()))
}

fn expect_no_arguments(arguments: &[Value]) -> Result<(), String> {
    if arguments.iter().any(|argument| !argument.is_null()) {
        return Err("Too many arguments".to_owned());
    }
    Ok(())
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/runtime/PlatformInfo
fn platform_info() -> Value {
    let os = if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "windows") {
        "win"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "openbsd") {
        "openbsd"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "x86_64") {
        "x86-64"
    } else if cfg!(target_arch = "x86") {
        "x86-32"
    } else if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "arm") {
        "arm"
    } else {
        "noarch"
    };
    json!({ "os": os, "arch": arch })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "test@extensions.tests.ladybird.org";

    fn is_error(answer: &Answer) -> bool {
        matches!(answer, Answer::Error(_))
    }

    #[test]
    fn platform_info_takes_no_arguments() {
        let Answer::Result(info) = handle_request(ID, "runtime", "getPlatformInfo", "[]") else {
            panic!("getPlatformInfo() fails");
        };
        let info: Value = serde_json::from_str(&info).unwrap();
        assert!(info["os"].is_string());
        assert!(info["arch"].is_string());
        assert!(!is_error(&handle_request(ID, "runtime", "getPlatformInfo", "[null]")));
        assert!(is_error(&handle_request(ID, "runtime", "getPlatformInfo", "[1]")));
    }

    #[test]
    fn messages_go_only_to_the_extension_itself() {
        let message = Answer::SendMessage(r#"{"b":1,"a":[2]}"#.to_owned());
        assert_eq!(
            handle_request(ID, "runtime", "sendMessage", r#"[null,{"b":1,"a":[2]},null]"#),
            message
        );
        let to_itself = format!(r#"["{ID}",{{"b":1,"a":[2]}},{{}}]"#);
        assert_eq!(handle_request(ID, "runtime", "sendMessage", &to_itself), message);
        assert_eq!(
            handle_request(ID, "runtime", "sendMessage", r#"["other@example.org",1,null]"#),
            Answer::Error(NO_RECEIVER_ERROR.to_owned())
        );
        assert!(is_error(&handle_request(ID, "runtime", "sendMessage", "[null,1]")));
        assert!(is_error(&handle_request(ID, "runtime", "sendMessage", "[null,1,2]")));
    }

    #[test]
    fn requests_that_are_not_understood_fail() {
        assert_eq!(
            handle_request(ID, "runtime", "nothing", "[]"),
            Answer::Error("runtime.nothing() is not supported".to_owned())
        );
        assert!(is_error(&handle_request(ID, "runtime", "getPlatformInfo", "{}")));
        assert!(is_error(&handle_request(ID, "runtime", "getPlatformInfo", "[")));
        assert!(is_error(&handle_request(
            ID,
            "runtime",
            "getPlatformInfo",
            &"[".repeat(100_000)
        )));
        assert!(response_error("{").is_some_and(|error| error.starts_with("The response is not valid JSON")));
        assert!(response_error("[1]").is_none());
        assert!(response_error(&format!("{}{}", "[".repeat(200), "]".repeat(200))).is_some());
        assert!(response_error(r#""\ud800""#).is_some());
    }
}
