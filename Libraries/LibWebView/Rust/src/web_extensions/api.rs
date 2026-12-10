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

/// Runs the function of the namespace with the arguments, a JSON array, and gives the JSON of its result, or the
/// message of the error that the call rejects with.
pub fn handle_request(namespace: &str, function: &str, arguments_json: &str) -> Result<String, String> {
    if arguments_json.len() > MAX_ARGUMENTS_LENGTH {
        return Err("The arguments are too long".to_owned());
    }
    let Ok(Value::Array(arguments)) = serde_json::from_str::<Value>(arguments_json) else {
        return Err("The arguments are not a list".to_owned());
    };
    match (namespace, function) {
        ("runtime", "getPlatformInfo") => {
            expect_no_arguments(&arguments)?;
            Ok(platform_info().to_string())
        }
        _ => Err(format!("{namespace}.{function}() is not supported")),
    }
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

    #[test]
    fn platform_info_takes_no_arguments() {
        let info: Value = serde_json::from_str(&handle_request("runtime", "getPlatformInfo", "[]").unwrap()).unwrap();
        assert!(info["os"].is_string());
        assert!(info["arch"].is_string());
        assert!(handle_request("runtime", "getPlatformInfo", "[null]").is_ok());
        assert!(handle_request("runtime", "getPlatformInfo", "[1]").is_err());
    }

    #[test]
    fn requests_that_are_not_understood_fail() {
        assert_eq!(
            handle_request("runtime", "nothing", "[]"),
            Err("runtime.nothing() is not supported".to_owned())
        );
        assert!(handle_request("runtime", "getPlatformInfo", "{}").is_err());
        assert!(handle_request("runtime", "getPlatformInfo", "[").is_err());
        assert!(handle_request("runtime", "getPlatformInfo", &"[".repeat(100_000)).is_err());
    }
}
