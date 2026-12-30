#!/usr/bin/env python3
"""Keeps process-wide state out of the Rust crates that are compiled into more than one library.

A Rust crate that another Rust crate depends on is compiled into both of their libraries, and so
is every `static` in it. Each library keeps its own copy of the state on every platform, so a
counter one library increments is not the counter the other reads, and nothing about the Rust says
so.

So state that has to be shared lives on the C++ side, in a library there is only one of, and the
crate reaches it through `extern "C"` accessors (see Libraries/LibGfx/RustProcessState.cpp).
Everything that stays in such a crate has to be listed below with the reason it may be per copy.

It also keeps count of the state in LibWeb, whose render states are to move to a thread that
renders, and whose Web Audio engine renders audio on other threads. A thread other than the
document's either shares a `static` with it or silently gets a fresh `thread_local!` of its own, and
either can be wrong, so every one there has to be listed below with the reason it is fine on another
thread.

The check is a line-based heuristic, not a parser: it misses a static whose type hides its interior
mutability, behind an alias or in a struct, unless its initializer names it.
"""

import pathlib
import re
import subprocess
import sys

# `file:name` -> why a per-copy instance is harmless: a cache of a pure function, per-thread scratch,
# or a stub in a test binary.
ALLOWED = {
    "Libraries/LibAllocator/src/process.rs:CACHE": "per-thread pointer to the cache that LOCAL of the same copy owns, in the HEAP of that copy",
    "Libraries/LibAllocator/src/process.rs:FREED_AFTER_TEARDOWN": "result of the thread-local destructor test in the allocator unit test binary",
    "Libraries/LibAllocator/src/process.rs:OWNER": "allocation held past thread cache teardown in the allocator unit test binary",
    "Libraries/LibCore/Rust/src/event_loop_handle.rs:CURRENT_THREAD": "per-thread record of the running thread for the ThreadBound values of this copy of the crate, which only that copy's code makes, reaches and drops: no C function takes a ThreadBound or an EventLoopHandle, and a task posted to a Core::EventLoop is run and destroyed through function pointers of the copy that posted it",
    "Libraries/LibCore/Rust/src/test_support.rs:NEXT_ID": "test stub for LibCore's counter of unique ids, in the cargo test binaries that have no C++ side",
    "Libraries/LibFetch/Rust/src/cpp.rs:HTTP_CACHE": "the HTTP memory cache of the agent on the thread, in the module that only LibFetch's copy of the crate has, under its `cpp` feature; LibWeb's copy leaves the module out",
    "Libraries/LibGfx/Rust/src/fontconfig.rs:CONFIGURATION": "the Fontconfig configuration of the process, in a module that only LibGfx's copy of the crate has, under its `fontconfig` feature",
    "Libraries/LibGfx/Rust/src/system_fonts/matcher_fontconfig.rs:MATCHER": "what matching installed fonts keeps, behind a mutex, in a module that only LibGfx's copy of the crate has, under its `fontconfig` feature",
    "Libraries/LibGfx/Rust/src/system_fonts/core_text_font.rs:SYSTEM_UI_TYPEFACES": "the system UI fonts of CoreText, in a module that only LibGfx's copy of the crate has, under its `core-text` feature",
    "Libraries/LibGfx/Rust/src/system_fonts/matcher_core_text.rs:FACE_INDICES": "the faces that CoreText matched, in a module that only LibGfx's copy of the crate has, under its `core-text` feature",
    "Libraries/LibGfx/Rust/src/system_fonts/matcher_direct_write.rs:DIRECT_WRITE": "the system fonts of DirectWrite, in a module that only LibGfx's copy of the crate has, under its `direct-write` feature",
    "Libraries/LibGfx/Rust/src/system_fonts/matcher.rs:MATCH_CACHES": "memo of which installed font files load, for the matcher of the font database and the font service, which both come from LibGfx's copy of the crate; a second copy costs memory, never an answer",
    "Libraries/LibGfx/Rust/src/system_fonts/test_support.rs:NEXT_ID": "test stub for LibGfx's C++ counters, in the cargo test binary that has no C++ side",
    "Libraries/LibGfx/Rust/src/system_fonts/test_support.rs:FLY_STRINGS": "test stub for AK's table of fly strings, in the cargo test binary that has no C++ side",
    "Libraries/LibGfx/Rust/src/system_fonts/test_support.rs:FACES": "test stub for LibGfx's registry of pending faces, in the cargo test binary that has no C++ side",
    "Libraries/LibGfx/Rust/src/system_fonts/test_support.rs:DATABASE": "test stub for LibGfx's font database, in the cargo test binary that has no C++ side",
    "Libraries/LibGfx/Rust/src/font.rs:LAST_FONT_FILL": "numbers the fills of cascades, which only LibWeb's copy of the crate applies and compares: libweb_rust publishes and paints the frames, and the archive of libweb_bindings_rust, which has the style engine fill cascades, holds that copy",
    "Libraries/LibGfx/Rust/src/font.rs:WANTED_PENDING_FACES": "the faces that render passes want, which only LibWeb's copy of the crate fills and drains: libweb_rust makes every cascade with a pending face and looks code points up in it, and the archive of libweb_bindings_rust, which has the document resolve them, holds that copy",
    "Libraries/LibGfx/Rust/src/path.rs:GLYPH_OUTLINE_CACHE": "per-thread memo of a pure function keyed by process-unique FontId and glyph_id; a second copy costs memory, never an answer",
    "Libraries/LibGfx/Rust/src/text_layout.rs:SHAPING_CACHE": "memo of a pure function behind locks, shared by all threads; a second copy costs memory, never an answer",
    "Libraries/LibGfx/Rust/src/path/glyph_outlines.rs:GLYPH_OUTLINE_DRAW_FUNCS": "immutable HarfBuzz callback table built once; each copy builds the same table, so a second copy costs one more, never an answer",
    "Libraries/LibGfx/Rust/src/glyph_ink.rs:INK_EXTENT_DRAW_FUNCS": "immutable HarfBuzz callback table built once; each copy builds the same table, so a second copy costs one more, never an answer",
    "AK/Rust/src/region.rs:JOB": "how much address space the regions of this copy have; the parser, the JIT, the Wasm JIT and their regular expressions are in one library of a process, so nearly all regions share a copy, and the others hold only a zone per thread that runs regular expressions; a caller in another library that makes many regions needs the state moved to C++",
    "AK/Rust/src/region.rs:THREAD_WORK": "how much address space the regions of this copy have; the parser, the JIT, the Wasm JIT and their regular expressions are in one library of a process, so nearly all regions share a copy, and the others hold only a zone per thread that runs regular expressions; a caller in another library that makes many regions needs the state moved to C++",
    "AK/Rust/src/stack.rs:LOWEST_ADDRESS": "per-thread cache of the thread's stack bounds; each copy finds the same bounds, so a second copy costs only another lookup",
    "AK/Rust/src/row_block.rs:NEXT_BLOCK": "numbers the blocks, so that a block only gives the rows of its own lists; a block and its lists stay in the library that made them, so two copies never compare numbers; a block that another library reads needs the counter moved to C++",
    "AK/Rust/src/time.rs:TICKS_PER_NANOSECOND": "immutable cache of the performance counter frequency on Windows, which is fixed at boot; each copy reads the same frequency",
    "AK/Rust/src/waiter_list.rs:LISTS": "only libjs_rust and libwasm_engine use it, which are in one library of a process, so they share a copy; a caller in another library needs the state moved to C++",
    "Libraries/LibCompositing/Rust/src/test_stubs.rs:NEXT": "test stub for LibGfx's C++ counters, in the cargo test binary that has no C++ side",
    "Libraries/LibCompositing/Rust/src/display_list/replay.rs:WARM_REPLAY_SCRATCH_STORAGE": "per-thread replay scratch; a second copy costs memory, never an answer",
    "Libraries/LibAudio/Rust/src/client_connection.rs:PROCESS_STATE": "the connection to the AudioServer and the transport factory of the copy that opens outputs, of which a process has one: mediaserver_service's in the MediaServer, and that of the archive of libweb_bindings_rust in LibWeb, which the MediaServer does not load. A copy that comes along with libmedia_rust, as the Compositor's does, installs no factory and opens no output",
    "Libraries/LibAudio/Rust/src/output_session.rs:NEXT_SESSION_ID": "numbers the output sessions of the copy that opens outputs, for its one connection to the AudioServer; see PROCESS_STATE",
    "Libraries/LibAudio/Rust/src/test_support.rs:PROCESS_CONNECTION_USERS": "serializes the unit tests that share the connection to the AudioServer of their test binary, which has one copy of the crate",
    "Libraries/LibMedia/Rust/src/readonly_bytes_cursor.rs:NO_CONTROL": "the control that every cursor over bytes in memory shares, which has no state and never aborts or blocks; a second copy is one more such control",
    "Libraries/LibMediaCodecs/Rust/src/video_toolbox/video_toolbox_video_decoder.rs:CAPABILITIES_BY_FORMAT": "memo of what VideoToolbox answers for a format, which is the same in every copy; a second copy costs a probe, never an answer. LibWeb's copy, which libmediaclient_rust builds without the platform-decoders feature, leaves the module out",
    "Libraries/LibMediaCodecs/Rust/src/video_toolbox/video_toolbox_video_decoder.rs:RUNNING_IN_VIRTUAL_MACHINE": "immutable cache of whether the process runs in a virtual machine; each copy reads the same answer. LibWeb's copy, which libmediaclient_rust builds without the platform-decoders feature, leaves the module out",
    "Libraries/LibMediaCodecs/Rust/src/windows_media_foundation/mod.rs:STARTED": "calls CoIncrementMTAUsage() and MFStartup() once for this copy of the crate; COM counts the users of the multithreaded apartment and Media Foundation counts its startups, so a second copy only counts one more. LibWeb's copy, which libmediaclient_rust builds without the platform-decoders feature, leaves the module out",
    "Libraries/LibMediaCodecs/Rust/src/windows_media_foundation/windows_media_foundation_audio_decoder.rs:TRANSFORM_IS_AVAILABLE": "memo of whether Media Foundation activates an AAC decoder, which is the same in every copy; a second copy costs a probe, never an answer. LibWeb's copy, which libmediaclient_rust builds without the platform-decoders feature, leaves the module out",
    "Libraries/LibMediaCodecs/Rust/src/windows_media_foundation/windows_media_foundation_video_decoder.rs:SUPPORT_BY_CODEC": "memo of whether Media Foundation activates a decoder for each codec, which is the same in every copy; a second copy costs a probe, never an answer. LibWeb's copy, which libmediaclient_rust builds without the platform-decoders feature, leaves the module out",
    "Libraries/LibIPC/Rust/src/transport_mach_port.rs:IO_THREAD": "the IO thread of the Mach transports that one copy of the crate makes; a transport stays with the thread of its copy, so a second copy that makes transports, as a test binary that also links LibIPC does, only costs a second thread. Its claims on send-possible requests are per copy too, which holds while no two copies send to the same port: WebContent makes transports through LibIPC's copy and, for its AudioServer and MediaServer connections, through LibWeb's, each on ports of its own, and the test binary's two copies send to each other",
    "Libraries/LibIPC/Rust/src/transport_socket.rs:IO_THREAD": "the IO thread of the socket transports that one copy of the crate makes; a transport stays with the thread of its copy, and registers its socket with that thread's poller under a token only that thread hands out, so a second copy that makes transports, as a test binary that also links LibIPC does, only costs a second thread",
    "Libraries/LibIPC/Rust/src/transport.rs:STARTING": "serializes the start of a shared IO thread, and is per copy of the crate with the thread",
    "Libraries/LibIPC/Rust/src/transport.rs:IS_SHARED_IO_THREAD": "per-thread marker of the shared IO thread of this copy of the crate, which only that copy's code reads",
    "Libraries/LibIPC/Rust/src/transport_windows.rs:IO_THREAD": "the IO thread of the Windows transports that one copy of the crate makes; a transport stays with the thread of its copy, whose completion packets carry a token only that thread hands out, and attachments go through LibIPC's one handle broker, so a second copy that makes transports, as a test binary that also links LibIPC does, only costs a second thread",
    "Libraries/LibIPC/Rust/src/transport_windows/tests.rs:BROKER": "serializes the unit tests that count the attachments parked with the test broker, in the cargo test binary that has no C++ side",
    "Libraries/LibIPC/Rust/src/handle_broker.rs:PARKED": "the handle broker of a cargo test binary that has no C++ side; everywhere else the crate parks attachments with LibIPC's one broker through its ipc_handle_broker_* exports",
    "Libraries/LibIPC/Rust/src/windows_descriptor.rs:STARTED": "calls WSAStartup once for this copy of the crate; Winsock counts the startups of a process, so a second copy only counts one more",
    "Libraries/RustObjectiveC/src/runtime.rs:CACHE": "the selector of one literal name, which each use of sel! caches; the runtime answers every copy the same selector for a name, and keeps it for as long as the process",
    "Libraries/RustObjectiveC/src/class.rs:DEFINED_CLASSES": "the classes this copy of the crate registered with the Objective-C runtime, whose names are process-wide; a name that another copy registered is refused here rather than answered with a class whose objects may own another type of payload, so a second copy can only fail to define a class, which the code of each copy defines for itself",
    "Libraries/LibJS/Flap/src/low_ir/lowering.rs:LABELS": "per-thread scratch buffer; a second copy costs memory, never an answer",
    "Libraries/LibJS/JIT/Rust/src/asm/x86_64/sse.rs:FEATURES": "immutable CPU/OS feature cache; each copy computes the same supported instructions",
    "Libraries/LibJS/JIT/Rust/src/codegen/tests.rs:CALL_FUNCTION": "the fake Function.prototype.call of JIT unit tests, in the cargo test binary that has no runtime",
    "Libraries/LibJS/JIT/Rust/src/codegen/tests.rs:REGION": "the fake heap region of JIT unit tests, in the cargo test binary that has no runtime",
    "Libraries/LibJS/JIT/Rust/src/codegen/tests/lowerings.rs:STRICT_EQUALITY_CALLS": "per-thread count of the fake strict equality helper's calls in JIT unit tests, in the cargo test binary that has no runtime",
    "Libraries/LibJS/JIT/Rust/src/lib.rs:BLOCKS": "per-thread count of the allocator of JIT unit tests, in the cargo test binary that has no runtime",
    "Libraries/LibJS/JIT/Rust/src/lib.rs:COUNTING": "per-thread switch of the allocator of JIT unit tests, in the cargo test binary that has no runtime",
    "Libraries/LibRegex/Rust/src/vm.rs:INTERRUPT_FLAG": "per-thread, and only libjs_rust's copy sets it; the copy of LibURL's crate has no VM to interrupt, so it only ever sees null",
    "Libraries/LibRegex/Rust/src/work_zone.rs:SPARE_ZONE": "per-thread allocation pool; a second copy costs memory, never an answer",
    "Libraries/LibXML/Rust/src/names.rs:SEED": "seed of the name hash of a parse, which only that parse's tables read; each copy parses its own documents, so a second copy only picks another seed",
    "Libraries/LibWeb/HTML/Parser/Rust/src/fragment.rs:SPARE_TAPE": "per-thread allocation pool; a second copy costs memory, never an answer",
    "Libraries/LibWeb/HTML/Parser/Rust/src/fragment.rs:TAG_NAMES": "immutable table of the C++ fly strings of tag names; each copy reads the same strings",
    "Libraries/LibWeb/HTML/Parser/Rust/src/parser/test_host.rs:FAKE_DOM": "the fake DOM of tree builder unit tests, in the cargo test binary that has no C++ side",
    "Libraries/LibWeb/HTML/Parser/Rust/src/token.rs:SPARE_ATTRIBUTE_LISTS": "per-thread allocation pool; a second copy costs memory, never an answer",
    "Libraries/LibWeb/HTML/Parser/Rust/src/token.rs:SPARE_ATTRIBUTE_VALUES": "per-thread allocation pool; a second copy costs memory, never an answer",
}

