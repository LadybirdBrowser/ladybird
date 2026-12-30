/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the backend reaches of libpipewire-0.3. The backend loads the library as it is created rather than having the
//! process link it, so that a server with synthetic sources never loads it, and one on a system without PipeWire has no
//! way to capture. The structs are laid out as PipeWire's headers lay them out, and what those headers do in inline
//! functions, the functions here do.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr::{null, null_mut};

const LIBRARY_NAME: &CStr = c"libpipewire-0.3.so.0";

// RTLD_NOW and RTLD_NOLOAD of <dlfcn.h>.
const RTLD_NOW: c_int = 2;
const RTLD_NOLOAD: c_int = 4;

/// The start of `struct dl_phdr_info` of <link.h>, which is all that is read of it.
#[repr(C)]
struct LoadedObjectInfo {
    address: usize,
    name: *const c_char,
}

type LoadedObjectCallback = unsafe extern "C" fn(info: *mut LoadedObjectInfo, size: usize, data: *mut c_void) -> c_int;

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn dl_iterate_phdr(callback: LoadedObjectCallback, data: *mut c_void) -> c_int;
}

macro_rules! opaque_types {
    ($($name:ident),* $(,)?) => {
        $(
            #[repr(C)]
            pub struct $name {
                _private: [u8; 0],
            }
        )*
    };
}

opaque_types!(
    PwMainLoop,
    PwLoop,
    PwContext,
    PwThreadLoop,
    PwProperties,
    PwCore,
    PwStream,
    SpaHandle,
    SpaPod,
);

// From <pipewire/stream.h> and <spa/utils/defs.h>.
pub const PW_VERSION_STREAM_EVENTS: u32 = 2;
pub const PW_DIRECTION_INPUT: c_int = 0;
pub const PW_STREAM_FLAG_AUTOCONNECT: u32 = 0x1;
pub const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 0x4;
pub const PW_STREAM_FLAG_DONT_RECONNECT: u32 = 0x80;

/// `struct spa_list` of <spa/utils/list.h>.
#[repr(C)]
pub struct SpaList {
    next: *mut SpaList,
    prev: *mut SpaList,
}

/// `struct spa_callbacks` of <spa/utils/hook.h>.
#[repr(C)]
pub struct SpaCallbacks {
    funcs: *const c_void,
    data: *mut c_void,
}

/// `struct spa_hook` of <spa/utils/hook.h>, which PipeWire links into the list of the listeners of an object.
#[repr(C)]
pub struct SpaHook {
    link: SpaList,
    callbacks: SpaCallbacks,
    removed: Option<unsafe extern "C" fn(hook: *mut SpaHook)>,
    private: *mut c_void,
}

impl Default for SpaHook {
    fn default() -> Self {
        Self {
            link: SpaList {
                next: null_mut(),
                prev: null_mut(),
            },
            callbacks: SpaCallbacks {
                funcs: null(),
                data: null_mut(),
            },
            removed: None,
            private: null_mut(),
        }
    }
}

/// Unlinks a hook from the listeners that it was added to, as `spa_hook_remove()` of <spa/utils/hook.h> does.
///
/// # Safety
///
/// The hook must be one that PipeWire added to the listeners of an object that is still there, or one that was never
/// added, and the loop of the object must be locked.
pub unsafe fn remove_hook(hook: *mut SpaHook) {
    // SAFETY: The caller says so, and a hook that was added is linked between two others in a list.
    unsafe {
        let link = &raw mut (*hook).link;
        if !(*link).prev.is_null() {
            (*(*link).prev).next = (*link).next;
            (*(*link).next).prev = (*link).prev;
        }
        if let Some(removed) = (*hook).removed {
            removed(hook);
        }
    }
}

type UnusedEvent = Option<unsafe extern "C" fn()>;

