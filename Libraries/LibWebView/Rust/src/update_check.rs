/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a check for updates sends, and what it makes of the list of releases that it gets back.

use std::cmp::Ordering;

use ak::parse_ascii_digits;
use ak::time::civil_from_days;
use liburl_rust::url::ExcludeFragment;
use liburl_rust::{BasicParseOptions, Url, basic_parse};
use serde_json::{Map, Value};

use crate::system_description::{Architecture, InstallMethod, SystemDescription, version_number_from};

const SECONDS_PER_DAY: i64 = 24 * 60 * 60;
const MAXIMUM_ARTIFACT_SIZE: u64 = 1024 * 1024 * 1024;
const DOWNLOADS_URL: &str = "https://download.ladybird.org/";

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateCheckTrigger {
    Automatic,
    UserInitiated,
    Debug,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpdateCheckResultKind {
    UpdateAvailable,
    UpToDate,
    NewerThanReleases,
    NoReleaseForSystem,
    DevelopmentBuild,
    Failed,
}

/// A file of a release that Ladybird can download and install as an update.
#[derive(Clone, Debug)]
pub struct ReleaseArtifact {
    pub name: String,
    pub url: Url,
    pub size: u64,
    pub sha256: String,
    /// The file that proves who made an AppImage. Other kinds of artifacts hold their signature themselves.
    pub attestation: Option<Url>,
}

#[derive(Clone, Debug)]
pub struct AvailableUpdate {
    pub version: String,
    pub release_notes: Option<Url>,
    pub install_method: InstallMethod,
    pub artifact: Option<ReleaseArtifact>,
}

fn parse_version(version: &str) -> Option<Vec<u64>> {
    version
        .split('.')
        .map(|part| parse_ascii_digits(part.as_bytes(), 10))
        .collect()
}

fn compare_versions(a: &[u64], b: &[u64]) -> Ordering {
    let part = |version: &[u64], index: usize| version.get(index).copied().unwrap_or(0);
    (0..a.len().max(b.len()))
        .map(|index| part(a, index).cmp(&part(b, index)))
        .find(|&ordering| ordering != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => compare_versions(&candidate, &current) == Ordering::Greater,
        _ => false,
    }
}

fn string_member<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str()
}

fn contains_string(array: Option<&Value>, string: &str) -> bool {
    array
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(|value| value.as_str() == Some(string)))
}

fn objects_of<'a>(object: &'a Map<String, Value>, key: &str) -> impl Iterator<Item = &'a Map<String, Value>> {
    let values = object.get(key).and_then(Value::as_array);
    values.into_iter().flatten().filter_map(Value::as_object)
}

/// A native package is matched by the release of the distribution that built it, which also covers the distributions
/// derived from that release. A package that does not name that release is matched by the system it runs on. A system
/// without a version_id, such as Arch Linux, is a rolling release that installs the package on any version.
fn repository_installs_on(repository: &Map<String, Value>, system: &SystemDescription, architecture: &str) -> bool {
    let built_for = system.package_target.as_ref().unwrap_or(&system.os_release);
    let Some(system_id) = built_for.id.as_deref() else {
        return false;
    };
    objects_of(repository, "systems").any(|entry| {
        string_member(entry, "id") == Some(system_id)
            && string_member(entry, "version_id")
                .is_none_or(|version_id| built_for.version_id.as_deref() == Some(version_id))
            && contains_string(entry.get("architectures"), architecture)
    })
}

fn runs_on_macos_version(download: &Map<String, Value>, macos_version: Option<&str>) -> bool {
    let minimum = string_member(download, "minimum_macos_version").and_then(parse_version);
    let current = macos_version.and_then(parse_version);
    match (minimum, current) {
        (Some(minimum), Some(current)) => compare_versions(&current, &minimum) != Ordering::Less,
        _ => true,
    }
}

fn architecture_name(system: &SystemDescription) -> Option<&'static str> {
    system.install_method.traits().architecture_name(system.architecture)
}

fn name_ends_with(download: &Map<String, Value>, extension: &str) -> bool {
    string_member(download, "name").is_some_and(|name| name.ends_with(extension))
}

/// Whether a system without a package repository can use a download of a release.
fn is_download_for_system(download: &Map<String, Value>, system: &SystemDescription) -> bool {
    let is_for = |platform: &str| {
        let architecture = architecture_name(system);
        architecture.is_some()
            && string_member(download, "platform") == Some(platform)
            && string_member(download, "architecture") == architecture
    };
    match system.install_method {
        InstallMethod::AppImage => is_for("Linux") && name_ends_with(download, ".AppImage"),
        InstallMethod::AppBundle => is_for("macOS") && runs_on_macos_version(download, system.macos_version.as_deref()),
        InstallMethod::Manual if !cfg!(windows) => string_member(download, "platform") == Some("source"),
        InstallMethod::Installer | InstallMethod::Manual => is_for("Windows"),
        InstallMethod::Deb | InstallMethod::Flatpak | InstallMethod::Pacman | InstallMethod::Rpm => false,
    }
}

