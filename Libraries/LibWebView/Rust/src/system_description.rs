/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the browser can tell of the system it runs on: how it was installed, which decides the releases it can update
//! to, and what a report says of the system it came from.

use std::env;
use std::fs;
use std::path::Path;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallMethod {
    AppBundle,
    AppImage,
    Deb,
    Flatpak,
    Installer,
    Manual,
    Pacman,
    Rpm,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstallationScope {
    AllUsers,
    CurrentUser,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Architecture {
    X86_64,
    AArch64,
    Other,
}

impl Architecture {
    pub fn current() -> Self {
        if cfg!(target_arch = "x86_64") {
            Self::X86_64
        } else if cfg!(target_arch = "aarch64") {
            Self::AArch64
        } else {
            Self::Other
        }
    }
}

pub struct InstallMethodTraits {
    pub name: &'static str,
    /// What the package says it is, in a file of its own.
    pub package_format: Option<&'static str>,
    /// The kind of repository that the system updates the package from.
    pub repository: Option<&'static str>,
    pub aarch64_name: Option<&'static str>,
    pub x86_64_name: Option<&'static str>,
    pub is_native_package: bool,
}

impl InstallMethodTraits {
    /// releases.json names architectures the way that each kind of package does.
    pub fn architecture_name(&self, architecture: Architecture) -> Option<&'static str> {
        match architecture {
            Architecture::X86_64 => self.x86_64_name,
            Architecture::AArch64 => self.aarch64_name,
            Architecture::Other => None,
        }
    }
}

const INSTALL_METHODS: [InstallMethod; 8] = [
    InstallMethod::AppBundle,
    InstallMethod::AppImage,
    InstallMethod::Deb,
    InstallMethod::Flatpak,
    InstallMethod::Installer,
    InstallMethod::Manual,
    InstallMethod::Pacman,
    InstallMethod::Rpm,
];

impl InstallMethod {
    pub const fn traits(self) -> InstallMethodTraits {
        let (name, package_format, repository, aarch64_name, x86_64_name) = match self {
            Self::AppBundle => ("app", None, None, Some("arm64"), Some("x86_64")),
            Self::AppImage => ("appimage", Some("AppImage"), None, Some("aarch64"), Some("x86_64")),
            Self::Deb => ("deb", Some("DEB"), Some("apt"), Some("arm64"), Some("amd64")),
            Self::Flatpak => ("flatpak", None, Some("flatpak"), Some("aarch64"), Some("x86_64")),
            Self::Installer => ("installer", None, None, Some("arm64"), Some("x64")),
            Self::Manual => ("manual", None, None, Some("arm64"), Some("x64")),
            Self::Pacman => (
                "pacman",
                Some("pacman"),
                Some("pacman"),
                Some("aarch64"),
                Some("x86_64"),
            ),
            Self::Rpm => ("rpm", Some("RPM"), Some("rpm"), Some("aarch64"), Some("x86_64")),
        };
        InstallMethodTraits {
            name,
            package_format,
            repository,
            aarch64_name,
            x86_64_name,
            is_native_package: matches!(self, Self::Deb | Self::Pacman | Self::Rpm),
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OsRelease {
    pub id: Option<String>,
    pub version_id: Option<String>,
}

/// The system, as far as it decides which releases can be installed on it.
#[derive(Clone, Debug)]
pub struct SystemDescription {
    pub install_method: InstallMethod,
    pub architecture: Architecture,
    pub os_release: OsRelease,
    /// The release of the distribution that built a native package, if the package names one.
    pub package_target: Option<OsRelease>,
    pub macos_version: Option<String>,
}

/// What only a call to the system, or the process itself, can tell. An empty string stands for what is not known.
pub struct SystemFacts<'a> {
    pub resource_root: &'a Path,
    /// The users that the running browser is installed for, if the system has a record of the installation. Only the
    /// Windows installer keeps one.
    pub installation_scope: Option<InstallationScope>,
    pub kernel_release: &'a str,
    pub macos_version: &'a str,
    pub windows_version: &'a str,
    /// The hypervisor on macOS, which names it through a system call.
    pub macos_virtual_machine: &'a str,
    pub logical_cpus: u64,
    pub memory_bytes: u64,
    pub ui_toolkit: &'a str,
    pub ui_toolkit_version: &'a str,
    pub ui_platform: &'a str,
}

/// The lines of a report about the system it came from, in their order, and the key of the field each is sent as.
pub const REPORTED_SYSTEM_FIELDS: [(&str, &str); 15] = [
    ("Kernel release", "kernel_release"),
    ("OS version", "os_version"),
    ("Distribution", "distribution"),
    ("C library", "c_library"),
    ("Install method", "install_method"),
    ("Package target", "package_target"),
    ("Flatpak runtime", "flatpak_runtime"),
    ("Container", "container"),
    ("Virtual machine", "virtual_machine"),
    ("Logical CPUs", "logical_cpus"),
    ("Memory", "memory"),
    ("Desktop", "desktop"),
    ("Session type", "session_type"),
    ("UI toolkit", "ui_toolkit"),
    ("UI platform", "ui_platform"),
];

/// The ASCII whitespace that AK trims.
pub(crate) fn trim_whitespace(text: &str) -> &str {
    text.trim_matches([' ', '\n', '\t', '\x0b', '\x0c', '\r'])
}

fn contains_ignoring_ascii_case(haystack: &str, lowercase_needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(lowercase_needle)
}

/// The contents of the file, if it can be read.
fn read_text(path: impl AsRef<Path>) -> Option<String> {
    let contents = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&contents).into_owned())
}

fn environment_variable(name: &str) -> String {
    env::var_os(name).map_or_else(String::new, |value| value.to_string_lossy().into_owned())
}

/// https://www.freedesktop.org/software/systemd/man/latest/os-release.html
pub fn parse_os_release(contents: &str) -> OsRelease {
    let mut result = OsRelease::default();
    for line in contents.lines().map(trim_whitespace) {
        if line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = ['"', '\'']
            .iter()
            .find_map(|&quote| value.strip_prefix(quote)?.strip_suffix(quote))
            .unwrap_or(value);
        match key {
            "ID" => result.id = Some(value.to_owned()),
            "VERSION_ID" => result.version_id = Some(value.to_owned()),
            _ => {}
        }
    }
    result
}

pub fn parse_package_format(contents: &str) -> Option<InstallMethod> {
    let format = trim_whitespace(contents);
    INSTALL_METHODS
        .into_iter()
        .find(|install_method| install_method.traits().package_format == Some(format))
}

/// The version if it is a number. Distributions number their releases, so a version that isn't a number is one of a
/// kind, such as a custom image's.
pub fn version_number_from(version: &str) -> Option<&str> {
    let is_number = version.starts_with(|character: char| character.is_ascii_digit())
        && version.bytes().all(|byte| byte.is_ascii_digit() || byte == b'.');
    is_number.then_some(version)
}

/// Only the runtimes Flatpaks are built on, at a numbered branch: anyone can install a runtime of their own.
pub fn flatpak_runtime_from(flatpak_info: &str) -> Option<String> {
    const KNOWN_RUNTIMES: [&str; 3] = ["org.freedesktop.Platform", "org.gnome.Platform", "org.kde.Platform"];

    let mut in_application_group = false;
    for line in flatpak_info.lines().map(trim_whitespace) {
        if line.starts_with('[') {
            in_application_group = line == "[Application]";
            continue;
        }
        if !in_application_group {
            continue;
        }
        let Some(runtime) = line.strip_prefix("runtime=") else {
            continue;
        };

        // A runtime is named runtime/NAME/ARCH/BRANCH, and a report gives the architecture already.
        let parts: Vec<_> = runtime.split('/').filter(|part| !part.is_empty()).collect();
        let ["runtime", name, _, branch] = parts[..] else {
            return None;
        };
        if !KNOWN_RUNTIMES.contains(&name) {
            return Some("other".to_owned());
        }
        return Some(format!("{name} {}", version_number_from(branch).unwrap_or("other")));
    }
    None
}

pub fn package_target_from(release: &OsRelease) -> Option<String> {
    let id = release.id.as_deref()?;
    match release.version_id.as_deref().and_then(version_number_from) {
        Some(version) => Some(format!("{id} {version}")),
        None => Some(id.to_owned()),
    }
}

/// Rounded to whole gibibytes, the way machines are sold.
pub fn describe_memory_size(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    let gibibytes = (bytes.saturating_add(GIB / 2) / GIB).max(1);
    format!("{gibibytes} GiB")
}

/// The hypervisor that the firmware of the machine names, if it names one.
pub fn hypervisor_from_dmi(sys_vendor: &str, product_name: &str) -> Option<&'static str> {
    const HYPERVISORS: [(&str, &str); 10] = [
        ("apple virtualization", "Apple Virtualization"),
        ("qemu", "QEMU"),
        ("kvm", "KVM"),
        ("vmware", "VMware"),
        ("virtualbox", "VirtualBox"),
        ("innotek", "VirtualBox"),
        ("parallels", "Parallels"),
        ("xen", "Xen"),
        ("bochs", "Bochs"),
        ("libkrun", "Libkrun"),
    ];
    for (mark, name) in HYPERVISORS {
        if contains_ignoring_ascii_case(sys_vendor, mark) || contains_ignoring_ascii_case(product_name, mark) {
            return Some(name);
        }
    }

    // Firmware can be given any vendor, so a machine that calls itself virtual is only reported as one.
    if !contains_ignoring_ascii_case(product_name, "virtual machine")
        && !contains_ignoring_ascii_case(product_name, "virtual platform")
    {
        return None;
    }
    if sys_vendor.to_ascii_lowercase().starts_with("microsoft") {
        return Some("Hyper-V");
    }
    Some("yes")
}

