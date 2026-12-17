/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The native messaging hosts that runtime.connectNative() and runtime.sendNativeMessage() name: applications of the
//! user that the browser starts for an extension, each of which a manifest names.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_manifests

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The longest manifest of a host that is read.
const MAX_MANIFEST_LENGTH: u64 = 1024 * 1024;

/// A host that an extension may start.
#[derive(Debug, PartialEq)]
pub struct Host {
    pub manifest_path: PathBuf,
    pub executable_path: PathBuf,
}

// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/Native_manifests#native_messaging_manifests
// A name is made of ASCII letters, digits, "_" and ".", where each "." is between two others.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.')
        && name.split('.').all(|part| !part.is_empty())
}

/// The host with the name that the extension with the ID may start, from the first of the directories with a manifest
/// that names it so. A directory with a relative path is skipped, as which directory that is depends on where the
/// browser was started.
pub fn find_host(directories: &[PathBuf], name: &str, extension_id: &str) -> Option<Host> {
    if !is_valid_name(name) {
        return None;
    }
    let mut directories = directories.iter().filter(|directory| directory.is_absolute());
    directories.find_map(|directory| {
        let manifest_path = directory.join(format!("{name}.json"));
        let executable_path = executable_path_of(&read_manifest(&manifest_path)?, name, extension_id)?;
        Some(Host {
            manifest_path,
            executable_path,
        })
    })
}

fn read_manifest(path: &Path) -> Option<Value> {
    // A manifest may be a symbolic link to a file. What is no file is not opened, as opening a FIFO waits for a writer.
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut json = Vec::new();
    file.take(MAX_MANIFEST_LENGTH + 1).read_to_end(&mut json).ok()?;
    if json.len() as u64 > MAX_MANIFEST_LENGTH {
        return None;
    }
    serde_json::from_slice(&json).ok()
}

