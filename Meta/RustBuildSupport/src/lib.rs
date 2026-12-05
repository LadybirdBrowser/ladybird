/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the build scripts of the workspace's crates share.

use std::env;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn source_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("the crate is two directories under the source root")
}

/// The minimum macOS version rustc builds the crate's own code for, which C++ or assembly built into it has to match.
pub fn macos_deployment_target() -> Option<String> {
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    if let Ok(target) = env::var("MACOSX_DEPLOYMENT_TARGET") {
        return Some(target);
    }
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let target = env::var("TARGET").ok()?;
    let output = Command::new(rustc)
        .args(["--print", "deployment-target", "--target", &target])
        .output()
        .ok()?;
    String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .strip_prefix("MACOSX_DEPLOYMENT_TARGET=")
        .map(str::to_string)
}

// The vcpkg triplets that hold libraries for the target, such as x64-linux-dynamic for x86_64 Linux.
fn is_triplet_for_target(triplet: &str) -> bool {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        Ok("arm") => "arm",
        Ok("riscv64") => "riscv64",
        _ => return false,
    };
    let os = match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => "osx".to_owned(),
        Ok(os) => os.to_owned(),
        Err(_) => return false,
    };
    triplet == format!("{arch}-{os}") || triplet.starts_with(&format!("{arch}-{os}-"))
}

/// The first of `paths` that the vcpkg dependencies of a build directory for the target have, such as Build/release.
pub fn find_in_vcpkg_dependencies(paths: &[&str]) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for build in fs::read_dir(source_root().join("Build")).ok()?.flatten() {
        let Ok(triplets) = fs::read_dir(build.path().join("vcpkg_installed")) else {
            continue;
        };
        for triplet in triplets.flatten() {
            if !triplet.file_name().to_str().is_some_and(is_triplet_for_target) {
                continue;
            }
            if let Some(path) = paths
                .iter()
                .map(|path| triplet.path().join(path))
                .find(|path| path.exists())
            {
                candidates.push(path);
            }
        }
    }
    candidates.sort();
    candidates.into_iter().next()
}

/// Places `library` and the files it loads at runtime where binaries that cargo runs find them.
pub fn place_library_for_tests(library: &Path) -> (&'static str, String) {
    println!("cargo::rerun-if-changed={}", library.display());

    let windows = env::var("CARGO_CFG_WINDOWS").is_ok();
    let file_name = library
        .file_name()
        .and_then(|name| name.to_str())
        .expect("library file name");
    let stem = file_name.split('.').next().expect("library name");
    let name = if windows {
        stem
    } else {
        stem.strip_prefix("lib").unwrap_or(stem)
    };
    let kind = if file_name.ends_with(".a") { "static" } else { "dylib" };

    // NB: Cargo only lets binaries it runs find shared libraries that are in its target directory, so the library
    //     and the files it loads from at runtime are linked or copied there.
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let directory = library.parent().expect("library directory");
    let mut runtime_directories = vec![directory.to_path_buf()];
    if windows && let Some(prefix) = directory.parent() {
        runtime_directories.push(prefix.join("bin"));
    }
    for runtime_directory in runtime_directories {
        let Ok(entries) = fs::read_dir(&runtime_directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let entry_name = entry.file_name();
            let Some(entry_name) = entry_name.to_str() else {
                continue;
            };
            if entry_name.starts_with(&format!("{stem}.")) || (windows && entry_name.starts_with(&format!("{stem}-"))) {
                println!("cargo::rerun-if-changed={}", entry.path().display());
                place(&entry.path(), &out_dir.join(entry_name));
            }
        }
    }
    // The linker looks for the library by its plain name, which the one picked may not have, such as libcrypto.so.3
    // with no libcrypto.so next to it.
    if !windows && kind == "dylib" {
        let extension = if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
            "dylib"
        } else {
            "so"
        };
        place(library, &out_dir.join(format!("{stem}.{extension}")));
    }
    println!("cargo::rustc-link-search=native={}", out_dir.display());
    (kind, name.to_owned())
}

/// Links the library `environment_variable` names, else one from vcpkg, else the system's, into binaries cargo runs.
pub fn link_library_for_tests(environment_variable: &str, vcpkg_paths: &[&str], system_name: &str) {
    println!("cargo::rerun-if-env-changed={environment_variable}");
    let library = env::var_os(environment_variable)
        .map(PathBuf::from)
        .or_else(|| find_in_vcpkg_dependencies(vcpkg_paths));
    let Some(library) = library else {
        println!("cargo::rustc-link-lib=dylib={system_name}");
        return;
    };
    let (kind, name) = place_library_for_tests(&library);
    println!("cargo::rustc-link-lib={kind}={name}");
}

fn place(source: &Path, destination: &Path) {
    let _ = fs::remove_file(destination);
    #[cfg(unix)]
    let placed = std::os::unix::fs::symlink(source, destination);
    #[cfg(not(unix))]
    let placed = fs::copy(source, destination).map(|_| ());
    placed.unwrap_or_else(|error| panic!("Placing {} in {}: {error}", source.display(), destination.display()));
}

/// Generates the Rust module of each IPC definition, from `(definition, module)` pairs.
pub fn generate_ipc_rust_modules(
    definitions: impl IntoIterator<Item = (PathBuf, PathBuf)>,
) -> Result<(), Box<dyn Error>> {
    let generator = source_root().join("Meta/Generators/generate_ipc_definitions.py");
    println!("cargo:rerun-if-changed={}", generator.display());
    // NB: The generator imports these from Meta/Utils.
    for module in ["lexer.py", "utils.py"] {
        println!(
            "cargo:rerun-if-changed={}",
            source_root().join("Meta/Utils").join(module).display()
        );
    }

    println!("cargo:rerun-if-env-changed=PYTHON");
    let python = env::var_os("PYTHON").unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    for (definition, module) in definitions {
        println!("cargo:rerun-if-changed={}", definition.display());
        let status = Command::new(&python)
            .arg(&generator)
            .arg("--input")
            .arg(&definition)
            .arg("--rust-output")
            .arg(&module)
            .status()?;
        if !status.success() {
            return Err(format!("IPC generator failed for {}", definition.display()).into());
        }
    }
    Ok(())
}
