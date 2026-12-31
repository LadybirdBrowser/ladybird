/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the build scripts of the workspace's crates share.

use std::env;
use std::error::Error;
use std::fs;
use std::path::{Component, Path, PathBuf};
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
        let compiles_to_bitcode = fs::read_to_string(build.path().join("build-vcpkg-variables.cmake"))
            .is_ok_and(|variables| variables.contains("set(LADYBIRD_VCPKG_LTO ON)"));
        for triplet in triplets.flatten() {
            if !triplet.file_name().to_str().is_some_and(is_triplet_for_target) {
                continue;
            }
            if let Some(path) = paths
                .iter()
                .map(|path| triplet.path().join(path))
                .find(|path| path.exists())
            {
                candidates.push((compiles_to_bitcode, path));
            }
        }
    }
    candidates.sort();
    candidates.into_iter().next().map(|(_, path)| path)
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

/// Makes the SQLite that the unit tests of a crate link by name available to them: the one the build system passes
/// in LADYBIRD_SQLITE_LIBRARY, or else the one that a build directory has, or else the system's.
pub fn find_sqlite_for_tests() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_SQLITE_LIBRARY");
    let library = env::var_os("LADYBIRD_SQLITE_LIBRARY").map(PathBuf::from).or_else(|| {
        find_in_vcpkg_dependencies(&[
            "lib/libsqlite3.so",
            "lib/libsqlite3.dylib",
            "lib/libsqlite3.a",
            "lib/sqlite3.lib",
        ])
    });
    if let Some(library) = library {
        place_library_for_tests(&library);
    }
}

/// Make libyuv and its JPEG dependency available to the capture helpers' unit tests.
pub fn find_libyuv_for_tests() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_LIBYUV_LIBRARY");
    let library = env::var_os("LADYBIRD_LIBYUV_LIBRARY").map(PathBuf::from).or_else(|| {
        find_in_vcpkg_dependencies(&["lib/libyuv.so", "lib/libyuv.dylib", "lib/libyuv.a", "lib/libyuv.lib"])
    });
    if let Some(library) = library {
        place_library_for_tests(&library);
        // libyuv loads the libjpeg beside it, which the system may not have.
        let libjpeg = library
            .with_file_name("libjpeg")
            .with_extension(library.extension().unwrap_or_default());
        if libjpeg.exists() {
            place_library_for_tests(&libjpeg);
        }
    }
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
    if kind == "static" && system_name == "harfbuzz" && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo::rustc-link-lib=framework=ApplicationServices");
    }
}

/// For a crate whose tests that call into C++ need its test-support feature: says so where LADYBIRD_BUILD_DIRECTORY is
/// set without it, which alone once had them link the libraries. NB: The variable isn't one to run the script again for,
/// so that a build that sets it, such as one of the tests, doesn't make cargo build the crate again.
pub fn warn_without_test_support() {
    if env::var_os("LADYBIRD_BUILD_DIRECTORY").is_some_and(|directory| !directory.is_empty()) {
        println!(
            "cargo::warning=LADYBIRD_BUILD_DIRECTORY is set, but the tests that call into C++ also need --features \
             test-support"
        );
    }
}

// The path that the environment variable holds, unless it is unset or empty.
pub fn non_empty_environment_path(name: &str) -> Option<PathBuf> {
    println!("cargo::rerun-if-env-changed={name}");
    env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
}

// The directory in a build directory that holds the shared libraries of the build. Its name depends on the system.
fn library_directory_of(build_directory: &Path) -> Option<PathBuf> {
    ["lib", "lib64"]
        .iter()
        .map(|name| build_directory.join(name))
        .find(|directory| has_lagom_library(directory, "ak"))
}

/// The build directory that the crate is built in, such as Build/release, if it is built in one with shared libraries.
pub fn find_build_directory() -> Option<PathBuf> {
    non_empty_environment_path("LADYBIRD_BUILD_DIRECTORY").or_else(|| {
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"))
            .ancestors()
            .find(|directory| library_directory_of(directory).is_some())
            .map(Path::to_path_buf)
    })
}

/// The directory that holds the shared libraries of the build that the crate is built in, if there is one.
pub fn find_library_directory() -> Option<PathBuf> {
    non_empty_environment_path("LADYBIRD_LIBRARY_DIRECTORY").or_else(|| library_directory_of(&find_build_directory()?))
}

/// Links liblagom-ak into the crate's unit tests, for crates that call functions of the ak crate that C++ implements.
pub fn link_ak_for_tests() {
    if let Some(library_directory) = find_library_directory() {
        link_lagom_libraries(&library_directory, &["ak"]);
    }
}

