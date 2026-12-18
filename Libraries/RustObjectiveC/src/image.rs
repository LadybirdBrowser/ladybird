/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Frameworks and libraries that a process loads once it needs them, rather than as it starts, and the symbols that
//! each exports.
//!
//! Loading an Objective-C framework also registers its classes and protocols with the runtime. Nothing here unloads an
//! image again, as the runtime cannot let go of the classes of one, so an image stays loaded for as long as the process.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::NonNull;

// `RTLD_LAZY` and `RTLD_LOCAL` of <dlfcn.h> on macOS.
const RTLD_LAZY: c_int = 0x1;
const RTLD_LOCAL: c_int = 0x4;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// An image that this process loaded at run time, whose symbols are looked up through this rather than among those of
/// every image.
#[derive(Debug)]
pub struct LoadedImage(NonNull<c_void>);

// SAFETY: A handle that dlopen() answers may be used on any thread, and the image stays loaded.
unsafe impl Send for LoadedImage {}
// SAFETY: As above.
unsafe impl Sync for LoadedImage {}

impl LoadedImage {
    /// Loads the image at the path, such as the binary of a framework, along with the images it links, or answers the
    /// one that is loaded from there already. None where nothing can be loaded from the path.
    pub fn load(path: &CStr) -> Option<Self> {
        // SAFETY: The path is a C string. The initializers of the image and of those it links run, as they would had
        // the process linked them.
        NonNull::new(unsafe { dlopen(path.as_ptr(), RTLD_LAZY | RTLD_LOCAL) }).map(Self)
    }

    /// The address of a symbol that the image exports, or null where it exports none of the name.
    pub fn address_of_symbol(&self, name: &CStr) -> *mut c_void {
        // SAFETY: The handle is one that dlopen() answered, and the name is a C string.
        unsafe { dlsym(self.0.as_ptr(), name.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Class;

    #[test]
    fn loads_a_framework_and_finds_what_it_exports() {
        let core_media =
            LoadedImage::load(c"/System/Library/Frameworks/CoreMedia.framework/CoreMedia").expect("CoreMedia loads");
        assert!(!core_media.address_of_symbol(c"CMSampleBufferGetImageBuffer").is_null());
        assert!(
            core_media
                .address_of_symbol(c"LadybirdObjcTestSymbolThatNoImageExports")
                .is_null()
        );
    }

    #[test]
    fn loading_an_objective_c_framework_registers_its_classes() {
        let _core_location = LoadedImage::load(c"/System/Library/Frameworks/CoreLocation.framework/CoreLocation")
            .expect("CoreLocation loads");
        assert!(Class::named(c"CLLocation").is_some());
    }

    #[test]
    fn nothing_loads_from_a_path_without_an_image() {
        assert!(LoadedImage::load(c"/System/Library/Frameworks/LadybirdObjcTestMissing.framework/Missing").is_none());
    }
}