fn parse_download_url(download: &Map<String, Value>, key: &str) -> Option<Url> {
    basic_parse(string_member(download, key)?, BasicParseOptions::new())
        .filter(|url| url.serialize(ExcludeFragment::No).starts_with(DOWNLOADS_URL))
}

fn parse_artifact(download: &Map<String, Value>, install_method: InstallMethod) -> Option<ReleaseArtifact> {
    let name = string_member(download, "name")?;
    let url = parse_download_url(download, "url")?;
    let attestation = match install_method {
        InstallMethod::AppImage => Some(parse_download_url(download, "attestation_bundle")?),
        _ => None,
    };
    let size = download.get("size")?.as_u64()?;
    let sha256 = string_member(download, "sha256")?;

    // The name ends up in a file name.
    let is_allowed_in_name = |byte: u8| byte.is_ascii_alphanumeric() || b"-._~+".contains(&byte);
    let is_valid = !name.is_empty()
        && name.bytes().all(is_allowed_in_name)
        && (1..=MAXIMUM_ARTIFACT_SIZE).contains(&size)
        && sha256.len() == 64
        && sha256.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_valid.then(|| ReleaseArtifact {
        name: name.to_owned(),
        url,
        size,
        sha256: sha256.to_owned(),
        attestation,
    })
}

/// The artifact of a release is its first download of the right kind for the system. If that download fails a check,
/// the release has no artifact, and the UI sends the user to the downloads page.
fn artifact_for_system(release: &Map<String, Value>, system: &SystemDescription) -> Option<ReleaseArtifact> {
    let extension = match system.install_method {
        InstallMethod::AppBundle => ".dmg",
        InstallMethod::Installer => ".exe",
        _ => "",
    };
    objects_of(release, "downloads")
        .find(|download| is_download_for_system(download, system) && name_ends_with(download, extension))
        .and_then(|download| parse_artifact(download, system.install_method))
}

fn release_installs_on(release: &Map<String, Value>, system: &SystemDescription) -> bool {
    let install_method = system.install_method.traits();
    let repository = install_method
        .repository
        .and_then(|repository| release.get("repositories")?.as_object()?.get(repository)?.as_object());
    let repository_and_architecture = repository.zip(architecture_name(system));

    match system.install_method {
        InstallMethod::AppBundle | InstallMethod::AppImage | InstallMethod::Installer | InstallMethod::Manual => {
            objects_of(release, "downloads").any(|download| is_download_for_system(download, system))
        }
        InstallMethod::Deb | InstallMethod::Pacman | InstallMethod::Rpm => repository_and_architecture
            .is_some_and(|(repository, architecture)| repository_installs_on(repository, system, architecture)),
        InstallMethod::Flatpak => repository_and_architecture
            .is_some_and(|(repository, architecture)| contains_string(repository.get("architectures"), architecture)),
    }
}

pub fn release_page_url(version: &str) -> String {
    format!("https://github.com/LadybirdBrowser/ladybird/releases/tag/{version}")
}

fn is_valid_release_notes_url(url: &Url) -> bool {
    url.serialize(ExcludeFragment::No).starts_with(&release_page_url(""))
}

pub fn newest_release_for_system(
    releases_json: &[u8],
    system: &SystemDescription,
) -> Result<Option<AvailableUpdate>, String> {
    let json: Value = serde_json::from_slice(releases_json).map_err(|error| error.to_string())?;
    let json = json.as_object().ok_or("releases.json is not a JSON object")?;
    let releases = json
        .get("releases")
        .and_then(Value::as_array)
        .ok_or("releases.json lists no releases")?;

    let mut newest: Option<(Vec<u64>, AvailableUpdate)> = None;
    for release in releases.iter().filter_map(Value::as_object) {
        let Some(version) = string_member(release, "version") else {
            continue;
        };
        let Some(parsed_version) = parse_version(version) else {
            continue;
        };
        if !release_installs_on(release, system) {
            continue;
        }
        if newest
            .as_ref()
            .is_none_or(|(newest_version, _)| compare_versions(&parsed_version, newest_version) == Ordering::Greater)
        {
            let release_notes = string_member(release, "release_notes")
                .and_then(|url| basic_parse(url, BasicParseOptions::new()))
                .filter(is_valid_release_notes_url);
            newest = Some((
                parsed_version,
                AvailableUpdate {
                    version: version.to_owned(),
                    release_notes,
                    install_method: system.install_method,
                    artifact: artifact_for_system(release, system),
                },
            ));
        }
    }
    Ok(newest.map(|(_, update)| update))
}