/// `struct pw_stream_events` of <pipewire/stream.h>, of version 2.
#[repr(C)]
pub struct PwStreamEvents {
    pub version: u32,
    pub destroy: UnusedEvent,
    pub state_changed: Option<unsafe extern "C" fn(data: *mut c_void, old: c_int, state: c_int, error: *const c_char)>,
    pub control_info: UnusedEvent,
    pub io_changed: UnusedEvent,
    pub param_changed: Option<unsafe extern "C" fn(data: *mut c_void, id: u32, param: *const SpaPod)>,
    pub add_buffer: UnusedEvent,
    pub remove_buffer: UnusedEvent,
    pub process: Option<unsafe extern "C" fn(data: *mut c_void)>,
    pub drained: UnusedEvent,
    pub command: UnusedEvent,
    pub trigger_done: UnusedEvent,
}

/// `struct pw_buffer` of <pipewire/stream.h>.
#[repr(C)]
pub struct PwBuffer {
    pub buffer: *mut SpaBuffer,
    pub user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
    pub time: u64,
}

/// `struct spa_buffer` of <spa/buffer/buffer.h>.
#[repr(C)]
pub struct SpaBuffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut SpaMeta,
    pub datas: *mut SpaData,
}

/// `struct spa_meta` of <spa/buffer/meta.h>.
#[repr(C)]
pub struct SpaMeta {
    pub meta_type: u32,
    pub size: u32,
    pub data: *mut c_void,
}

/// `struct spa_data` of <spa/buffer/buffer.h>.
#[repr(C)]
pub struct SpaData {
    pub data_type: u32,
    pub flags: u32,
    pub fd: i64,
    pub map_offset: u32,
    pub max_size: u32,
    pub data: *mut c_void,
    pub chunk: *mut SpaChunk,
}

/// `struct spa_chunk` of <spa/buffer/buffer.h>.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpaChunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

/// `struct spa_meta_header` of <spa/buffer/meta.h>.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpaMetaHeader {
    pub flags: u32,
    pub offset: u32,
    pub pts: i64,
    pub dts_offset: i64,
    pub seq: u64,
}

/// `struct spa_meta_region` of <spa/buffer/meta.h>: a `struct spa_point` and a `struct spa_rectangle`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SpaMetaRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The metadata of the type of a buffer, as `spa_buffer_find_meta_data()` of <spa/buffer/buffer.h> finds it: its data,
/// if the buffer has it and it is at least as large as `T`.
///
/// # Safety
///
/// The buffer must be one that PipeWire lends the caller, and the data lives for as long as the loan.
pub unsafe fn find_metadata<T: Copy>(buffer: *const SpaBuffer, meta_type: u32) -> Option<T> {
    // SAFETY: The caller lends a buffer, whose metadata is an array of `n_metas`.
    unsafe {
        let count = usize::try_from((*buffer).n_metas).ok()?;
        if count == 0 || (*buffer).metas.is_null() {
            return None;
        }
        let metas = ak::slice_from_raw_parts((*buffer).metas.cast_const(), count);
        let meta = metas.iter().find(|meta| meta.meta_type == meta_type)?;
        let is_large_enough = usize::try_from(meta.size).is_ok_and(|size| size >= size_of::<T>());
        (is_large_enough && !meta.data.is_null()).then(|| meta.data.cast::<T>().read_unaligned())
    }
}

/// `struct spa_dict_item` of <spa/utils/dict.h>.
#[repr(C)]
struct SpaDictItem {
    key: *const c_char,
    value: *const c_char,
}

/// `struct spa_dict` of <spa/utils/dict.h>.
#[repr(C)]
pub struct SpaDict {
    flags: u32,
    n_items: u32,
    items: *const SpaDictItem,
}

