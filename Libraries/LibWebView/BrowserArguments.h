/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashTable.h>
#include <LibCore/Forward.h>
#include <LibPlatformFeatures/Feature.h>
#include <LibWebView/Export.h>
#include <LibWebView/Options.h>

namespace WebView {

struct WEBVIEW_API BrowserArguments {
    void add_options(Core::ArgsParser&);
    ErrorOr<void> build_options(BrowserOptions&, RequestServerOptions&, WebContentOptions&);

    Vector<ByteString> raw_urls;
    Vector<ByteString> certificates;
    Optional<HeadlessMode> headless_mode;
    Optional<int> window_width;
    Optional<int> window_height;
    Optional<double> device_pixel_ratio;
    bool hide_status_line { false };
    Optional<u32> screenshot_delay;
    Optional<StringView> screenshot_path;
    bool new_window { false };
    bool private_window { false };
    Optional<i64> replace_browser_from_before;
    StringView stats_log_directory;
    Optional<StringView> profile_name;
    Optional<StringView> profile_path;
    bool temporary_profile { false };
    bool allow_popups { false };
    bool disable_scripting { false };
    bool disable_sql_database { false };
    Optional<u16> devtools_port;
    Vector<StringView> debug_processes;
    Optional<StringView> profile_process;
    Optional<StringView> profile_tool;
    Optional<StringView> profile_output;
    Optional<StringView> webdriver_browser_endpoint;
    Optional<StringView> user_agent_preset;
    Optional<StringView> dns_server_address;
    Optional<StringView> default_time_zone;
    Optional<StringView> proxy_autoconfig_url;
    Optional<u16> dns_server_port;
    bool use_dns_over_tls { false };
    bool enable_test_mode { false };
    bool validate_dnssec_locally { false };
    bool log_all_js_exceptions { false };
    Optional<size_t> maximum_site_request_servers;
    Optional<u64> web_content_memory_limit_in_mebibytes;
    bool disable_http_memory_cache { false };
    bool disable_http_disk_cache { false };
    bool disable_content_blocker { false };
    bool disable_sandbox { false };
    bool disable_zygote { false };
    bool force_video_decoder_server { false };
    Vector<ByteString> content_blocker_list_paths;
    Optional<StringView> resource_substitution_map_path;
    bool enable_autoplay { false };
    bool expose_experimental_interfaces { false };
    bool expose_internals_object { false };
    bool force_cpu_painting { false };
    HashTable<PlatformFeatures::Feature> disabled_features;
    HashTable<PlatformFeatures::Feature> force_enabled_features;
    bool force_fontconfig { false };
    bool collect_garbage_on_every_allocation { false };
    bool disable_scrollbar_painting { false };
    bool file_scheme_urls_have_tuple_origins { false };
    Vector<ByteString> extension_directories;
    Vector<ByteString> extension_ids_to_forget;
};

}