// Whether the directory holds the shared library of Ladybird's build that is named by what follows "liblagom-". On
// Windows, that is the import library that the linker reads, which is not in the directory of the DLL.
pub fn has_lagom_library(library_directory: &Path, library: &str) -> bool {
    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        return library_directory.join(format!("lagom-{library}.lib")).exists();
    }
    ["so", "dylib"].iter().any(|extension| {
        library_directory
            .join(format!("liblagom-{library}.{extension}"))
            .exists()
    })
}

/// Links the runtimes of the sanitizers that Ladybird's build uses into the binaries that cargo links for the crate.
/// Crates that link the shared libraries of the build need this, as those call into the runtimes without linking them.
pub fn link_sanitizer_runtimes() {
    println!("cargo::rerun-if-env-changed=LADYBIRD_SANITIZERS");
    if let Some(sanitizers) = env::var("LADYBIRD_SANITIZERS").ok().filter(|value| !value.is_empty()) {
        println!("cargo::rustc-link-arg=-fsanitize={sanitizers}");
    }
}

// Links the shared libraries of Ladybird's build in the directory, named by what follows "liblagom-", into the
// binaries that cargo links for the crate.
pub fn link_lagom_libraries(library_directory: &Path, libraries: &[&str]) {
    // Every crate depends on the ak crate, which calls into liblagom-ak. GNU ld does not find those symbols through
    // the libraries that need liblagom-ak themselves.
    let ak = (!libraries.contains(&"ak")).then_some(&"ak");
    let libraries = libraries.iter().chain(ak);

    if env::var("CARGO_CFG_WINDOWS").is_ok() {
        println!("cargo::rustc-link-search=native={}", library_directory.display());
        for library in libraries {
            println!("cargo::rustc-link-lib=dylib=lagom-{library}");
        }
        return;
    }

    link_sanitizer_runtimes();

    // Linked with rustc-link-lib, the libraries would also be linked into the binaries of the crates that depend on
    // this one, which have no rpath to find them.
    let linux = env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux");
    println!("cargo::rustc-link-arg=-L{}", library_directory.display());
    println!("cargo::rustc-link-arg=-Wl,-rpath,{}", library_directory.display());
    if linux {
        println!("cargo::rustc-link-arg=-Wl,--no-as-needed");
    }
    for library in libraries {
        println!("cargo::rustc-link-arg=-llagom-{library}");
    }
    if linux {
        println!("cargo::rustc-link-arg=-Wl,--as-needed");
    }
}

fn place(source: &Path, destination: &Path) {
    let _ = fs::remove_file(destination);
    #[cfg(unix)]
    let placed = std::os::unix::fs::symlink(source, destination);
    #[cfg(not(unix))]
    let placed = fs::copy(source, destination).map(|_| ());
    placed.unwrap_or_else(|error| panic!("Placing {} in {}: {error}", source.display(), destination.display()));
}

/// The interpreter selected by CMake, or the host's Python when running a build script on its own.
pub fn python_executable() -> PathBuf {
    non_empty_environment_path("LADYBIRD_PYTHON")
        .or_else(|| non_empty_environment_path("PYTHON"))
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into())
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

    let python = python_executable();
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

// AK::Optional is not trivial for calls under every C++ ABI: Apple clang returns it through memory, where Rust
// returns the matching #[repr(C)] struct in registers. Keep it out of extern "C" signatures; pass a plain
// #[repr(C)] struct and convert it to an Optional on the C++ side.
fn reject_optional_in_extern_c_signatures(header: &Path) {
    let text = std::fs::read_to_string(header).unwrap_or_default();
    for block in text.split("extern \"C\" {").skip(1) {
        let (signatures, _) = block.split_once("}  // extern \"C\"").unwrap_or((block, ""));
        if let Some(line) = signatures.lines().find(|line| line.contains("Optional<")) {
            panic!(
                "{}: AK::Optional in an extern \"C\" signature: {line}",
                header.display()
            );
        }
    }
}

/// Rejects a cell handle (GC::Ref, GC::Ptr or GC::Member) that a function signature or a callback takes or returns
/// by value. These are classes, which MSVC returns through a hidden pointer and C does not, so only a raw pointer to a
/// cell crosses between Rust and C++. A span of handles, a pointer to one and a field of a struct are only laid out.
fn reject_cell_handles_in_signatures(header: &Path) {
    let text = std::fs::read_to_string(header).unwrap_or_default();
    for line in text.lines() {
        let code = line.trim();
        if code.starts_with("//") || (code.ends_with(';') && !code.contains(['(', ')'])) {
            continue;
        }
        let mut rest = code;
        while let Some(start) = ["GC::Ref<", "GC::Ptr<", "GC::Member<", "Span<"]
            .iter()
            .filter_map(|handle| rest.find(handle).map(|index| (index, handle.len())))
            .min()
        {
            let (index, length) = start;
            let is_span = rest[index..].starts_with("Span<");
            let mut depth = 1;
            let mut end = index + length;
            for (offset, character) in rest[end..].char_indices() {
                match character {
                    '<' => depth += 1,
                    '>' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end += offset + 1;
                    break;
                }
            }
            assert!(
                is_span || rest[end..].trim_start().starts_with('*'),
                "{}: a cell handle by value in a signature: {line}",
                header.display()
            );
            rest = &rest[end..];
        }
    }
}

