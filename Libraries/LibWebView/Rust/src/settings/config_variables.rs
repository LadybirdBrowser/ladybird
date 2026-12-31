/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The variables that the advanced settings show as they are.

use serde_json::{Value, json};

use super::json::integer;

/// As in WebView::ConfigVariableID.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigVariableId {
    ShowWebContentProcessIdInTabTitle,
    ShowAdvancedDebugMenu,
    ShowTabPerformanceMonitor,
    ShowFeedbackButton,
    UseClientSideWindowDecorations,
    VerticalTabsHoverExpandDelay,
    VerticalTabsHoverCollapseDelay,
    VerticalTabsHoverExpandAnimationDuration,
    MaximumDiskCacheSize,
    MaximumConnectionsPerDownload,
    SplitDownloadsWithoutValidators,
    RestartStalledConnections,
    DisableHighDynamicRangeSurfaces,
    AllowUnsignedExtensions,
    OfferToTrustSelfSignedCertificates,
    OfferToTrustInvalidCertificates,
    /// Only on macOS.
    IgnorePointerInBackgroundWindows,
    /// Only in builds that check for updates.
    UpdateCheckInterval,
}

pub const CONFIG_VARIABLE_COUNT: usize = 18;

pub enum ConfigVariableDefault {
    Bool(bool),
    /// A value outside of the range is not taken.
    Integer(u64, std::ops::RangeInclusive<u64>),
    /// Any number is taken. One that does not fit into 32 bits is read as the default.
    Number(u32),
}

pub struct ConfigVariable {
    pub id: ConfigVariableId,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub default: ConfigVariableDefault,
    /// This variable has no effect and cannot be changed in the settings while its dependency is off.
    pub depends_on: Option<ConfigVariableId>,
}

use ConfigVariableDefault::{Bool, Integer, Number};

const MIB: u64 = 1024 * 1024;