/// WSL 1's kernel release ends in "Microsoft". WSL 2's has "-microsoft-standard", and newer ones add "-WSL2".
pub fn is_wsl_kernel_release(release: &str) -> bool {
    contains_ignoring_ascii_case(release, "microsoft") || contains_ignoring_ascii_case(release, "wsl")
}

/// A display manager names the session, but one started another way, such as over a remote desktop, may say nothing, or
/// "tty" for the login it came from. What a browser connects to tells then.
pub fn session_type_from<'a>(xdg_session_type: &'a str, wayland_display: &str, x11_display: &str) -> Option<&'a str> {
    if matches!(xdg_session_type, "wayland" | "x11") {
        return Some(xdg_session_type);
    }
    if !wayland_display.is_empty() {
        return Some("wayland");
    }
    if !x11_display.is_empty() {
        return Some("x11");
    }
    matches!(xdg_session_type, "tty" | "mir" | "unspecified").then_some(xdg_session_type)
}

/// The desktops that the freedesktop.org menu specification registers, and compositors that name themselves the same
/// way. The variable can say anything, so any other name is reported as "other".
pub fn desktop_from(xdg_current_desktop: &str) -> String {
    #[rustfmt::skip]
    const KNOWN_DESKTOPS: [&str; 35] = [
        "Budgie", "Cinnamon", "COSMIC", "DDE", "Deepin", "EDE", "Endless", "Enlightenment", "GNOME", "GNOME-Classic",
        "GNOME-Flashback", "Hyprland", "i3", "KDE", "labwc", "Lomiri", "LXDE", "LXQt", "MATE", "niri", "Old", "Openbox",
        "Pantheon", "Phosh", "pop", "Razor", "river", "ROX", "sway", "TDE", "ubuntu", "Unity", "wayfire", "X-Cinnamon",
        "XFCE",
    ];

    let names: Vec<_> = xdg_current_desktop
        .split(':')
        .filter(|name| !name.is_empty())
        .map(|name| {
            KNOWN_DESKTOPS
                .into_iter()
                .find(|known| known.eq_ignore_ascii_case(name))
                .unwrap_or("other")
        })
        .collect();
    names.join(":")
}