# The crates that another crate depends on by path but that are in one library of a process all the same: the crates
# that depend on each, which have to be exactly these for the claim to hold, and the reason. The state of libweb_rust
# and libweb_webaudio is still checked below, for the threads that share it.
IN_ONE_LIBRARY = {
    "libjs_rust": (
        {"libtest_rust", "libweb_bindings_rust", "test_js_runtime", "test_wasm", "wasm_utility"},
        "a dependency of libweb_bindings_rust, whose archive LibWeb's library links, and of the crates of standalone "
        "programs, each of which links one of its own; no process uses two (Libraries/LibJS/CMakeLists.txt)",
    ),
    "libtest_rust": (
        {"test_js_runtime", "test_wasm"},
        "a dependency of the crates of the JavaScript test programs, each of which links one of its own",
    ),
    "libweb_test_allocations": (
        {"libweb_css_parser", "libweb_rust", "libweb_webaudio"},
        "a dev-dependency that counts allocations in each unit test binary",
    ),
    "libweb_rust": (
        {"libweb_bindings_rust"},
        "a dependency of libweb_bindings_rust alone, whose archive LibWeb's library links",
    ),
    "libweb_css_syntax": (
        {"libweb_bindings_rust", "libweb_css_parser", "libweb_rust", "ua_stylesheet_compiler"},
        "a dependency of libweb_bindings_rust and of the CSS parser, which is one library with it, whose archive LibWeb's "
        "library links, of the LibWeb unit tests, and of the standalone user agent style sheet compiler",
    ),
    "libweb_css_parser": (
        {"libweb_rust", "ua_stylesheet_compiler"},
        "a dependency of libweb_rust, which LibWeb alone links, and of the program "
        "that parses the user agent style sheets as LibWeb is built, which links a copy of its own and is no part of "
        "the browser",
    ),
    "libweb_webaudio": (
        {"libweb_bindings_rust"},
        "a dependency of libweb_bindings_rust alone, whose archive LibWeb's library links",
    ),
    "libmediaclient_rust": (
        {"libweb_bindings_rust", "libweb_rust"},
        "a dependency of libweb_bindings_rust and of libweb_rust, which is one library with it, whose archive LibWeb's "
        "library links, and which WebContent's processes reach the media server through",
    ),
    "libscreencapture_rust": (
        {"libweb_bindings_rust"},
        "a dependency of libweb_bindings_rust alone, whose archive LibWeb's library links, and which WebContent's "
        "processes reach their ScreenCaptureServer through",
    ),
    "videodecoderserver_service": (
        {"mediaserver_service"},
        "the crate of the VideoDecoderServer process alone, whose archive only that program links; the unit tests of "
        "mediaserver_service link a copy into their own binary, to decode through the real server in-process",
    ),
    "libwasm_engine": (
        {"libwasm_jit", "libweb_bindings_rust", "test_wasm", "wasm_callback_test", "wasm_utility"},
        "a dev-dependency of libwasm_jit, whose tests run compiled code against it, a dependency of "
        "libweb_bindings_rust, whose archive LibWeb's library links, and of the crates of standalone programs and of "
        "tests, each of which links one of its own; no process uses two (a test of crash reports loads LibWeb too, but "
        "runs no WebAssembly code through it)",
    ),
}