/// By ID.
pub const CONFIG_VARIABLES: [ConfigVariable; CONFIG_VARIABLE_COUNT] = [
    ConfigVariable {
        id: ConfigVariableId::ShowWebContentProcessIdInTabTitle,
        name: "debug.process.show_web_content_process_id",
        title: "Show WebContent process ID in tab titles",
        description: "Append the active WebContent process ID to each tab title and tooltip.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::ShowAdvancedDebugMenu,
        name: "debug.ui.show_advanced_debug_menu",
        title: "Show Debug menu",
        description: "Show the Debug menu, with tools for inspecting Ladybird itself.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::ShowTabPerformanceMonitor,
        name: "debug.ui.show_tab_performance_monitor",
        title: "Show tab performance monitor",
        description: "Show per-tab CPU, estimated owned memory, network rates and compositor frame rate in the toolbar.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::ShowFeedbackButton,
        name: "ui.toolbar.show_feedback_button",
        title: "Show feedback button",
        description: "Show the button for sending feedback at the end of the toolbar.",
        default: Bool(true),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::UseClientSideWindowDecorations,
        name: "ui.window.use_client_side_decorations",
        title: "Use client-side window decorations",
        description: "Use custom title bar and window controls instead of the system window frame.",
        default: Bool(true),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::VerticalTabsHoverExpandDelay,
        name: "ui.tabs.vertical_tabs_hover_expand_delay_ms",
        title: "Vertical tab hover expansion delay",
        description: "Delay in milliseconds before collapsed vertical tabs begin expanding on hover. Set to 0 to expand immediately.",
        default: Integer(100, 0..=i32::MAX as u64),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::VerticalTabsHoverCollapseDelay,
        name: "ui.tabs.vertical_tabs_hover_collapse_delay_ms",
        title: "Vertical tab hover collapse delay",
        description: "Delay in milliseconds before vertical tabs that expanded on hover begin collapsing again. Set to 0 to collapse immediately.",
        default: Integer(200, 0..=i32::MAX as u64),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::VerticalTabsHoverExpandAnimationDuration,
        name: "ui.tabs.vertical_tabs_hover_expand_animation_duration_ms",
        title: "Vertical tab hover expansion animation duration",
        description: "Duration in milliseconds of the vertical tab hover expansion animation. Set to 0 to disable the animation.",
        default: Integer(100, 0..=i32::MAX as u64),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::MaximumDiskCacheSize,
        name: "network.http_cache.maximum_size_mb",
        title: "Maximum disk cache size",
        description: "Limit the space used for the HTTP disk cache, in MiB.",
        default: Integer(5 * 1024, 1..=i64::MAX as u64 / MIB),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::MaximumConnectionsPerDownload,
        name: "downloads.maximum_connections_per_download",
        title: "Maximum connections per download",
        description: "Download a file over up to this many parallel connections when the server supports byte ranges. Set to 1 to always download over a single connection.",
        default: Number(4),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::SplitDownloadsWithoutValidators,
        name: "downloads.split_without_validators",
        title: "Split downloads without server validators",
        description: "Allow multi-connection downloads even when the server sends no ETag or Last-Modified header, without which the browser cannot verify that every connection is being served the same file.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::RestartStalledConnections,
        name: "downloads.restart_stalled_connections",
        title: "Restart stalled download connections",
        description: "When one connection of a multi-connection download stops receiving data, drop it and request the rest of its byte range over a new connection.",
        default: Bool(true),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::DisableHighDynamicRangeSurfaces,
        name: "debug.compositor.disable_high_dynamic_range_surfaces",
        title: "Disable HDR surfaces",
        description: "Draw HDR content into the page tone-mapped to SDR, instead of letting the window server show it in high dynamic range.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::AllowUnsignedExtensions,
        name: "extensions.allow_unsigned",
        title: "Allow unsigned extensions",
        description: "You’ll need to confirm each installation. Turning this off disables unsigned extensions.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::OfferToTrustSelfSignedCertificates,
        name: "security.certificates.offer_to_trust_self_signed",
        title: "Offer to trust self-signed certificates",
        description: "When a site presents a self-signed certificate, ask whether to trust it until Ladybird is closed, instead of refusing to connect. Meant for local and development servers: on a public site, a self-signed certificate may mean someone is intercepting the connection.",
        default: Bool(false),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::OfferToTrustInvalidCertificates,
        name: "security.certificates.offer_to_trust_invalid",
        title: "Offer to trust any certificate that fails verification",
        description: "Also ask for certificates that fail verification for any other reason, such as one that has expired, was issued for another site, or comes from an issuer Ladybird doesn't trust. Any of these may mean someone is intercepting the connection.",
        default: Bool(false),
        depends_on: Some(ConfigVariableId::OfferToTrustSelfSignedCertificates),
    },
    ConfigVariable {
        id: ConfigVariableId::IgnorePointerInBackgroundWindows,
        name: "ui.window.ignore_pointer_in_background_windows",
        title: "Ignore the pointer in background windows",
        description: "Stops background windows showing changes to hovered elements when the cursor moves, and prevents clicks that bring the window forward from activating anything. Disable this to allow interaction with windows in the background.",
        default: Bool(true),
        depends_on: None,
    },
    ConfigVariable {
        id: ConfigVariableId::UpdateCheckInterval,
        name: "updates.check_interval_minutes",
        title: "Update check interval",
        description: "Minutes between update checks after the one at startup, at least 5.",
        default: Integer(4 * 60, 5..=u32::MAX as u64),
        depends_on: None,
    },
];

impl ConfigVariable {
    pub fn is_available(&self, has_update_check: bool) -> bool {
        match self.id {
            ConfigVariableId::IgnorePointerInBackgroundWindows => cfg!(target_os = "macos"),
            ConfigVariableId::UpdateCheckInterval => has_update_check,
            _ => true,
        }
    }

    pub fn default_value(&self) -> Value {
        match self.default {
            Bool(default) => json!(default),
            Integer(default, _) => json!(default),
            Number(default) => json!(default),
        }
    }

    /// The value as it is kept, unless the variable cannot take it. An integer is kept as such however it was written.
    pub fn accept(&self, value: &Value) -> Option<Value> {
        match &self.default {
            Bool(_) => value.is_boolean().then(|| value.clone()),
            Integer(_, range) => integer(value).filter(|value| range.contains(value)).map(Value::from),
            Number(_) => value
                .is_number()
                .then(|| integer::<i64>(value).map_or_else(|| value.clone(), Value::from)),
        }
    }

    /// The value that `read()` returns the number for.
    pub fn value_to_keep(&self, value: u64) -> Value {
        match self.default {
            Bool(_) => json!(value != 0),
            Integer(..) | Number(_) => json!(value),
        }
    }

    /// What code that uses the variable reads for a value that `accept()` returned. A bool is zero or one.
    pub fn read(&self, value: &Value) -> u64 {
        match self.default {
            Bool(default) => value.as_bool().unwrap_or(default).into(),
            Integer(default, _) => value.as_u64().unwrap_or(default),
            Number(default) => integer::<u32>(value).unwrap_or(default).into(),
        }
    }
}