/// Reruns the build script when `path`, or any file or directory below it, changes.
pub fn rerun_if_changed_recursively(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        rerun_if_changed_recursively(&entry.path());
    }
}

/// Whether a header's sources failing to parse fails the build here, or is left for rustc to report.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SyntaxErrors {
    LeaveToRustc,
    Fail,
}

/// Writes the C++ header of the crate's sources to `header` in OUT_DIR, leaving syntax errors for rustc to report.
pub fn generate_crate_ffi_header(header: &str) -> Option<cbindgen::Bindings> {
    let crate_directory = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    generate_ffi_header_of_crate(&crate_directory, header)
}

/// Writes the C++ header of the sources of the crate in `crate_directory` to `header` in OUT_DIR, leaving syntax errors
/// for rustc to report.
pub fn generate_ffi_header_of_crate(crate_directory: &Path, header: &str) -> Option<cbindgen::Bindings> {
    for input in ["build.rs", "cbindgen.toml", "src"] {
        // NB: Cargo reruns a build script on every build when a path it was told to watch does not exist.
        let input = crate_directory.join(input);
        if input.exists() {
            rerun_if_changed_recursively(&input);
        }
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let builder = cbindgen::Builder::new()
        .with_config(cbindgen::Config::from_root_or_default(crate_directory))
        .with_crate(crate_directory);
    write_ffi_header(builder, &out_dir.join(header), SyntaxErrors::LeaveToRustc)
}

/// Writes the C++ header of `sources` to `header` in `out_dir`, leaving syntax errors in them for rustc to report.
pub fn generate_ffi_header(config: cbindgen::Config, sources: &[PathBuf], out_dir: &Path, header: &Path) {
    write_ffi_header(
        builder_of_sources(config, sources, out_dir),
        &out_dir.join(header),
        SyntaxErrors::LeaveToRustc,
    );
}

/// Writes the C++ header of `sources` to `header` in `out_dir`.
pub fn generate_ffi_header_strict(config: cbindgen::Config, sources: &[PathBuf], out_dir: &Path, header: &Path) {
    write_ffi_header(
        builder_of_sources(config, sources, out_dir),
        &out_dir.join(header),
        SyntaxErrors::Fail,
    );
}

fn builder_of_sources(config: cbindgen::Config, sources: &[PathBuf], out_dir: &Path) -> cbindgen::Builder {
    sources
        .iter()
        .fold(cbindgen::Builder::new().with_config(config), |builder, source| {
            builder.with_src(with_script_calls_as_extern_block(source, out_dir))
        })
}

/// The file that cbindgen reads for `source`. cbindgen does not see what a macro declares, so where the source declares
/// C++ functions with script_calls!, this is a copy that declares them in a plain extern block.
fn with_script_calls_as_extern_block(source: &Path, out_dir: &Path) -> PathBuf {
    const SCRIPT_CALLS: &str = "\nscript_calls! {\n";
    let Ok(text) = fs::read_to_string(source) else {
        return source.to_owned();
    };
    if !text.contains(SCRIPT_CALLS) {
        return source.to_owned();
    }
    let relative = source.components().filter(|part| matches!(part, Component::Normal(_)));
    let copy = out_dir.join("script_calls").join(relative.collect::<PathBuf>());
    fs::create_dir_all(copy.parent().expect("the copy is in a directory")).expect("create the directory of the copy");
    fs::write(&copy, text.replace(SCRIPT_CALLS, "\nunsafe extern \"C\" {\n")).expect("write the copy");
    copy
}

fn write_ffi_header(
    builder: cbindgen::Builder,
    header: &Path,
    syntax_errors: SyntaxErrors,
) -> Option<cbindgen::Bindings> {
    let bindings = match builder.generate() {
        Ok(bindings) => bindings,
        Err(cbindgen::Error::ParseSyntaxError { .. }) if syntax_errors == SyntaxErrors::LeaveToRustc => {
            // Do nothing, the build will fail later with a nicer error message when compiling with rustc
            return None;
        }
        Err(other) => panic!("{other:?}"),
    };
    bindings.write_to_file(header);
    reject_optional_in_extern_c_signatures(header);
    reject_cell_handles_in_signatures(header);
    Some(bindings)
}