# LibWeb: `file:name` -> why the state is fine on a thread other than the document's.
RENDER_STATE_CRATE = "Libraries/LibWeb/Rust"
CSS_PARSER_CRATE = "Libraries/LibWeb/CSS/Parser/Rust"
CSS_SYNTAX_CRATE = "Libraries/LibWeb/CSS/Syntax/Rust"
WEB_AUDIO_CRATE = "Libraries/LibWeb/WebAudio/Rust"

SCRATCH = "per-thread allocation pool; a thread without one only allocates more"
DIAGNOSTIC = "counter diagnostics; off unless an environment variable turns them on"
ENVIRONMENT_SWITCH = "read-once environment switch; every thread sees the same answer"
IDENTITY = "process-wide atomic counter handing out unique identities"
BUILT_ONCE = "built once and read-only after; every thread shares the same table"
LOCKED = "process-wide and behind a mutex or a lock"
TEST_ONLY = "test only"


def render_state_entries(reason, entries, crate=RENDER_STATE_CRATE):
    return {f"{crate}/src/{entry}": reason for entry in entries}


RENDER_STATE_ALLOWED = {
    f"{RENDER_STATE_CRATE}/src/css/cascaded_properties.rs:STORE_POOL": SCRATCH,
    f"{CSS_SYNTAX_CRATE}/src/standalone.rs:FLY_STRINGS": "the standalone compiler and test binaries intern their own fly strings",
    **render_state_entries(
        SCRATCH,
        [
            "css/parser/syntax_parser/structure.rs:CHILDREN",
        ],
        CSS_PARSER_CRATE,
    ),
    **render_state_entries(
        DIAGNOSTIC,
        [
            "css/ffi_stats.rs:COMPLETE_STYLE_UPDATE_STATE",
            "css/ffi_stats.rs:CPP_CALLBACK_COUNT",
            "css/ffi_stats.rs:THREAD_UNSAFE_CPP_CALLBACK_COUNT",
        ],
        CSS_PARSER_CRATE,
    ),
    **render_state_entries(
        ENVIRONMENT_SWITCH,
        [
            "layout/parallel_layout.rs:FORK_SETTINGS",
            "layout/parallel_layout.rs:SUBTREE_LEASES_ARE_VERIFIED",
            "layout/run_repeatability.rs:ENABLED",
            "layout/run_repeatability.rs:VERIFICATION",
            "layout/tree_builder/list_unit.rs:ENABLED",
            "painting/hit_test/walk.rs:VERIFIED",
            "painting/paint_passes.rs:PAINTING_TIMING_ENABLED",
            "painting/record/ink_bounds.rs:VERIFICATION",
            "painting/record/traversal.rs:VERIFIED",
            "render_state/clock/hover.rs:LOGS",
        ],
    ),
    **render_state_entries(
        IDENTITY,
        [
            "animations/animation.rs:NEXT",
            "animations/effect.rs:NEXT",
            "animations/timeline.rs:NEXT",
            "cow_column.rs:NEXT",
            "css/style/font_computer.rs:NEXT_ENVIRONMENT_GENERATION",
            "css/style/style_computer.rs:LAST_STYLE_CHANGE_GENERATION",
            "css/style_compute/working_set.rs:NEXT_OVERLAY_IDENTITY",
            "css/style_sheet.rs:NEXT_SHEET_IDENTITY",
            "dom/element.rs:LAST_ANIMATION_STYLE_GENERATION",
            "html/option.rs:SELECTEDNESS_UPDATES",
            "layout/fragment_tree.rs:NEXT_UNRESERVED_IDENTITY",
            "layout/tree_update_marks.rs:LAST_GENERATION",
            "render_state/owner.rs:NEXT",
        ],
    ),
    **render_state_entries(
        IDENTITY,
        [
            "css/rule.rs:NEXT_RULE_IDENTITY",
            "css/selector_arena.rs:NEXT",
        ],
        CSS_PARSER_CRATE,
    ),
    **render_state_entries(
        "the render owner's slot; only the thread that holds it reaches its documents' render states",
        ["render_state/owner.rs:SLOT"],
    ),
    **render_state_entries(
        "per-thread count of the holds of the render owner's slot the thread is in",
        ["render_state/owner.rs:HOLDS"],
    ),
    **render_state_entries(
        "per-thread list of what the thread let go of in its hold of the render owner's slot, dropped as the hold ends",
        ["render_state/owner.rs:DROPPED_AFTER_HOLD"],
    ),
    f"{CSS_PARSER_CRATE}/src/css/parser/value_parser.rs:INITIAL_VALUES": "per-thread cache of the initial values of longhands, parsed outside any document; every thread parses the same values",
    f"{RENDER_STATE_CRATE}/src/dom/dispatch.rs:HOOKS": "the table of the C++ callbacks of event dispatch, which C++ registers before any event exists and never changes after; only the main thread, which dispatches every event, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/mutation_observers.rs:HOOKS": "the table of what the bindings do for mutation observers, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/node_object_hooks.rs:HOOKS": "the table of what the bindings do with the objects of nodes, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/page.rs:HOOKS": "the table of what the page does for the DOM, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/promise.rs:HOOKS": "the table of how the bindings settle promises, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/scroll_hooks.rs:HOOKS": "the table of how the bindings scroll, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/close_watcher.rs:SCRIPT_OPS": "the table of the close watcher operations of the Rust bindings, which they register before any close watcher exists and never change after; only the main thread, which runs every close watcher, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/document_highlights.rs:REGISTRY_OPS": "the table of the highlight registry operations of the Rust bindings, which they register before any document exists and never change after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/custom_element_reactions.rs:CUSTOM_ELEMENT_REACTIONS_STACK": "the custom element reactions stack, which only the main thread, which owns the DOM, reads and writes, as its token proves",
    f"{RENDER_STATE_CRATE}/src/css/style/sheet_input.rs:SHEET_FONTS_CHANGE_HANDLER": "the handler of the Rust bindings for a change of the fonts of a sheet, which the font computer of the first document installs and which never changes after; only the main thread, which owns the sheets of documents, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/document.rs:FULL_ACTIVITY_EPOCH": "counts the changes to which documents are fully active; only the main thread, which owns the navigables, changes or reads it",
    f"{RENDER_STATE_CRATE}/src/html/custom_element_registry.rs:HOOKS": "the table of what the bindings do for custom elements, which the first agent registers as it starts and which never changes after; only the main thread, which has all custom elements, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/file_input.rs:OPS": "the table of the file list operations of the Rust bindings, which they register before any element exists and never change after; only the main thread, which runs the steps of every element, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/media_data.rs:OPS": "the table of the media element operations of the Rust bindings, which they register before any element exists and never change after; only the main thread, which runs the steps of every element, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/form_submission.rs:OPS": "the table of the entry list operations of the Rust bindings, which they register before any form exists and never change after; only the main thread, which constructs every entry list, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/hooks.rs:HOOKS": "the table of the DOM's C++ callbacks, which C++ registers before any node exists and never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/image_hooks.rs:HOOKS": "the table of what the bindings do for images, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/html/navigation_hooks.rs:HOOKS": "the table of what the Rust bindings do for navigables, which the first agent registers as it starts and which never changes after; only the main thread, which owns the DOM, calls through it",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:TEXT_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every Text node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:CDATA_SECTION_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every CDATASection node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:COMMENT_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every Comment node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:PROCESSING_INSTRUCTION_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every ProcessingInstruction node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:ATTR_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every Attr node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:DOCUMENT_TYPE_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every DocumentType node with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:DOCUMENT_FRAGMENT_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every DocumentFragment that is no shadow root with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:SHADOW_ROOT_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every shadow root with",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:PAYLOAD_TYPE_INFOS": "the type infos LibGC allocates and dispatches the nodes of the classes whose objects Rust lays out as a prefix and a C++ payload with, one for each class, which C++ registers before any node exists and which never change after",
    f"{RENDER_STATE_CRATE}/src/dom/element_objects.rs:ELEMENT_TYPE_INFOS": "the type infos LibGC allocates and dispatches the elements whose objects Rust defines with, one for each class, which C++ registers before any node exists and which never change after",
    f"{RENDER_STATE_CRATE}/src/dom/element_objects.rs:ELEMENT_OBJECTS": "the C++ callbacks and vtable pointers of the elements whose objects Rust defines, and their allocators, which C++ registers before any node exists and never changes after; only the main thread, which makes, finalizes and destroys every element, and traces those whose C++ members hold cells, reads them",
    f"{RENDER_STATE_CRATE}/src/dom/node_objects.rs:NODE_OBJECTS": "the C++ callbacks and vtable pointers of the nodes whose objects Rust defines, and their allocators, which C++ registers before any node exists and never changes after; only the main thread, which makes, traces and destroys every node, reads them",
    f"{RENDER_STATE_CRATE}/src/dom/element_core.rs:CLASS_VALUE_LISTS": "the shared class lists of the class attribute values that live elements have, which only the main thread, which owns the DOM, makes, reads and frees, as its token proves; the unit tests keep a table per thread",
    f"{RENDER_STATE_CRATE}/src/dom/qualified_name.rs:NAMES": "the interned qualified names, which only the main thread, which owns the DOM, makes, reads and frees, as its token proves; the unit tests keep a table per thread",
    f"{RENDER_STATE_CRATE}/src/html/available_images.rs:NEXT_CACHE_TOUCH_SERIAL": "the serial of the last use of an entry of a list of available images, which only the main thread, whose documents own the lists, reads and writes",
    f"{RENDER_STATE_CRATE}/src/html/key_input.rs:HANDLES_KEY_PRESS_OR_PASTE_OF_USER": "whether a key press or a paste of the user is being handled, which only the main thread, which handles all input and runs every script of a document, reads and writes",
    f"{RENDER_STATE_CRATE}/src/html/bitmap_image.rs:IMAGES": "the raster images whose frames the main thread keeps, which only the main thread, whose cells own them and whose timer and draws reach them, reads and writes",
    f"{RENDER_STATE_CRATE}/src/image_decoder.rs:IMAGE_DECODER": "the connection of the agent on the thread to its image decoder, which only the threads that run script have: they alone ask for decodes, and hear of them on their own event loops",
    f"{RENDER_STATE_CRATE}/src/html/navigable_container.rs:NAVIGABLE_CONTAINERS": "the navigable containers, which only the main thread, which makes and finalizes every element, reads and writes",
    f"{RENDER_STATE_CRATE}/src/html/parser.rs:PARSER_ALLOCATOR": "the allocator of HTML parsers, which only the main thread, which makes every parser, makes and reads, as its token proves",
    f"{RENDER_STATE_CRATE}/src/html/parser.rs:PARSER_TYPE_INFO": "the immutable type info LibGC allocates and dispatches every HTML parser with",
    f"{RENDER_STATE_CRATE}/src/incremental_document_parser.rs:ALLOCATOR": "the allocator of incremental document parsers, which only the main thread, which makes every parser, makes and reads, as its token proves",
    f"{RENDER_STATE_CRATE}/src/incremental_document_parser.rs:TYPE_INFO": "the immutable type info LibGC allocates and dispatches every incremental document parser with",
    f"{RENDER_STATE_CRATE}/src/html/title.rs:TITLE_TEXT_REPLACEMENT": "the title element whose text the text attribute's setter is replacing, which only the main thread, which owns the DOM, reads and writes, as its token proves",
    f"{RENDER_STATE_CRATE}/src/dom/node_directory.rs:DIRECTORY": "the node directory, which only the main thread, which owns the DOM, reads and writes, as its token proves",
    f"{RENDER_STATE_CRATE}/src/dom/tree_version.rs:LAST_STAMP": "the last stamp of the DOM's tree versions, which only the main thread, which owns the DOM, reads and writes, as its token proves; the unit tests keep one per thread",
    f"{RENDER_STATE_CRATE}/src/dom/tree_version.rs:LAST_GARBAGE_COLLECTION_STAMP": "the stamp of the last garbage collection of the main thread's heap, which only the main thread, which owns the DOM, reads and writes, as its token proves; the unit tests keep one per thread",
    f"{RENDER_STATE_CRATE}/src/dom/node_interface.rs:CONSTANT_NODE_NAMES": "the strings nodeName answers for the nodes of the types that have one name each, which only the main thread, which owns the DOM, makes and hands out, as its token proves",
    f"{RENDER_STATE_CRATE}/src/dom/rooted_nodes.rs:RUST_ROOTED_NODE_LISTS": "the stack of the lists of nodes that Rust code makes in frames of its own, which only the main thread, which owns the DOM, pushes and pops, and whose heap alone reads it",
    f"{RENDER_STATE_CRATE}/src/dom/node.rs:HEAP_REGION_BASE": "the copy of the heap region base that LibGC fills in before any cell exists and never changes after; every thread reads the same value",
    f"{RENDER_STATE_CRATE}/src/svg/svg_element.rs:PARSED_VALUES": "per-thread cache of the immutable values that presentation attributes parse to; a thread without one only parses them again",
    f"{RENDER_STATE_CRATE}/src/html/fragment_fast_path.rs:NEWLINE_THEN_SPACES_STRINGS": "per-thread table of the immutable strings of a newline followed by spaces that the parser shares between Text nodes; a thread without one only makes the strings again",
    f"{RENDER_STATE_CRATE}/src/layout/parallel_layout.rs:SUBTREE_LEASE_OF_THIS_THREAD": "per-thread lease of the subtree the layout task running on the thread may write, held only while LIBWEB_VERIFY_LAYOUT_FORK_SCOPE checks it and only for that task",
    f"{RENDER_STATE_CRATE}/src/layout/layout_pass.rs:WORKER_SCRATCH_OF_THIS_THREAD": "per-thread spare layout buffers and the fragment identities the thread reserved; a thread without one only allocates more and reserves another range",
    f"{RENDER_STATE_CRATE}/src/stage_thread.rs:UNFINISHED_HANDED": "per-thread count of the jobs the thread made for each stage thread that have yet to run",
    f"{CSS_PARSER_CRATE}/src/css/static_data.rs:PREPARSED_UA_STYLESHEETS": "the user agent style sheets LibWeb was built with, which a static initializer of the library registers before main() and which never change after; every thread reads the same immutable tables",
    f"{CSS_PARSER_CRATE}/src/platform/font_plugin.rs:PLUGIN": "the generic font families and the default font of the platform, which the process installs once before it resolves a font; the choices it remembers are behind a lock, as threads of a style pass ask for them",
    **render_state_entries(
        BUILT_ONCE,
        [
            "animations/easing.rs:LINEAR",
            "css/counter_representation.rs:DECIMAL",
            "css/custom_properties.rs:EMPTY",
            "css/style_compute.rs:FONT_ORDER",
            "css/style_compute.rs:RANKS",
            "css/style_compute.rs:REMAINING_ORDER",
            "layout/counters.rs:NAME",
            "style_layout_pool.rs:THREAD_COUNT",
        ],
    ),
    **render_state_entries(
        BUILT_ONCE,
        [
            "css/parser/stylesheet_cache.rs:HASHER",
            "css/parser/stylesheet_cache.rs:KEYS",
            "css/property_metadata.rs:SHORTHAND_LEAVES",
            "css/style_compute.rs:DIRECT",
            "css/style_compute.rs:EM",
            "css/style_compute.rs:EX",
            "css/style_compute.rs:FONT_PHASES",
            "css/style_compute.rs:KINDS",
            "css/style_compute.rs:PHASE_BOUNDARIES",
            "css/style_compute.rs:PX",
            "css/style_compute.rs:TABLE",
        ],
        CSS_PARSER_CRATE,
    ),
    **render_state_entries(
        LOCKED,
        [
            "css/parser/sheet_source_text.rs:QUEUE",
            "css/parser/stylesheet_cache.rs:CACHE",
            "css/style/atoms.rs:ATOMS",
        ],
        CSS_PARSER_CRATE,
    ),
    **render_state_entries(
        TEST_ONLY,
        [
            "dom/test_tree.rs:ARENA",
            "css/custom_properties.rs:CUSTOM_PROPERTY_COMPUTATIONS",
            "css/style/font_resolution.rs:FORK_LIST",
            "css/style/font_resolution.rs:LIST",
            "css/style/font_resolution.rs:RESOLVES",
            "css/style/pipeline/test_support.rs:NAMES",
            "css/style_compute/ffi_test_stubs.rs:NEXT",
            "gc_test_stubs.rs:VISITED",
        ],
    ),
    **render_state_entries(
        TEST_ONLY,
        [
            "css/declaration_block.rs:DECLARATION_OWNER_ALLOCATIONS",
            "css/descriptor_block.rs:DESCRIPTOR_OWNER_ALLOCATIONS",
            "css/rule.rs:RULE_OWNER_ALLOCATIONS",
        ],
        CSS_PARSER_CRATE,
    ),
    f"{RENDER_STATE_CRATE}/src/css/custom_properties.rs:COMPARED_STORES": "per-thread memo of comparing immutable stores; a thread without one only walks their values again",
    f"{CSS_PARSER_CRATE}/src/css/parser/stylesheet_cache.rs:DEPENDS_ON_VIEWPORT_SIZE": "viewport dependency scoped to the current parse on this thread",
    f"{CSS_PARSER_CRATE}/src/css/style_value.rs:VALUES": "built-once keyword values, and a replay-only table of the same name",
    f"{CSS_PARSER_CRATE}/src/css/parser/value_parser.rs:LISTS": "built-once immutable lists of initial background values",
    f"{RENDER_STATE_CRATE}/src/painting/recording_slot.rs:RECORDING_HOLD": "a test's hold on the next recording that flies, behind a mutex; only internals arms it",
    f"{RENDER_STATE_CRATE}/src/painting/recording_slot.rs:RECORDING_HOLD_RELEASED": "wakes the recording a test held once it lets it go",
    f"{RENDER_STATE_CRATE}/src/painting/recording_slot.rs:CLAIM_HOLD_BLOCKS_RENDER_THREAD": "whether a test's claim hold blocks the Render thread, which a thread about to wait for that thread reads without the hold's mutex",
    f"{RENDER_STATE_CRATE}/src/stage_thread.rs:THREAD_SETUP": "set once before the first stage thread starts, which runs it; read-only after",
    f"{RENDER_STATE_CRATE}/src/stage_thread.rs:FLIGHT_FINISHED": "set once before the first job is submitted, which a stage thread calls when one finishes; read-only after",
    f"{RENDER_STATE_CRATE}/src/stage_thread.rs:RENDER_THREAD": "the process's one Render thread, which every thread hands its jobs to",
    f"{RENDER_STATE_CRATE}/src/render_state/clock/render_clock.rs:CLOCK": "the render clock, which only the jobs of its own thread reach",
    f"{RENDER_STATE_CRATE}/src/render_state/clock/render_clock.rs:CLOCK_THREAD": "the process's one render clock thread, which every thread hands its jobs to",
    f"{RENDER_STATE_CRATE}/src/render_state/clock/render_clock.rs:IS_TICKED_BY_HAND": "atomic flag that a test sets while it ticks the clock lanes of the process by hand",
    f"{RENDER_STATE_CRATE}/src/compositor/connection.rs:LAST_SERIAL": "atomic counter that numbers the connections of all threads to the compositor, so that a later one has a higher number",
    f"{RENDER_STATE_CRATE}/src/compositor/registered_resources.rs:COMPOSITORS": "what each compositor that the process is connected to holds of the typefaces and images that every thread draws, behind a mutex, which also orders what the threads post",
    f"{RENDER_STATE_CRATE}/src/paint_stage.rs:PAINT_THREAD": "the process's one Paint thread, which every thread hands its jobs to, and the stage only its own jobs reach",
    f"{RENDER_STATE_CRATE}/src/stage_thread.rs:THREAD": "test only",
    f"{WEB_AUDIO_CRATE}/src/rendering/render_nodes.rs:COEFFICIENTS": BUILT_ONCE,
}

