/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::system_description::OsRelease;

const RELEASES: &str = r#"{
  "format": 1,
  "releases": [
    {
      "version": "2026.47.0",
      "published": "2026-11-20T12:00:00Z",
      "release_notes": "https://github.com/LadybirdBrowser/ladybird/releases/tag/2026.47.0",
      "downloads": [
        { "platform": "source", "name": "ladybird-2026.47.0-source.tar.xz" }
      ],
      "repositories": {
        "apt": {
          "systems": [
            { "system": "Ubuntu 26.10", "id": "ubuntu", "version_id": "26.10", "suite": "stonking", "architectures": ["amd64"] }
          ]
        }
      }
    },
    {
      "version": "2026.46.10",
      "published": "2026-11-10T12:00:00Z",
      "release_notes": "https://example.com/LadybirdBrowser/ladybird/releases/tag/2026.46.10",
      "downloads": [
        { "platform": "source", "name": "ladybird-2026.46.10-source.tar.xz" },
        { "platform": "macOS", "architecture": "arm64", "name": "ladybird-2026.46.10-macOS-arm64.dmg", "minimum_macos_version": "15.0" },
        { "platform": "Linux", "architecture": "x86_64", "name": "ladybird-2026.46.10-Linux-x86_64.AppImage" },
        { "platform": "Windows", "architecture": "x64", "name": "ladybird-2026.46.10-Windows-x64.exe" }
      ],
      "repositories": {
        "apt": {
          "systems": [
            { "system": "Ubuntu 26.04", "id": "ubuntu", "version_id": "26.04", "suite": "resolute", "architectures": ["amd64", "arm64"] }
          ]
        },
        "rpm": {
          "systems": [
            { "system": "Fedora 44", "id": "fedora", "version_id": "44", "architectures": ["x86_64"] }
          ]
        },
        "pacman": {
          "systems": [
            { "system": "Arch Linux", "id": "arch", "architectures": ["x86_64"] }
          ]
        },
        "flatpak": { "architectures": ["x86_64"] }
      }
    },
    {
      "version": "2026.46.9",
      "downloads": [
        { "platform": "macOS", "architecture": "arm64", "name": "ladybird-2026.46.9-macOS-arm64.dmg", "minimum_macos_version": "14.4" },
        { "platform": "Linux", "architecture": "aarch64", "name": "ladybird-2026.46.9-Linux-aarch64.AppImage" }
      ],
      "repositories": {
        "apt": {
          "systems": [
            { "system": "Ubuntu 26.04", "id": "ubuntu", "version_id": "26.04", "suite": "resolute", "architectures": ["amd64", "arm64"] }
          ]
        },
        "rpm": {
          "systems": [
            { "system": "Fedora 44", "id": "fedora", "version_id": "44", "architectures": ["x86_64", "aarch64"] }
          ]
        },
        "pacman": {
          "systems": [
            { "system": "Arch Linux", "id": "arch", "architectures": ["x86_64"] },
            { "system": "Arch Linux ARM", "id": "archarm", "architectures": ["aarch64"] }
          ]
        },
        "flatpak": { "architectures": ["x86_64", "aarch64"] }
      }
    }
  ]
}"#;

fn os_release(id: &str, version_id: &str) -> OsRelease {
    let optional = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    OsRelease {
        id: optional(id),
        version_id: optional(version_id),
    }
}

fn system(install_method: InstallMethod, architecture: Architecture, id: &str, version_id: &str) -> SystemDescription {
    SystemDescription {
        install_method,
        architecture,
        os_release: os_release(id, version_id),
        package_target: None,
        macos_version: None,
    }
}

fn newest_update(system: &SystemDescription) -> Option<AvailableUpdate> {
    newest_release_for_system(RELEASES.as_bytes(), system).unwrap()
}

fn newest_for(install_method: InstallMethod, architecture: Architecture, id: &str, version_id: &str) -> Option<String> {
    newest_update(&system(install_method, architecture, id, version_id)).map(|update| update.version)
}

fn version(version: &str) -> Option<String> {
    Some(version.to_owned())
}

#[test]
fn versions_compare_by_their_numbers() {
    assert!(is_newer_version("2026.46.10", "2026.46.9"));
    assert!(is_newer_version("2026.47.0", "2026.46.10"));
    assert!(is_newer_version("2027.1.0", "2026.52.3"));
    assert!(!is_newer_version("2026.46.2", "2026.46.2"));
    assert!(!is_newer_version("2026.46.1", "2026.46.2"));
    assert!(is_newer_version("14.4.1", "14.4"));
    assert!(!is_newer_version("14.4.0", "14.4"));
}

