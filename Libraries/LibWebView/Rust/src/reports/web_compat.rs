/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A report that a website does not work as it should.

use ak::float_format::format_f64;

use super::ReportDetail;
use super::submission::{Attachment, BuildInformation, Contents, json_number, report_line};
use crate::system_description::REPORTED_SYSTEM_FIELDS;

pub struct WebCompatReport<'a> {
    pub url: &'a str,
    pub user_agent: &'a str,
    pub viewport_width: i32,
    pub viewport_height: i32,
    pub device_pixel_ratio: f64,
    pub zoom_level: f64,
    pub browser_version: &'a str,
    pub build: BuildInformation<'a>,
    /// The lines that describe_system_for_report() gave.
    pub system: &'a str,
}

impl WebCompatReport<'_> {
    fn viewport_size(&self) -> String {
        format!("{}x{}", self.viewport_width, self.viewport_height)
    }

    fn zoom_percentage(&self) -> String {
        format!("{}%", (self.zoom_level * 100.0).round_ties_even() as i32)
    }

    /// What the user is shown of the report.
    pub fn details(&self) -> Vec<ReportDetail> {
        let mut details = vec![
            ReportDetail::text("Website", self.url),
            ReportDetail::code("User agent", self.user_agent),
            ReportDetail::text("Viewport size", self.viewport_size()),
            ReportDetail::text("Device pixel ratio", format_f64(self.device_pixel_ratio)),
            ReportDetail::text("Zoom level", self.zoom_percentage()),
            ReportDetail::code("Ladybird version", self.browser_version),
            ReportDetail::text("Platform", self.build.platform),
            ReportDetail::text("Architecture", self.build.architecture),
        ];
        details.extend(
            REPORTED_SYSTEM_FIELDS
                .iter()
                .map(|(name, _)| ReportDetail::text(name, report_line(self.system, name)))
                .filter(|detail| !detail.value.is_empty()),
        );
        details.push(ReportDetail::code("Git commit", self.build.git_commit));
        details
    }

    /// The text attached to the report. The platform features are empty unless the user includes them.
    pub fn diagnostics(&self, build_information: &str, platform_features: &str, page_dumps: Option<&str>) -> String {
        let mut diagnostics = format!(
            "{} web compatibility report, format 1\n{build_information}{}URL: {}\nUser agent: {}\nViewport size: {}\n\
             Device pixel ratio: {}\nZoom level: {}\n{platform_features}",
            self.build.browser_name,
            self.system,
            self.url,
            self.user_agent,
            self.viewport_size(),
            format_f64(self.device_pixel_ratio),
            self.zoom_percentage(),
        );
        if let Some(page_dumps) = page_dumps {
            diagnostics.reserve(page_dumps.len() + 1);
            diagnostics.push('\n');
            diagnostics.push_str(page_dumps);
        }
        diagnostics
    }

    pub fn manifest(&self, description: &str, platform_features: &str, attachments: &[Attachment<'_>]) -> String {
        let mut contents = Contents::new("web_compat", self.browser_version, self.build.build_configuration);
        contents.add_description(description);
        contents.add_text("url", self.url);
        contents.add_text("user_agent", self.user_agent);
        contents.add_text("viewport_size", &self.viewport_size());
        contents.add("device_pixel_ratio", "number", json_number(self.device_pixel_ratio));
        contents.add("zoom_level", "number", json_number(self.zoom_level));
        contents.add_build_information(&self.build);
        contents.add_system_details(self.system);
        if !platform_features.is_empty() {
            contents.add_platform_features(platform_features);
        }
        contents.into_manifest(attachments)
    }
}