/// The kinds of container that set the variable themselves. Any other value is reported as "other".
pub fn container_kind_from(container_variable: &str) -> Option<&'static str> {
    const KNOWN_CONTAINERS: [&str; 6] = ["docker", "lxc", "lxc-libvirt", "oci", "podman", "systemd-nspawn"];
    if container_variable.is_empty() {
        return None;
    }
    Some(
        KNOWN_CONTAINERS
            .into_iter()
            .find(|&known| known == container_variable)
            .unwrap_or("other"),
    )
}

pub fn current_install_method(resource_root: &Path, installation_scope: Option<InstallationScope>) -> InstallMethod {
    if cfg!(target_os = "macos") {
        return InstallMethod::AppBundle;
    }
    if cfg!(windows) {
        // The Windows installer keeps a record of every copy it installs. A copy without a record is a manual one.
        return match installation_scope {
            Some(_) => InstallMethod::Installer,
            None => InstallMethod::Manual,
        };
    }
    if Path::new("/.flatpak-info").exists() {
        return InstallMethod::Flatpak;
    }

    // The Linux packages say which kind they are in a file of their own, which an archive of the same build lacks.
    read_text(resource_root.join("package-format"))
        .and_then(|contents| parse_package_format(&contents))
        .unwrap_or(InstallMethod::Manual)
}