#[test]
fn versions_that_are_not_numbers_are_never_newer() {
    for version in ["", "2026..1", "2026.46.1-beta", "+2026.46.1", "99999999999999999999"] {
        assert_eq!(parse_version(version), None);
    }
    assert!(!is_newer_version("2026.46.2", "1.0-dev"));
    assert!(!is_newer_version("next", "2026.46.2"));
}

#[test]
fn the_mac_app_takes_the_newest_disk_image_that_runs_on_its_macos() {
    let newest_for = |architecture, macos_version: &str| {
        let mut system = system(InstallMethod::AppBundle, architecture, "", "");
        system.macos_version = Some(macos_version.to_owned());
        newest_update(&system).map(|update| update.version)
    };
    assert_eq!(newest_for(Architecture::AArch64, "15.1"), version("2026.46.10"));
    assert_eq!(newest_for(Architecture::AArch64, "14.6.1"), version("2026.46.9"));
    assert_eq!(newest_for(Architecture::AArch64, "14.3"), None);
    assert_eq!(newest_for(Architecture::X86_64, "15.1"), None);
}

#[test]
fn packages_match_the_distribution_and_its_version() {
    use Architecture::{AArch64, X86_64};
    use InstallMethod::{Deb, Rpm};
    assert_eq!(newest_for(Deb, X86_64, "ubuntu", "26.04"), version("2026.46.10"));
    assert_eq!(newest_for(Deb, X86_64, "ubuntu", "26.10"), version("2026.47.0"));
    assert_eq!(newest_for(Deb, AArch64, "ubuntu", "26.10"), None);
    assert_eq!(newest_for(Deb, X86_64, "debian", "26.04"), None);
    assert_eq!(newest_for(Deb, X86_64, "", ""), None);

    assert_eq!(newest_for(Rpm, X86_64, "fedora", "44"), version("2026.46.10"));
    assert_eq!(newest_for(Rpm, AArch64, "fedora", "44"), version("2026.46.9"));
    assert_eq!(newest_for(Rpm, X86_64, "fedora", "45"), None);
}

#[test]
fn packages_match_the_release_that_built_them_on_any_distribution() {
    let newest_for = |install_method, (id, version_id): (&str, &str), (target_id, target_version_id): (&str, &str)| {
        let mut system = system(install_method, Architecture::X86_64, id, version_id);
        system.package_target = Some(os_release(target_id, target_version_id));
        newest_update(&system).map(|update| update.version)
    };
    use InstallMethod::{Deb, Pacman, Rpm};
    assert_eq!(
        newest_for(Deb, ("linuxmint", "22.3"), ("ubuntu", "26.04")),
        version("2026.46.10")
    );
    assert_eq!(
        newest_for(Deb, ("ubuntu", "26.10"), ("ubuntu", "26.04")),
        version("2026.46.10")
    );
    assert_eq!(newest_for(Deb, ("ubuntu", "26.04"), ("ubuntu", "24.04")), None);
    assert_eq!(
        newest_for(Rpm, ("nobara", "44"), ("fedora", "44")),
        version("2026.46.10")
    );
    assert_eq!(
        newest_for(Pacman, ("endeavouros", ""), ("arch", "")),
        version("2026.46.10")
    );
}

#[test]
fn pacman_packages_match_a_rolling_distribution_of_any_version() {
    use Architecture::{AArch64, X86_64};
    use InstallMethod::{Deb, Pacman};
    assert_eq!(newest_for(Pacman, X86_64, "arch", ""), version("2026.46.10"));
    assert_eq!(newest_for(Pacman, X86_64, "arch", "2026.12.01"), version("2026.46.10"));
    assert_eq!(newest_for(Pacman, AArch64, "archarm", ""), version("2026.46.9"));
    assert_eq!(newest_for(Pacman, AArch64, "arch", ""), None);
    assert_eq!(newest_for(Pacman, X86_64, "ubuntu", "26.04"), None);

    assert_eq!(newest_for(Deb, X86_64, "ubuntu", ""), None);
}

#[test]
fn flatpaks_ignore_the_distribution() {
    use Architecture::{AArch64, X86_64};
    use InstallMethod::Flatpak;
    assert_eq!(newest_for(Flatpak, X86_64, "", ""), version("2026.46.10"));
    assert_eq!(newest_for(Flatpak, AArch64, "", ""), version("2026.46.9"));
}