/// Calls the function with a dictionary of the keys and values, which lives for the call.
pub fn with_dictionary<R>(entries: &[(&CStr, &CStr)], function: impl FnOnce(*const SpaDict) -> R) -> R {
    let items: Vec<SpaDictItem> = entries
        .iter()
        .map(|(key, value)| SpaDictItem {
            key: key.as_ptr(),
            value: value.as_ptr(),
        })
        .collect();
    let dictionary = SpaDict {
        flags: 0,
        n_items: u32::try_from(items.len()).unwrap_or(0),
        items: items.as_ptr(),
    };
    function(&raw const dictionary)
}

fn last_loader_error() -> String {
    // SAFETY: dlerror() answers null or a C string that lives until the next call into the loader on this thread.
    let error = unsafe { dlerror() };
    if error.is_null() {
        return "unknown error".to_string();
    }
    // SAFETY: As above.
    unsafe { CStr::from_ptr(error) }.to_string_lossy().into_owned()
}

/// The function of the library with the name.
///
/// # Safety
///
/// `F` must be the type of a pointer to a function that is declared as the library declares that function.
unsafe fn function<F: Copy>(library: *mut c_void, name: &CStr) -> Result<F, String> {
    // SAFETY: The library is one that dlopen() answered, and the name is a C string.
    let address = unsafe { dlsym(library, name.as_ptr()) };
    if address.is_null() || size_of::<F>() != size_of::<*mut c_void>() {
        return Err(format!("{} is missing", name.to_string_lossy()));
    }
    // SAFETY: The caller says that F is the type of a pointer to the function, which is as large as an address.
    Ok(unsafe { std::mem::transmute_copy::<*mut c_void, F>(&address) })
}

/// The functions of the library, which stays loaded for as long as the process.
pub struct PipeWire {
    pub init: unsafe extern "C" fn(argc: *mut c_int, argv: *mut *mut *mut c_char),
    pub main_loop_new: unsafe extern "C" fn(properties: *const SpaDict) -> *mut PwMainLoop,
    pub main_loop_get_loop: unsafe extern "C" fn(main_loop: *mut PwMainLoop) -> *mut PwLoop,
    pub main_loop_destroy: unsafe extern "C" fn(main_loop: *mut PwMainLoop),
    pub context_new: unsafe extern "C" fn(
        main_loop: *mut PwLoop,
        properties: *mut PwProperties,
        user_data_size: usize,
    ) -> *mut PwContext,
    pub context_destroy: unsafe extern "C" fn(context: *mut PwContext),
    pub context_load_spa_handle: unsafe extern "C" fn(
        context: *mut PwContext,
        factory_name: *const c_char,
        info: *const SpaDict,
    ) -> *mut SpaHandle,
    pub unload_spa_handle: unsafe extern "C" fn(handle: *mut SpaHandle) -> c_int,
    pub thread_loop_new: unsafe extern "C" fn(name: *const c_char, properties: *const SpaDict) -> *mut PwThreadLoop,
    pub thread_loop_destroy: unsafe extern "C" fn(thread_loop: *mut PwThreadLoop),
    pub thread_loop_get_loop: unsafe extern "C" fn(thread_loop: *mut PwThreadLoop) -> *mut PwLoop,
    pub thread_loop_start: unsafe extern "C" fn(thread_loop: *mut PwThreadLoop) -> c_int,
    pub thread_loop_lock: unsafe extern "C" fn(thread_loop: *mut PwThreadLoop),
    pub thread_loop_unlock: unsafe extern "C" fn(thread_loop: *mut PwThreadLoop),
    pub properties_new_dict: unsafe extern "C" fn(dictionary: *const SpaDict) -> *mut PwProperties,
    pub context_connect_fd: unsafe extern "C" fn(
        context: *mut PwContext,
        fd: c_int,
        properties: *mut PwProperties,
        user_data_size: usize,
    ) -> *mut PwCore,
    pub core_disconnect: unsafe extern "C" fn(core: *mut PwCore) -> c_int,
    pub stream_new:
        unsafe extern "C" fn(core: *mut PwCore, name: *const c_char, properties: *mut PwProperties) -> *mut PwStream,
    pub stream_destroy: unsafe extern "C" fn(stream: *mut PwStream),
    pub stream_add_listener: unsafe extern "C" fn(
        stream: *mut PwStream,
        listener: *mut SpaHook,
        events: *const PwStreamEvents,
        data: *mut c_void,
    ),
    pub stream_connect: unsafe extern "C" fn(
        stream: *mut PwStream,
        direction: c_int,
        target_id: u32,
        flags: u32,
        params: *mut *const SpaPod,
        param_count: u32,
    ) -> c_int,
    pub stream_update_params:
        unsafe extern "C" fn(stream: *mut PwStream, params: *mut *const SpaPod, param_count: u32) -> c_int,
    pub stream_dequeue_buffer: unsafe extern "C" fn(stream: *mut PwStream) -> *mut PwBuffer,
    pub stream_queue_buffer: unsafe extern "C" fn(stream: *mut PwStream, buffer: *mut PwBuffer) -> c_int,
}