fn current_os_release(install_method: InstallMethod) -> OsRelease {
    let paths: &[&str] = match install_method {
        InstallMethod::AppBundle => &[],
        // A Flatpak's /etc describes its runtime. Flatpak shows the host's os-release at /run/host.
        InstallMethod::Flatpak => &["/run/host/os-release"],
        _ => &["/etc/os-release", "/usr/lib/os-release"],
    };
    paths
        .iter()
        .find_map(read_text)
        .map_or_else(OsRelease::default, |contents| parse_os_release(&contents))
}

impl SystemDescription {
    pub fn current(facts: &SystemFacts<'_>) -> Self {
        let install_method = current_install_method(facts.resource_root, facts.installation_scope);
        let package_target = install_method
            .traits()
            .is_native_package
            .then(|| read_text(facts.resource_root.join("package-target")))
            .flatten()
            .map(|target| parse_os_release(&target))
            .filter(|target| target.id.is_some());
        Self {
            install_method,
            architecture: Architecture::current(),
            os_release: current_os_release(install_method),
            package_target,
            macos_version: (!facts.macos_version.is_empty()).then(|| facts.macos_version.to_owned()),
        }
    }
}

/// Only the numeric release, never custom kernel build text.
fn kernel_release_number(release: &str) -> &str {
    release
        .find(|character: char| !character.is_ascii_digit() && character != '.')
        .map_or(release, |end| &release[..end])
}

/// Whatever produced a value, a report only carries it if it is short and in a plain alphabet.
fn is_reportable(value: &str) -> bool {
    const MAXIMUM_LENGTH: usize = 64;
    !value.is_empty()
        && value.len() <= MAXIMUM_LENGTH
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._:+~-".contains(&byte))
}

fn current_session_type() -> Option<String> {
    let xdg_session_type = environment_variable("XDG_SESSION_TYPE");
    // XQuartz sets DISPLAY, which says nothing of how the browser draws.
    let (wayland_display, x11_display) = if cfg!(target_os = "macos") {
        (String::new(), String::new())
    } else {
        (environment_variable("WAYLAND_DISPLAY"), environment_variable("DISPLAY"))
    };
    session_type_from(&xdg_session_type, &wayland_display, &x11_display).map(str::to_owned)
}

/// The system calls behind many C library functions differ between C libraries, and between versions of one. Empty if the
/// C library is not one of those that a report names.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn current_c_library() -> String {
    use std::ffi::{CStr, c_char};

    unsafe extern "C" {
        safe fn gnu_get_libc_version() -> *const c_char;
    }

    // SAFETY: The C library gives a string of its own, which lives as long as the process does.
    let version = unsafe { CStr::from_ptr(gnu_get_libc_version()) }.to_string_lossy();
    version_number_from(&version).map_or_else(|| "glibc".to_owned(), |version| format!("glibc {version}"))
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn current_c_library() -> String {
    if cfg!(all(target_os = "linux", target_env = "musl")) {
        "musl".to_owned()
    } else {
        String::new()
    }
}

/// What kind of container runs the browser, if any. Its os-release then describes the container, not the host.
fn current_container() -> Option<&'static str> {
    // Toolbox is built on Podman, so it is told apart first.
    [
        ("/run/.toolboxenv", "toolbox"),
        ("/run/.containerenv", "podman"),
        ("/.dockerenv", "docker"),
    ]
    .into_iter()
    .find_map(|(mark, name)| Path::new(mark).exists().then_some(name))
    .or_else(|| container_kind_from(&environment_variable("container")))
}