STATE = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?static\s+(mut\s+)?([A-Z_][A-Z0-9_]*)\s*:\s*(.*)$")

# A `static` whose type has none of these, and that is not `static mut`, cannot be written, so it is
# constant data, not state. A `thread_local!` value is only writable through one of these too.
INTERIOR_MUTABILITY = re.compile(r"Cell|Atomic|Mutex|RwLock|Once|Lazy|Condvar|MainThreadAllocator")

# A comment, or a string, byte string or character literal.
COMMENT_OR_LITERAL = re.compile(
    r"""//[^\n]*|/\*.*?\*/|\bb?r(#*)".*?"\1|"(?:\\.|[^"\\])*"|'(?:\\.[^'\n]*|[^'\\\n])'""", re.S
)


def tracked_files(root, pattern):
    output = subprocess.run(["git", "ls-files", "--", pattern], cwd=root, capture_output=True, text=True, check=True)
    return [root / line for line in output.stdout.splitlines()]


def crate_name(manifest):
    match = re.search(r"^name\s*=\s*\"([^\"]+)\"", manifest.read_text(), re.M)
    return match.group(1) if match else None


def path_dependencies(manifest):
    """The names of the crates the manifest depends on by path, as dependencies of any kind."""
    return set(re.findall(r"^([a-z_0-9]+)\s*=\s*\{[^}]*\bpath\s*=", manifest.read_text(), re.M))