#[test]
fn an_appimage_takes_the_newest_appimage_of_its_architecture() {
    use Architecture::{AArch64, Other, X86_64};
    use InstallMethod::AppImage;
    assert_eq!(newest_for(AppImage, X86_64, "", ""), version("2026.46.10"));
    assert_eq!(newest_for(AppImage, AArch64, "", ""), version("2026.46.9"));
    assert_eq!(newest_for(AppImage, Other, "", ""), None);
}

#[test]
fn an_installer_takes_the_newest_installer_of_its_architecture() {
    use Architecture::{AArch64, Other, X86_64};
    use InstallMethod::Installer;
    assert_eq!(newest_for(Installer, X86_64, "", ""), version("2026.46.10"));
    assert_eq!(newest_for(Installer, AArch64, "", ""), None);
    assert_eq!(newest_for(Installer, Other, "", ""), None);
}

#[test]
fn a_manual_installation_takes_the_newest_source_or_windows_download() {
    use Architecture::{AArch64, Other, X86_64};
    use InstallMethod::Manual;
    if cfg!(windows) {
        assert_eq!(newest_for(Manual, X86_64, "", ""), version("2026.46.10"));
        assert_eq!(newest_for(Manual, AArch64, "", ""), None);
    } else {
        assert_eq!(newest_for(Manual, Other, "", ""), version("2026.47.0"));
    }
}

#[test]
fn a_release_has_an_artifact_only_if_its_download_can_be_checked() {
    const NAME: &str = "ladybird.exe";
    const URL: &str = "https://download.ladybird.org/windows/ladybird.exe";
    const SIZE: &str = "88000000";
    const SHA256: &str = "ABABABABABABABABABABABABABABABABabababababababababababababababab";
    let artifact_for = |name: &str, url: &str, size: &str, sha256: &str| {
        let releases = format!(
            r#"{{ "releases": [ {{ "version": "2026.46.10", "downloads": [ {{ "platform": "Windows",
                "architecture": "x64", "name": "{name}", "url": "{url}", "size": {size}, "sha256": "{sha256}"
            }} ] }} ] }}"#
        );
        let system = system(InstallMethod::Installer, Architecture::X86_64, "", "");
        let update = newest_release_for_system(releases.as_bytes(), &system).unwrap();
        update.unwrap().artifact
    };

    let artifact = artifact_for(NAME, URL, SIZE, SHA256).unwrap();
    assert_eq!(artifact.name, NAME);
    assert_eq!(artifact.url.serialize(ExcludeFragment::No), URL);
    assert_eq!(artifact.size, 88_000_000);
    assert_eq!(artifact.sha256, SHA256);

    for (name, url, size, sha256) in [
        ("ladybird.zip", URL, SIZE, SHA256),
        ("../ladybird.exe", URL, SIZE, SHA256),
        (NAME, "http://download.ladybird.org/windows/ladybird.exe", SIZE, SHA256),
        (NAME, "https://example.com/windows/ladybird.exe", SIZE, SHA256),
        (NAME, URL, "0", SHA256),
        (NAME, URL, "-1", SHA256),
        (NAME, URL, "2000000000", SHA256),
        (NAME, URL, SIZE, "abab"),
        (
            NAME,
            URL,
            SIZE,
            "zzababababababababababababababababababababababababababababababab",
        ),
    ] {
        assert!(
            artifact_for(name, url, size, sha256).is_none(),
            "{name} {url} {size} {sha256}"
        );
    }
}

#[test]
fn every_system_without_a_package_repository_has_an_artifact() {
    let download = |platform: &str, architecture: &str, name: &str| {
        format!(
            r#"{{ "platform": "{platform}", "architecture": "{architecture}", "name": "{name}", "size": 1,
                "url": "https://download.ladybird.org/{name}",
                "attestation_bundle": "https://download.ladybird.org/{name}.sigstore.json",
                "sha256": "abababababababababababababababababababababababababababababababab" }}"#
        )
    };
    let downloads = [
        download("Linux", "x86_64", "ladybird.tar.xz"),
        download("Linux", "x86_64", "ladybird.AppImage"),
        download("macOS", "arm64", "ladybird.dmg"),
        download("macOS", "x86_64", "ladybird.tar.xz"),
        download("Windows", "x64", "ladybird.zip"),
        download("Windows", "x64", "ladybird.exe"),
    ];
    let releases = format!(
        r#"{{ "releases": [ {{ "version": "2026.51.2", "downloads": [ {} ],
            "repositories": {{ "flatpak": {{ "architectures": ["x86_64"] }} }} }} ] }}"#,
        downloads.join(", ")
    );
    let artifact_name_for = |install_method, architecture| {
        let system = system(install_method, architecture, "", "");
        let update = newest_release_for_system(releases.as_bytes(), &system).unwrap();
        update.unwrap().artifact.map(|artifact| artifact.name)
    };
    use Architecture::{AArch64, X86_64};
    use InstallMethod::{AppBundle, AppImage, Flatpak, Installer};
    assert_eq!(
        artifact_name_for(AppImage, X86_64).as_deref(),
        Some("ladybird.AppImage")
    );
    assert_eq!(artifact_name_for(AppBundle, AArch64).as_deref(), Some("ladybird.dmg"));
    assert_eq!(artifact_name_for(AppBundle, X86_64), None);
    assert_eq!(artifact_name_for(Installer, X86_64).as_deref(), Some("ladybird.exe"));
    assert_eq!(artifact_name_for(Flatpak, X86_64), None);
}