/// WSL's Hyper-V machine has no firmware tables to name it. Under a kernel built without WSL's release name, its init
/// still marks the programs it starts, and registers WSLInterop unless interop is turned off.
fn is_running_under_wsl(kernel_release: &str) -> bool {
    is_wsl_kernel_release(kernel_release)
        || env::var_os("WSL_DISTRO_NAME").is_some()
        || Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
}

/// The hypervisor by name where it says which it is, or whether there is one at all.
fn current_virtual_machine(facts: &SystemFacts<'_>) -> Option<&'static str> {
    if !cfg!(any(target_os = "linux", target_os = "android")) {
        return None;
    }
    if is_running_under_wsl(facts.kernel_release) {
        return Some("WSL");
    }

    let first_line = |path: &str| {
        let contents = read_text(path).unwrap_or_default();
        let line = contents.split('\n').find(|line| !line.is_empty());
        trim_whitespace(line.unwrap_or_default()).to_owned()
    };
    // Firmware on any architecture can name the machine, and does under the common hypervisors.
    if let Some(hypervisor) = hypervisor_from_dmi(
        &first_line("/sys/class/dmi/id/sys_vendor"),
        &first_line("/sys/class/dmi/id/product_name"),
    ) {
        return Some(hypervisor);
    }
    // QEMU's virt machine, started without firmware, describes itself in a device tree instead.
    if first_line("/proc/device-tree/compatible").contains("linux,dummy-virt") {
        return Some("QEMU");
    }
    if Path::new("/proc/device-tree/hypervisor").exists() {
        return Some("yes");
    }
    // An x86 processor says whether a hypervisor runs it. Other processors don't, so a report leaves it out.
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let cpu_info = read_text("/proc/cpuinfo")?;
    let flags = cpu_info.lines().find(|line| line.starts_with("flags"))?;
    Some(if flags.split(' ').any(|flag| flag == "hypervisor") {
        "yes"
    } else {
        "no"
    })
}

/// What a report says of the system it came from: the kind of installation it is, and nothing that tells one
/// installation apart from another of the same kind. Each line names a field and its value.
pub fn describe_system_for_report(facts: &SystemFacts<'_>) -> String {
    let system = SystemDescription::current(facts);
    let install_method = system.install_method.traits();
    let is_flatpak = system.install_method == InstallMethod::Flatpak;

    let os_version = system
        .macos_version
        .as_deref()
        .or(system.os_release.version_id.as_deref())
        .or(Some(facts.windows_version))
        .and_then(version_number_from)
        .map(str::to_owned);
    let package_target = system.package_target.as_ref().and_then(package_target_from);
    // A Flatpak is a container of its own, which its runtime describes.
    let flatpak_runtime = is_flatpak
        .then(|| flatpak_runtime_from(&read_text("/.flatpak-info")?))
        .flatten();
    let container = (!is_flatpak).then(current_container).flatten();
    let virtual_machine = if facts.macos_virtual_machine.is_empty() {
        current_virtual_machine(facts)
    } else {
        Some(facts.macos_virtual_machine)
    };
    let ui_toolkit = match version_number_from(facts.ui_toolkit_version) {
        Some(version) => format!("{} {version}", facts.ui_toolkit),
        None => facts.ui_toolkit.to_owned(),
    };

    // NB: These are in the order of the fields.
    let values: [Option<String>; REPORTED_SYSTEM_FIELDS.len()] = [
        Some(kernel_release_number(facts.kernel_release).to_owned()),
        os_version,
        system.os_release.id,
        Some(current_c_library()),
        Some(install_method.name.to_owned()),
        package_target,
        flatpak_runtime,
        container.map(str::to_owned),
        virtual_machine.map(str::to_owned),
        Some(facts.logical_cpus.to_string()),
        Some(describe_memory_size(facts.memory_bytes)),
        Some(desktop_from(&environment_variable("XDG_CURRENT_DESKTOP"))),
        current_session_type(),
        Some(ui_toolkit),
        Some(facts.ui_platform.to_owned()),
    ];
    REPORTED_SYSTEM_FIELDS
        .iter()
        .zip(&values)
        .filter_map(|((name, _), value)| {
            let value = trim_whitespace(value.as_deref()?);
            is_reportable(value).then(|| format!("{name}: {value}\n"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_release_gives_the_id_and_version_of_the_system() {
        let release = |id: Option<&str>, version_id: Option<&str>| OsRelease {
            id: id.map(str::to_owned),
            version_id: version_id.map(str::to_owned),
        };
        assert_eq!(
            parse_os_release(
                "# A comment\nNAME=\"Fedora Linux\"\nID=fedora\nVERSION_ID=44\n\
                 PRETTY_NAME=\"Fedora Linux 44 (Workstation Edition)\"\n"
            ),
            release(Some("fedora"), Some("44"))
        );
        assert_eq!(
            parse_os_release("ID='ubuntu'\nVERSION_ID=\"26.04\"\nVERSION_CODENAME=resolute\n"),
            release(Some("ubuntu"), Some("26.04"))
        );
        assert_eq!(parse_os_release("NAME=Something\n"), release(None, None));
        assert_eq!(
            parse_os_release("ID=\"\nVERSION_ID=''\n"),
            release(Some("\""), Some(""))
        );
    }

    #[test]
    fn a_package_names_its_format() {
        assert_eq!(parse_package_format("DEB\n"), Some(InstallMethod::Deb));
        assert_eq!(parse_package_format("RPM"), Some(InstallMethod::Rpm));
        assert_eq!(parse_package_format("pacman\n"), Some(InstallMethod::Pacman));
        assert_eq!(parse_package_format("AppImage\n"), Some(InstallMethod::AppImage));
        assert_eq!(parse_package_format("Flatpak\n"), None);
        assert_eq!(parse_package_format(""), None);
    }

    #[test]
    fn a_flatpak_names_its_runtime_and_branch() {
        let runtime = |info| flatpak_runtime_from(info);
        assert_eq!(
            runtime(
                "[Application]\nname=org.ladybird.Ladybird\nruntime=runtime/org.kde.Platform/x86_64/6.10\n\n\
                 [Instance]\nruntime=runtime/org.freedesktop.Platform/x86_64/25.08\n"
            )
            .as_deref(),
            Some("org.kde.Platform 6.10")
        );
        assert_eq!(
            runtime("[Application]\nruntime=runtime/org.kde.Platform/x86_64/alice-test\n").as_deref(),
            Some("org.kde.Platform other")
        );
        assert_eq!(
            runtime("[Application]\nruntime=runtime/com.example.Alice/x86_64/6.10\n").as_deref(),
            Some("other")
        );
        assert_eq!(
            runtime("[Instance]\nruntime=runtime/org.kde.Platform/x86_64/6.10\n"),
            None
        );
        assert_eq!(runtime("[Application]\nruntime=org.kde.Platform\n"), None);
        assert_eq!(runtime(""), None);
    }

    #[test]
    fn a_package_target_names_the_release_that_built_it() {
        let target = |text| package_target_from(&parse_os_release(text));
        assert_eq!(
            target("ID=ubuntu\nVERSION_ID=\"24.04\"\n").as_deref(),
            Some("ubuntu 24.04")
        );
        assert_eq!(target("ID=fedora\nVERSION_ID=44\n").as_deref(), Some("fedora 44"));
        assert_eq!(target("ID=ubuntu\nVERSION_ID=24.04-lab17\n").as_deref(), Some("ubuntu"));
        assert_eq!(target("ID=arch\n").as_deref(), Some("arch"));
        assert_eq!(target("VERSION_ID=24.04\n"), None);
        assert_eq!(target(""), None);
    }

    #[test]
    fn a_version_is_only_reported_as_a_number() {
        assert_eq!(version_number_from("26.04"), Some("26.04"));
        assert_eq!(version_number_from("44"), Some("44"));
        for version in ["26.04-lab17", "26.04-17", "alice", ".1", ""] {
            assert_eq!(version_number_from(version), None);
        }
        assert_eq!(kernel_release_number("6.17.0-29-generic"), "6.17.0");
        assert_eq!(kernel_release_number("25.1.0"), "25.1.0");
    }

    #[test]
    fn firmware_names_the_hypervisor_of_a_virtual_machine() {
        for (sys_vendor, product_name, hypervisor) in [
            ("Libkrun", "libkrun Virtual Machine", "Libkrun"),
            ("QEMU", "QEMU Virtual Machine", "QEMU"),
            ("QEMU", "Standard PC (Q35 + ICH9, 2009)", "QEMU"),
            (
                "Apple Inc.",
                "Apple Virtualization Generic Platform",
                "Apple Virtualization",
            ),
            ("VMware, Inc.", "VMware20,1", "VMware"),
            ("innotek GmbH", "VirtualBox", "VirtualBox"),
            (
                "Parallels International GmbH.",
                "Parallels ARM Virtual Machine",
                "Parallels",
            ),
            ("Microsoft Corporation", "Virtual Machine", "Hyper-V"),
            ("Vendor/Name", "Some Virtual Platform", "yes"),
            ("Alice Smith", "Custom Virtual Machine", "yes"),
            // Firmware spells names however it likes.
            ("qemu", "", "QEMU"),
            ("Some Vendor", "custom virtual machine", "yes"),
        ] {
            assert_eq!(hypervisor_from_dmi(sys_vendor, product_name), Some(hypervisor));
        }

        // A physical machine's vendor and model are never reported.
        assert_eq!(hypervisor_from_dmi("Microsoft Corporation", "Surface Laptop 5"), None);
        assert_eq!(hypervisor_from_dmi("LENOVO", "21HM"), None);
        assert_eq!(hypervisor_from_dmi("", ""), None);
    }

    #[test]
    fn wsl_is_known_by_its_kernel_release() {
        assert!(is_wsl_kernel_release("6.6.87.2-microsoft-standard-WSL2"));
        assert!(is_wsl_kernel_release("4.4.0-19041-Microsoft"));
        assert!(is_wsl_kernel_release("4.19.104-microsoft-standard"));
        assert!(is_wsl_kernel_release("6.6.87.2-custom-wsl2"));

        assert!(!is_wsl_kernel_release("6.12.10-arch1-1"));
        assert!(!is_wsl_kernel_release("6.8.0-1021-azure"));
        assert!(!is_wsl_kernel_release("6.6.87.2"));
    }

    #[test]
    fn a_session_without_a_type_is_named_by_its_display() {
        assert_eq!(session_type_from("wayland", "", ":0"), Some("wayland"));
        assert_eq!(session_type_from("x11", "wayland-0", ""), Some("x11"));
        assert_eq!(session_type_from("", "", ":0"), Some("x11"));
        assert_eq!(session_type_from("", "wayland-0", ":0"), Some("wayland"));
        assert_eq!(session_type_from("tty", "", ":0"), Some("x11"));
        assert_eq!(session_type_from("tty", "", ""), Some("tty"));
        assert_eq!(session_type_from("", "", ""), None);
        assert_eq!(session_type_from("Alice", "", ""), None);
    }

    #[test]
    fn a_desktop_or_container_is_named_only_from_known_names() {
        assert_eq!(desktop_from("ubuntu:GNOME"), "ubuntu:GNOME");
        assert_eq!(desktop_from("kde"), "KDE");
        assert_eq!(desktop_from("Alice-Smith"), "other");
        assert_eq!(desktop_from("ubuntu:Alice"), "ubuntu:other");
        assert_eq!(desktop_from(""), "");

        assert_eq!(container_kind_from("podman"), Some("podman"));
        assert_eq!(container_kind_from("Alice"), Some("other"));
        assert_eq!(container_kind_from(""), None);
    }

    #[test]
    fn memory_is_given_in_whole_gibibytes() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(describe_memory_size(16 * 1024 * MIB), "16 GiB");
        assert_eq!(describe_memory_size((15 * 1024 + 600) * MIB), "16 GiB");
        assert_eq!(describe_memory_size((24 * 1024 + 100) * MIB), "24 GiB");
        assert_eq!(describe_memory_size(300 * MIB), "1 GiB");
    }
}
