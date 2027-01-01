/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The temporal dimension of media fragments, https://www.w3.org/TR/media-frags/#naming-time

use liburl_rust::url::percent_decode_bytes;

/// The start time in seconds that `fragment`, the fragment of the URL of a media resource, indicates, if any.
pub(super) fn start_time(fragment: &str) -> Option<f64> {
    // NB: Where a dimension occurs more than once, the last valid one counts.
    fragment
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(name, _)| percent_decode_bytes(name.as_bytes()) == b"t")
        .filter_map(|(_, value)| start_of_interval(&String::from_utf8(percent_decode_bytes(value.as_bytes())).ok()?))
        .next_back()
}

/// The start of `interval`, a start time and an end time of which one can be missing.
fn start_of_interval(interval: &str) -> Option<f64> {
    let interval = interval.strip_prefix("npt:").unwrap_or(interval);
    let Some((start, end)) = interval.split_once(',') else {
        return seconds_from_normal_play_time(interval);
    };
    let start = if start.is_empty() {
        0.0
    } else {
        seconds_from_normal_play_time(start)?
    };
    // FIXME: Stop the playback at the end time.
    (seconds_from_normal_play_time(end)? > start).then_some(start)
}

/// https://www.w3.org/TR/media-frags/#npttimedef
fn seconds_from_normal_play_time(time: &str) -> Option<f64> {
    fn number(digits: &str) -> Option<f64> {
        (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| digits.parse().ok())
            .flatten()
    }
    // The minutes, and the seconds after them, have two digits and are less than 60.
    fn sexagesimal(digits: &str) -> Option<f64> {
        number(digits).filter(|&value| digits.len() == 2 && value < 60.0)
    }

    let (whole, fraction) = time.split_once('.').unwrap_or((time, ""));
    let fraction = if fraction.is_empty() {
        0.0
    } else {
        number(fraction)?;
        format!("0.{fraction}").parse().ok()?
    };
    let fields: Vec<&str> = whole.split(':').collect();
    let whole = match fields[..] {
        [seconds] => number(seconds)?,
        [minutes, seconds] => sexagesimal(minutes)? * 60.0 + sexagesimal(seconds)?,
        [hours, minutes, seconds] => number(hours)? * 3600.0 + sexagesimal(minutes)? * 60.0 + sexagesimal(seconds)?,
        _ => return None,
    };
    Some(whole + fraction)
}

#[cfg(test)]
mod tests {
    use super::start_time;

    #[test]
    fn reads_the_start_time() {
        for (fragment, expected) in [
            ("t=4,7", 4.0),
            ("t=10", 10.0),
            ("t=10.5", 10.5),
            ("t=10.", 10.0),
            ("t=,7", 0.0),
            ("t=npt:3", 3.0),
            ("t=%6Ept%3A3", 3.0),
            ("%74=3", 3.0),
            ("t=01:02", 62.0),
            ("t=1:00:01.25", 3601.25),
            ("u=12&t=3", 3.0),
            ("t=2&t=5&t=x", 5.0),
        ] {
            assert_eq!(start_time(fragment), Some(expected), "{fragment}");
        }
    }

    #[test]
    fn ignores_an_invalid_time() {
        for fragment in [
            "",
            "t",
            "t=",
            "t=-1",
            "t=x",
            "t=4,",
            "t=,",
            "t=7,4",
            "t=4,4",
            "t=1:02",
            "t=00:60",
            "t=1:2:3",
            "t=.5",
            "t=1e3",
            "t=1,2,3",
            "T=3",
            "t=smpte:00:00:01",
            "t=%ff",
        ] {
            assert_eq!(start_time(fragment), None, "{fragment}");
        }
    }
}