/// A version newer than every release is one that was withdrawn, or that is yet to be published.
pub fn update_check_result_for(newest: Option<&AvailableUpdate>, current_version: &str) -> UpdateCheckResultKind {
    let Some(newest) = newest else {
        return UpdateCheckResultKind::NoReleaseForSystem;
    };
    if is_newer_version(&newest.version, current_version) {
        UpdateCheckResultKind::UpdateAvailable
    } else if is_newer_version(current_version, &newest.version) {
        UpdateCheckResultKind::NewerThanReleases
    } else {
        UpdateCheckResultKind::UpToDate
    }
}

/// What to tell whoever started a check that got the list of releases, if anything. The skipped version is empty if there
/// is none.
pub fn result_to_report(
    trigger: UpdateCheckTrigger,
    newest: Option<&AvailableUpdate>,
    current_version: &str,
    skipped_version: &str,
) -> Option<UpdateCheckResultKind> {
    match (trigger, newest) {
        (UpdateCheckTrigger::Debug, Some(_)) => Some(UpdateCheckResultKind::UpdateAvailable),
        (UpdateCheckTrigger::Automatic, _) => {
            let kind = update_check_result_for(newest, current_version);
            let is_skipped = newest.is_some_and(|newest| skipped_version == newest.version);
            (kind == UpdateCheckResultKind::UpdateAvailable && !is_skipped).then_some(kind)
        }
        _ => Some(update_check_result_for(newest, current_version)),
    }
}

/// The periods that a check counts the installation for.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CountedPeriods {
    new: bool,
    day: bool,
    week: bool,
    month: bool,
}

impl CountedPeriods {
    /// The first check of each day, week and month counts this installation once for it, and the very first check
    /// counts it for all three and marks the installation as new. The times are seconds since the Unix epoch.
    pub fn for_check(previous_check: Option<i64>, now: i64) -> Self {
        let Some(previous_check) = previous_check else {
            return Self {
                new: true,
                day: true,
                week: true,
                month: true,
            };
        };

        // Days, weeks and months begin at midnight UTC. Weeks start on Monday, like those of ISO 8601, and the Unix
        // epoch fell on a Thursday.
        let day = |time: i64| time.div_euclid(SECONDS_PER_DAY);
        let week = |time: i64| (day(time) + 3).div_euclid(7);
        let month = |time: i64| {
            let (year, month, _) = civil_from_days(day(time));
            (year, month)
        };
        Self {
            new: false,
            day: day(now) > day(previous_check),
            week: week(now) > week(previous_check),
            month: month(now) > month(previous_check),
        }
    }
}

/// A string of a structured field value, or nothing if a string cannot hold the value.
fn structured_string(value: &str) -> Option<String> {
    if value.is_empty() || !value.bytes().all(|byte| matches!(byte, 0x20..=0x7e)) {
        return None;
    }
    Some(format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// The header is a dictionary of structured field values (RFC 9651), which the server parses like any other. It tells
/// which kind of installation checks, and nothing that tells one installation apart from another of the same kind.
pub fn update_check_header(
    system: &SystemDescription,
    windows_version: Option<&str>,
    browser_version: &str,
    counted: CountedPeriods,
) -> String {
    let (os, os_version, distribution) = if cfg!(target_os = "macos") {
        let version = system.macos_version.as_deref();
        (
            Some("macos"),
            version.and_then(|version| version.split('.').next()),
            None,
        )
    } else if cfg!(any(target_os = "linux", target_os = "android")) {
        let version = system.os_release.version_id.as_deref();
        (
            Some("linux"),
            version.and_then(version_number_from),
            system.os_release.id.as_deref(),
        )
    } else if cfg!(windows) {
        (Some("windows"), windows_version, None)
    } else {
        (None, None, None)
    };
    let architecture = match system.architecture {
        Architecture::X86_64 => Some("x86_64"),
        Architecture::AArch64 => Some("aarch64"),
        Architecture::Other => None,
    };

    let members = [
        ("version", structured_string(browser_version)),
        ("os", os.map(str::to_owned)),
        ("os-version", os_version.and_then(structured_string)),
        ("distro", distribution.and_then(structured_string)),
        ("arch", architecture.map(str::to_owned)),
        ("pkg", Some(system.install_method.traits().name.to_owned())),
    ];
    let periods = [
        ("new", counted.new),
        ("daily", counted.day),
        ("weekly", counted.week),
        ("monthly", counted.month),
    ];
    let mut header: Vec<String> = members
        .into_iter()
        .filter_map(|(key, value)| Some(format!("{key}={}", value?)))
        .collect();
    header.extend(
        periods
            .into_iter()
            .filter(|(_, is_counted)| *is_counted)
            .map(|(key, _)| key.to_owned()),
    );
    header.join(", ")
}

#[cfg(test)]
mod tests;