impl PipeWire {
    /// Loads the library, which is never unloaded, so that what this answers lives for as long as the process.
    pub fn load() -> Result<&'static Self, String> {
        // SAFETY: The name is a C string. The initializers of the library and of those it links run, as they would had
        // the process linked them.
        let library = unsafe { dlopen(LIBRARY_NAME.as_ptr(), RTLD_NOW) };
        if library.is_null() {
            return Err(format!(
                "Could not load {}: {}",
                LIBRARY_NAME.to_string_lossy(),
                last_loader_error()
            ));
        }
        // SAFETY: Each field is declared as <pipewire/pipewire.h> and the headers it includes declare its function.
        let pipewire = unsafe {
            Self {
                init: function(library, c"pw_init")?,
                main_loop_new: function(library, c"pw_main_loop_new")?,
                main_loop_get_loop: function(library, c"pw_main_loop_get_loop")?,
                main_loop_destroy: function(library, c"pw_main_loop_destroy")?,
                context_new: function(library, c"pw_context_new")?,
                context_destroy: function(library, c"pw_context_destroy")?,
                context_load_spa_handle: function(library, c"pw_context_load_spa_handle")?,
                unload_spa_handle: function(library, c"pw_unload_spa_handle")?,
                thread_loop_new: function(library, c"pw_thread_loop_new")?,
                thread_loop_destroy: function(library, c"pw_thread_loop_destroy")?,
                thread_loop_get_loop: function(library, c"pw_thread_loop_get_loop")?,
                thread_loop_start: function(library, c"pw_thread_loop_start")?,
                thread_loop_lock: function(library, c"pw_thread_loop_lock")?,
                thread_loop_unlock: function(library, c"pw_thread_loop_unlock")?,
                properties_new_dict: function(library, c"pw_properties_new_dict")?,
                context_connect_fd: function(library, c"pw_context_connect_fd")?,
                core_disconnect: function(library, c"pw_core_disconnect")?,
                stream_new: function(library, c"pw_stream_new")?,
                stream_destroy: function(library, c"pw_stream_destroy")?,
                stream_add_listener: function(library, c"pw_stream_add_listener")?,
                stream_connect: function(library, c"pw_stream_connect")?,
                stream_update_params: function(library, c"pw_stream_update_params")?,
                stream_dequeue_buffer: function(library, c"pw_stream_dequeue_buffer")?,
                stream_queue_buffer: function(library, c"pw_stream_queue_buffer")?,
            }
        };
        Ok(Box::leak(Box::new(pipewire)))
    }

    /// Properties of the keys and values, for whatever takes them to own.
    pub fn properties(&self, entries: &[(&CStr, &CStr)]) -> *mut PwProperties {
        // SAFETY: The dictionary lives for the call, which copies it.
        with_dictionary(entries, |dictionary| unsafe { (self.properties_new_dict)(dictionary) })
    }

    /// # Safety
    /// The loop must be alive, must not run yet, and must outlive the context.
    pub unsafe fn create_context(&self, main_loop: *mut PwLoop) -> *mut PwContext {
        // Locked memory and real-time priority are of no use here, and the sandbox allows neither. And the module for
        // real-time priority starts a thread.
        let properties = self.properties(&[(c"mem.allow-mlock", c"false"), (c"module.rt", c"false")]);
        if properties.is_null() {
            return null_mut();
        }
        // SAFETY: The caller gave a live loop, and the context takes the properties.
        unsafe { (self.context_new)(main_loop, properties, 0) }
    }

    /// Sets the library up, and loads the modules of PipeWire and the plugins of SPA that streams of video need, which
    /// it would otherwise load once a stream connects. Called on the main thread before the sandbox applies, as the
    /// sandbox must be on before a second thread exists, and refuses loading afterwards. No thread starts here: the
    /// modules are loaded with a context on a loop that never runs, and the libraries stay loaded once it is gone.
    pub fn preload(&self) {
        // SAFETY: The library takes no arguments, and the loop and the context are destroyed here before anything else
        // reaches them.
        unsafe {
            (self.init)(null_mut(), null_mut());
            let main_loop = (self.main_loop_new)(null());
            let context = if main_loop.is_null() {
                null_mut()
            } else {
                self.create_context((self.main_loop_get_loop)(main_loop))
            };
            if context.is_null() {
                ak::warnln!(
                    "ScreenCaptureServer: Could not load PipeWire's modules: {}",
                    std::io::Error::last_os_error()
                );
            }
            // NB: A stream of video is wrapped in a converter, which is a plugin that is first loaded when a stream
            //     connects. A plugin is handed a data loop, whose thread would start, unless it is to run in the main
            //     loop. Before PipeWire 1.2, which knows no loop class, the context already started that thread, and
            //     destroying the context stops it.
            let mut plugins = Vec::new();
            if !context.is_null() {
                with_dictionary(&[(c"node.loop.class", c"main")], |in_main_loop| {
                    for factory in [c"video.convert", c"video.convert.dummy"] {
                        let plugin = (self.context_load_spa_handle)(context, factory.as_ptr(), in_main_loop);
                        if !plugin.is_null() {
                            plugins.push(plugin);
                        }
                    }
                });
            }
            keep_loaded_libraries();
            for plugin in plugins {
                (self.unload_spa_handle)(plugin);
            }
            if !context.is_null() {
                (self.context_destroy)(context);
            }
            if !main_loop.is_null() {
                (self.main_loop_destroy)(main_loop);
            }
        }
    }
}