/// The application of the manifest, if the manifest is one of a host with the name that the extension may start.
fn executable_path_of(manifest: &Value, name: &str, extension_id: &str) -> Option<PathBuf> {
    if manifest.get("name")?.as_str()? != name || manifest.get("type")?.as_str()? != "stdio" {
        return None;
    }
    let is_allowed = manifest
        .get("allowed_extensions")?
        .as_array()?
        .iter()
        .any(|allowed| allowed.as_str() == Some(extension_id));
    if !is_allowed {
        return None;
    }
    // FIXME: On Windows, a relative path is relative to the directory of the manifest.
    let path = manifest.get("path")?.as_str()?;
    // A path ends at a NUL for the system, which would start another program than the one that the manifest names.
    (!path.contains('\0') && Path::new(path).is_absolute()).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::super::resource_path::tests::TemporaryDirectory;
    use super::*;
    use serde_json::json;

    const NAME: &str = "org.ladybird.test_host";
    const ID: &str = "test@extensions.tests.ladybird.org";

    fn executable() -> PathBuf {
        std::env::temp_dir().join("test-host")
    }

    fn manifest() -> Value {
        json!({
            "name": NAME,
            "description": "A host",
            "path": executable(),
            "type": "stdio",
            "allowed_extensions": ["other@example.org", ID],
        })
    }

    fn directory_with(files: &[(&str, &str)]) -> TemporaryDirectory {
        let directory = TemporaryDirectory::new("native-messaging");
        for (file, contents) in files {
            directory.write(file, contents);
        }
        directory
    }

    #[test]
    fn names_are_words_between_dots() {
        for name in [
            "a",
            "com.example.app_1",
            "org.keepassxc.keepassxc_browser",
            "Com.Example",
        ] {
            assert!(is_valid_name(name), "{name}");
        }
        for name in [
            "",
            "com.\u{e9}xample",
            "com..example",
            ".com",
            "com.",
            "com example",
            "../com",
            "a/b",
        ] {
            assert!(!is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn a_manifest_names_the_application_for_the_extensions_that_it_allows() {
        let allowed = |manifest: &Value| executable_path_of(manifest, NAME, ID);
        assert_eq!(allowed(&manifest()), Some(executable()));
        assert_eq!(executable_path_of(&manifest(), NAME, "third@example.org"), None);
        assert_eq!(executable_path_of(&manifest(), "org.ladybird.other_host", ID), None);

        let with = |key: &str, value: Value| {
            let mut manifest = manifest();
            manifest[key] = value;
            manifest
        };
        assert_eq!(allowed(&with("type", json!("pkcs11"))), None);
        assert_eq!(allowed(&with("path", json!("test-host"))), None);
        assert_eq!(allowed(&with("path", json!("/bin/sh\0/test-host"))), None);
        assert_eq!(allowed(&with("path", json!(1))), None);
        assert_eq!(allowed(&with("allowed_extensions", json!(ID))), None);
        assert_eq!(allowed(&with("allowed_extensions", json!([]))), None);
        assert_eq!(allowed(&json!([manifest()])), None);
        let mut for_origins = manifest();
        for_origins.as_object_mut().unwrap().remove("allowed_extensions");
        for_origins["allowed_origins"] = json!(["chrome-extension://abcdefghijklmnopabcdefghijklmnop/"]);
        assert_eq!(allowed(&for_origins), None);
    }

    #[test]
    fn the_first_directory_with_a_manifest_that_allows_the_extension_has_the_host() {
        let file = format!("{NAME}.json");
        let mut other_application = manifest();
        other_application["path"] = json!(std::env::temp_dir().join("other-host"));
        let mut for_others = manifest();
        for_others["allowed_extensions"] = json!(["other@example.org"]);

        let empty = directory_with(&[]);
        let invalid = directory_with(&[(&file, "{")]);
        let refusing = directory_with(&[(&file, &for_others.to_string())]);
        let first = directory_with(&[(&file, &manifest().to_string())]);
        let second = directory_with(&[(&file, &other_application.to_string())]);
        let directories = [&empty, &invalid, &refusing, &first, &second].map(|directory| directory.path.clone());

        assert_eq!(
            find_host(&directories, NAME, ID),
            Some(Host {
                manifest_path: first.path.join(&file),
                executable_path: executable(),
            })
        );
        assert_eq!(
            find_host(&directories[4..], NAME, ID).map(|host| host.manifest_path),
            Some(second.path.join(&file))
        );
        assert_eq!(find_host(&directories[..3], NAME, ID), None);
        assert_eq!(find_host(&directories, "org.ladybird.other_host", ID), None);
        let name_in_first = format!("../{}/{NAME}", first.path.file_name().unwrap().to_str().unwrap());
        assert_eq!(find_host(&directories, &name_in_first, ID), None);
        assert_eq!(find_host(&[], NAME, ID), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_with_a_relative_path_has_no_host() {
        let file = format!("{NAME}.json");
        let directory = directory_with(&[(&file, &manifest().to_string())]);
        let to_root = "../".repeat(std::env::current_dir().unwrap().components().count());
        let relative = PathBuf::from(to_root).join(directory.path.strip_prefix("/").unwrap());
        assert!(relative.join(&file).is_file());
        assert!(find_host(std::slice::from_ref(&directory.path), NAME, ID).is_some());
        assert_eq!(find_host(&[relative], NAME, ID), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_is_a_file_or_a_link_to_one() {
        let file = format!("{NAME}.json");
        let target = directory_with(&[("target.json", &manifest().to_string())]);
        let linked = directory_with(&[]);
        std::os::unix::fs::symlink(target.path.join("target.json"), linked.path.join(&file)).unwrap();
        assert!(find_host(std::slice::from_ref(&linked.path), NAME, ID).is_some());

        let fifo = directory_with(&[]);
        let status = std::process::Command::new("mkfifo")
            .arg(fifo.path.join(&file))
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(find_host(std::slice::from_ref(&fifo.path), NAME, ID), None);
    }

    #[test]
    fn a_manifest_that_is_too_long_is_not_read() {
        let file = format!("{NAME}.json");
        let mut long = manifest();
        long["description"] = json!("a".repeat(MAX_MANIFEST_LENGTH as usize));
        let directory = directory_with(&[(&file, &long.to_string())]);
        assert_eq!(find_host(std::slice::from_ref(&directory.path), NAME, ID), None);
    }
}