#[test]
fn an_appimage_is_only_an_artifact_with_its_attestation() {
    let artifact_for = |attestation: &str| {
        let releases = format!(
            r#"{{ "releases": [ {{ "version": "2026.52.1", "downloads": [ {{ "platform": "Linux",
                "architecture": "x86_64", "name": "ladybird.AppImage", "size": 1, {attestation}
                "url": "https://download.ladybird.org/ladybird.AppImage",
                "sha256": "abababababababababababababababababababababababababababababababab" }} ] }} ] }}"#
        );
        let system = system(InstallMethod::AppImage, Architecture::X86_64, "", "");
        let update = newest_release_for_system(releases.as_bytes(), &system).unwrap();
        update.unwrap().artifact
    };

    const URL: &str = "https://download.ladybird.org/ladybird.AppImage.sigstore.json";
    let artifact = artifact_for(&format!(r#""attestation_bundle": "{URL}","#)).unwrap();
    assert_eq!(artifact.attestation.unwrap().serialize(ExcludeFragment::No), URL);
    assert!(artifact_for("").is_none());
    assert!(artifact_for(r#""attestation_bundle": "https://example.com/ladybird.AppImage.sigstore.json","#).is_none());
}

#[test]
fn a_check_result_follows_from_the_newest_release_for_the_system() {
    let newest = AvailableUpdate {
        version: "2026.46.10".to_owned(),
        release_notes: None,
        install_method: InstallMethod::Installer,
        artifact: None,
    };
    let result_for = |current_version| update_check_result_for(Some(&newest), current_version);
    assert_eq!(result_for("2026.46.9"), UpdateCheckResultKind::UpdateAvailable);
    assert_eq!(result_for("2026.46.10"), UpdateCheckResultKind::UpToDate);
    assert_eq!(result_for("2026.47.0"), UpdateCheckResultKind::NewerThanReleases);
    assert_eq!(result_for("1.0-dev"), UpdateCheckResultKind::UpToDate);
    assert_eq!(
        update_check_result_for(None, "2026.46.10"),
        UpdateCheckResultKind::NoReleaseForSystem
    );
}

#[test]
fn an_automatic_check_only_reports_an_update_that_was_not_skipped() {
    let newest = AvailableUpdate {
        version: "2026.46.10".to_owned(),
        release_notes: None,
        install_method: InstallMethod::Manual,
        artifact: None,
    };
    let report = |trigger, current_version, skipped_version| {
        result_to_report(trigger, Some(&newest), current_version, skipped_version)
    };
    use UpdateCheckResultKind::{NoReleaseForSystem, UpToDate, UpdateAvailable};
    use UpdateCheckTrigger::{Automatic, Debug, UserInitiated};
    assert_eq!(report(Automatic, "2026.46.9", ""), Some(UpdateAvailable));
    assert_eq!(report(Automatic, "2026.46.9", "2026.46.8"), Some(UpdateAvailable));
    assert_eq!(report(Automatic, "2026.46.9", "2026.46.10"), None);
    assert_eq!(report(Automatic, "2026.46.10", ""), None);
    assert_eq!(report(UserInitiated, "2026.46.9", "2026.46.10"), Some(UpdateAvailable));
    assert_eq!(report(UserInitiated, "2026.46.10", ""), Some(UpToDate));
    // A debug check offers the newest release whatever runs.
    assert_eq!(report(Debug, "2026.46.10", "2026.46.10"), Some(UpdateAvailable));
    assert_eq!(
        result_to_report(Debug, None, "2026.46.10", ""),
        Some(NoReleaseForSystem)
    );
    assert_eq!(result_to_report(Automatic, None, "2026.46.10", ""), None);
}

#[test]
fn a_feed_without_releases_is_an_error() {
    let system = system(InstallMethod::Manual, Architecture::Other, "", "");
    let newest = |feed: &str| newest_release_for_system(feed.as_bytes(), &system);
    assert!(newest("not json").is_err());
    assert!(newest("[]").is_err());
    assert!(newest(r#"{"format": 1}"#).is_err());
    assert!(newest(r#"{"releases": []}"#).unwrap().is_none());
}

#[test]
fn a_check_counts_the_periods_that_began_since_the_last_one() {
    let counted = |previous_check, now| {
        let CountedPeriods { new, day, week, month } = CountedPeriods::for_check(previous_check, now);
        (new, day, week, month)
    };
    // 2026-11-30, a Monday, at midnight.
    const MONDAY: i64 = 1_795_996_800;
    const DAY: i64 = SECONDS_PER_DAY;
    assert_eq!(counted(None, MONDAY), (true, true, true, true));
    assert_eq!(counted(Some(MONDAY), MONDAY + DAY - 1), (false, false, false, false));
    assert_eq!(counted(Some(MONDAY - 1), MONDAY), (false, true, true, false));
    assert_eq!(counted(Some(MONDAY), MONDAY + DAY), (false, true, false, true));
    assert_eq!(
        counted(Some(MONDAY + DAY), MONDAY + 2 * DAY),
        (false, true, false, false)
    );
    // The clock was turned back since.
    assert_eq!(counted(Some(MONDAY + 40 * DAY), MONDAY), (false, false, false, false));
}

#[test]
fn the_header_of_a_check_is_a_dictionary_of_structured_fields() {
    assert_eq!(structured_string("a\\b\"c").as_deref(), Some(r#""a\\b\"c""#));
    assert_eq!(structured_string(""), None);
    assert_eq!(structured_string("caf\u{e9}"), None);

    let header = update_check_header(
        &system(InstallMethod::Manual, Architecture::AArch64, "fedora", "44"),
        None,
        "2026.46.9",
        CountedPeriods::for_check(None, 0),
    );
    assert!(header.starts_with("version=\"2026.46.9\""));
    assert!(header.ends_with("arch=aarch64, pkg=manual, new, daily, weekly, monthly"));
    if cfg!(target_os = "linux") {
        assert!(header.contains(", os=linux, os-version=\"44\", distro=\"fedora\", "));
    }
}

#[test]
fn a_release_links_to_its_release_notes_in_our_repository_alone() {
    let release_notes = |system: SystemDescription| {
        let update = newest_update(&system).unwrap();
        (
            update.version,
            update
                .release_notes
                .map(|url| url.serialize(ExcludeFragment::No).to_owned()),
        )
    };
    assert_eq!(
        release_notes(system(InstallMethod::Deb, Architecture::X86_64, "ubuntu", "26.10")),
        ("2026.47.0".to_owned(), Some(release_page_url("2026.47.0")))
    );
    assert_eq!(
        release_notes(system(InstallMethod::Flatpak, Architecture::X86_64, "", "")),
        ("2026.46.10".to_owned(), None)
    );
    assert_eq!(
        release_notes(system(InstallMethod::Flatpak, Architecture::AArch64, "", "")),
        ("2026.46.9".to_owned(), None)
    );

    let is_valid =
        |url: &str| basic_parse(url, BasicParseOptions::new()).is_some_and(|url| is_valid_release_notes_url(&url));
    assert!(is_valid(
        "https://github.com/LadybirdBrowser/ladybird/releases/tag/2026.47.0"
    ));
    for url in [
        "https://github.com/LadybirdBrowser/ladybird/blob/master/README.md",
        "https://github.com/LadybirdBrowser/ladybird/issues/1",
        "https://github.com/LadybirdBrowser/ladybird/releases/download/2026.47.0/Ladybird.dmg",
        "https://github.com/LadybirdBrowser/ladybird/releases/tag/../../issues/1",
        "",
        "http://github.com/LadybirdBrowser/ladybird/releases",
        "https://github.com.evil.example/LadybirdBrowser/ladybird",
        "https://evil.example@github.com/LadybirdBrowser/ladybird",
        "https://github.com:8443/LadybirdBrowser/ladybird",
        "https://github.com/LadybirdBrowserFork/ladybird",
        "https://github.com/LadybirdBrowser/ladybird-fork/releases",
        "https://github.com/LadybirdBrowser/ladybird/../../evil/ladybird",
        "https://github.com/LadybirdBrowser/ladybird/%2e%2e/%2e%2e/evil/repo",
        "https://github.com/LadybirdBrowser%2Fevil/ladybird",
        "javascript:alert(1)//github.com/LadybirdBrowser/ladybird",
    ] {
        assert!(!is_valid(url), "{url}");
    }
}