/// Takes a reference to every library that is loaded by path, so that those who loaded them cannot unload them.
fn keep_loaded_libraries() {
    unsafe extern "C" fn keep(info: *mut LoadedObjectInfo, _: usize, _: *mut c_void) -> c_int {
        // SAFETY: The loader describes a loaded object for the call, whose name is null or a C string.
        unsafe {
            let name = (*info).name;
            if !name.is_null() && *name == b'/' as c_char {
                dlopen(name, RTLD_NOW | RTLD_NOLOAD);
            }
        }
        0
    }
    // SAFETY: The callback only reads what the loader describes.
    unsafe { dl_iterate_phdr(keep, null_mut()) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;

    #[cfg(target_os = "linux")]
    #[test]
    fn preload_never_falls_back_to_the_default_context_properties() {
        thread_local! {
            static PROPERTIES: std::cell::RefCell<Vec<(String, String)>> = const { std::cell::RefCell::new(Vec::new()) };
            static CREATED_CONTEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }

        unsafe extern "C" fn record_properties(dictionary: *const SpaDict) -> *mut PwProperties {
            // SAFETY: with_dictionary keeps the items and their C strings alive for this call.
            unsafe {
                for item in std::slice::from_raw_parts((*dictionary).items, (*dictionary).n_items as usize) {
                    let key = CStr::from_ptr(item.key).to_string_lossy().into_owned();
                    let value = CStr::from_ptr(item.value).to_string_lossy().into_owned();
                    PROPERTIES.with_borrow_mut(|entries| entries.push((key, value)));
                }
            }
            null_mut()
        }

        unsafe extern "C" fn record_context(_: *mut PwLoop, _: *mut PwProperties, _: usize) -> *mut PwContext {
            CREATED_CONTEXT.set(true);
            null_mut()
        }

        let pipewire = PipeWire {
            properties_new_dict: record_properties,
            context_new: record_context,
            ..*PipeWire::load().unwrap()
        };
        pipewire.preload();
        assert!(!CREATED_CONTEXT.get());
        PROPERTIES.with_borrow(|entries| {
            for (key, value) in [("module.rt", "false"), ("mem.allow-mlock", "false")] {
                assert!(entries.contains(&(key.to_owned(), value.to_owned())));
            }
        });
    }

    // The sizes and offsets of PipeWire 1.6.8's headers on 64-bit Linux, as a C program printed them.
    #[test]
    fn structs_are_laid_out_as_pipewire_lays_them_out() {
        assert_eq!(size_of::<SpaHook>(), 48);
        assert_eq!(offset_of!(SpaHook, link), 0);
        assert_eq!(offset_of!(SpaHook, callbacks), 16);
        assert_eq!(offset_of!(SpaHook, removed), 32);
        assert_eq!(offset_of!(SpaHook, private), 40);
        assert_eq!(size_of::<SpaList>(), 16);
        assert_eq!(offset_of!(SpaList, prev), 8);
        assert_eq!(size_of::<SpaCallbacks>(), 16);

        assert_eq!(size_of::<PwStreamEvents>(), 96);
        assert_eq!(offset_of!(PwStreamEvents, version), 0);
        assert_eq!(offset_of!(PwStreamEvents, destroy), 8);
        assert_eq!(offset_of!(PwStreamEvents, state_changed), 16);
        assert_eq!(offset_of!(PwStreamEvents, control_info), 24);
        assert_eq!(offset_of!(PwStreamEvents, io_changed), 32);
        assert_eq!(offset_of!(PwStreamEvents, param_changed), 40);
        assert_eq!(offset_of!(PwStreamEvents, add_buffer), 48);
        assert_eq!(offset_of!(PwStreamEvents, remove_buffer), 56);
        assert_eq!(offset_of!(PwStreamEvents, process), 64);
        assert_eq!(offset_of!(PwStreamEvents, drained), 72);
        assert_eq!(offset_of!(PwStreamEvents, command), 80);
        assert_eq!(offset_of!(PwStreamEvents, trigger_done), 88);

        assert_eq!(size_of::<PwBuffer>(), 40);
        assert_eq!(offset_of!(PwBuffer, buffer), 0);
        assert_eq!(offset_of!(PwBuffer, time), 32);

        assert_eq!(size_of::<SpaBuffer>(), 24);
        assert_eq!(offset_of!(SpaBuffer, n_datas), 4);
        assert_eq!(offset_of!(SpaBuffer, metas), 8);
        assert_eq!(offset_of!(SpaBuffer, datas), 16);

        assert_eq!(size_of::<SpaMeta>(), 16);
        assert_eq!(offset_of!(SpaMeta, size), 4);
        assert_eq!(offset_of!(SpaMeta, data), 8);

        assert_eq!(size_of::<SpaData>(), 40);
        assert_eq!(offset_of!(SpaData, flags), 4);
        assert_eq!(offset_of!(SpaData, fd), 8);
        assert_eq!(offset_of!(SpaData, map_offset), 16);
        assert_eq!(offset_of!(SpaData, max_size), 20);
        assert_eq!(offset_of!(SpaData, data), 24);
        assert_eq!(offset_of!(SpaData, chunk), 32);

        assert_eq!(size_of::<SpaChunk>(), 16);
        assert_eq!(offset_of!(SpaChunk, size), 4);
        assert_eq!(offset_of!(SpaChunk, stride), 8);
        assert_eq!(offset_of!(SpaChunk, flags), 12);

        assert_eq!(size_of::<SpaMetaHeader>(), 32);
        assert_eq!(offset_of!(SpaMetaHeader, offset), 4);
        assert_eq!(offset_of!(SpaMetaHeader, pts), 8);
        assert_eq!(offset_of!(SpaMetaHeader, dts_offset), 16);
        assert_eq!(offset_of!(SpaMetaHeader, seq), 24);

        assert_eq!(size_of::<SpaMetaRegion>(), 16);
        assert_eq!(offset_of!(SpaMetaRegion, y), 4);
        assert_eq!(offset_of!(SpaMetaRegion, width), 8);
        assert_eq!(offset_of!(SpaMetaRegion, height), 12);

        assert_eq!(size_of::<SpaDict>(), 16);
        assert_eq!(offset_of!(SpaDict, n_items), 4);
        assert_eq!(offset_of!(SpaDict, items), 8);
        assert_eq!(size_of::<SpaDictItem>(), 16);
        assert_eq!(offset_of!(SpaDictItem, value), 8);
    }

    #[test]
    fn metadata_sizes_are_those_that_the_stream_asks_for() {
        use crate::pipewire::pods::{META_HEADER_SIZE, META_REGION_SIZE};
        assert_eq!(size_of::<SpaMetaHeader>(), META_HEADER_SIZE as usize);
        assert_eq!(size_of::<SpaMetaRegion>(), META_REGION_SIZE as usize);
    }

    #[test]
    fn a_removed_hook_leaves_the_others_linked() {
        let mut head = SpaList {
            next: null_mut(),
            prev: null_mut(),
        };
        let mut hooks: [SpaHook; 2] = Default::default();
        let head_link = &raw mut head;
        let first = &raw mut hooks[0].link;
        let second = &raw mut hooks[1].link;
        // SAFETY: The list and the hooks live for the test.
        unsafe {
            (*head_link).next = first;
            (*head_link).prev = second;
            (*first).prev = head_link;
            (*first).next = second;
            (*second).prev = first;
            (*second).next = head_link;
            remove_hook(&raw mut hooks[0]);
            assert_eq!((*head_link).next, second);
            assert_eq!((*second).prev, head_link);
            // A hook that was never added is left as it is.
            let mut never_added = SpaHook::default();
            remove_hook(&raw mut never_added);
            assert!(never_added.link.next.is_null());
        }
    }

    #[test]
    fn metadata_is_found_by_type_and_size() {
        let header = SpaMetaHeader {
            flags: 0,
            offset: 0,
            pts: 42,
            dts_offset: 0,
            seq: 7,
        };
        let crop = SpaMetaRegion {
            x: 1,
            y: 2,
            width: 3,
            height: 4,
        };
        let mut metas = [
            SpaMeta {
                meta_type: 2,
                size: 8,
                data: (&raw const crop).cast_mut().cast(),
            },
            SpaMeta {
                meta_type: 1,
                size: 32,
                data: (&raw const header).cast_mut().cast(),
            },
        ];
        let buffer = SpaBuffer {
            n_metas: 2,
            n_datas: 0,
            metas: metas.as_mut_ptr(),
            datas: null_mut(),
        };
        // SAFETY: The buffer and its metadata live for the test.
        unsafe {
            assert_eq!(
                find_metadata::<SpaMetaHeader>(&raw const buffer, 1).map(|header| header.pts),
                Some(42)
            );
            // Metadata that is smaller than its type is not read.
            assert!(find_metadata::<SpaMetaRegion>(&raw const buffer, 2).is_none());
            assert!(find_metadata::<SpaMetaRegion>(&raw const buffer, 5).is_none());
        }
    }
}