def crates_compiled_into_more_than_one_library(manifests):
    """Every crate some other crate depends on by path: its code, and its statics, end up in both, unless the crate is
    one of IN_ONE_LIBRARY, whose claim about the crates that depend on it is checked here."""
    dependents = {}
    for manifest in manifests:
        for dependency in path_dependencies(manifest):
            dependents.setdefault(dependency, set()).add(crate_name(manifest))
    for crate, (expected_dependents, _) in IN_ONE_LIBRARY.items():
        if dependents.get(crate, set()) != expected_dependents:
            sys.exit(
                f"{crate} is listed in IN_ONE_LIBRARY as a dependency of {sorted(expected_dependents)} alone, but "
                f"{sorted(dependents.get(crate, set()))} depend on it; its state is shared unless they are one "
                "library, so update the list or move the state to C++"
            )
    return set(dependents) - set(IN_ONE_LIBRARY)


def rest_of_declaration(source):
    """The code that `source` starts with, up to the semicolon that ends the declaration it is in."""
    code = COMMENT_OR_LITERAL.sub(" ", source)
    depth = 0
    for index, character in enumerate(code):
        if character in "([{":
            depth += 1
        elif character in ")]}":
            depth -= 1
        if depth < 0 or (depth == 0 and character == ";"):
            return code[:index]
    return code


def state_in(root, source_directory, every_thread_local=False):
    """Yields `(relative path, line number, name)` for every writable static in the crate's sources, and
    every `thread_local!` where `every_thread_local`, whatever its type."""
    for source in sorted(source_directory.glob("**/*.rs")):
        relative = source.relative_to(root).as_posix()
        in_thread_local = False
        lines = source.read_text().splitlines()
        for number, line in enumerate(lines, start=1):
            if re.match(r"^\s*thread_local!\s*\{", line):
                in_thread_local = True
                continue
            if in_thread_local and re.match(r"^\s*\}", line):
                in_thread_local = False
            match = STATE.match(line)
            if not match:
                continue
            # A shared reference to constant data is not state: nothing can write it.
            if match.group(3).lstrip().startswith("&"):
                continue
            # The initializer can name the interior mutability that the type hides.
            declaration = rest_of_declaration("\n".join([match.group(3), *lines[number:]]))
            if match.group(1) or INTERIOR_MUTABILITY.search(declaration) or (every_thread_local and in_thread_local):
                yield relative, number, match.group(2)


def main():
    root = pathlib.Path(__file__).resolve().parent.parent.parent
    manifests = tracked_files(root, "*Cargo.toml")
    shared_crates = crates_compiled_into_more_than_one_library(manifests)
    failures = []
    present = set()
    for manifest in manifests:
        if crate_name(manifest) not in shared_crates:
            continue
        for relative, number, name in state_in(root, manifest.parent / "src"):
            present.add(f"{relative}:{name}")
            if f"{relative}:{name}" not in ALLOWED:
                failures.append(f"{relative}:{number}: {name}")
    # An entry whose state has gone must go too, or it would let the state come back unnoticed.
    for entry in sorted(ALLOWED.keys() - present):
        failures.append(f"{entry}: listed in ALLOWED but no longer present")

    render_state_failures = []
    render_state_present = set()
    for crate in (RENDER_STATE_CRATE, CSS_PARSER_CRATE, CSS_SYNTAX_CRATE, WEB_AUDIO_CRATE):
        for relative, number, name in state_in(root, root / crate / "src", every_thread_local=True):
            render_state_present.add(f"{relative}:{name}")
            if f"{relative}:{name}" not in RENDER_STATE_ALLOWED:
                render_state_failures.append(f"{relative}:{number}: {name}")
    for entry in sorted(RENDER_STATE_ALLOWED.keys() - render_state_present):
        render_state_failures.append(f"{entry}: listed in RENDER_STATE_ALLOWED but no longer present")

    if not failures and not render_state_failures:
        return 0
    if failures:
        print("A Rust crate compiled into more than one library must keep no process-wide state:")
        for failure in failures:
            print(f"  {failure}")
        print("Move it behind C++-owned storage (see Libraries/LibGfx/RustProcessState.cpp), or add it")
        print("to ALLOWED in this script with the reason a per-copy instance is harmless.")
    if render_state_failures:
        print("A static or thread_local in LibWeb is state another thread shares or copies:")
        for failure in render_state_failures:
            print(f"  {failure}")
        print("Move it into a document's render state, or add it to RENDER_STATE_ALLOWED in this")
        print("script with the reason it is fine on a thread other than the document's.")
    return 1


if __name__ == "__main__":
    sys.exit(main())
