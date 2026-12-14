// SPDX-License-Identifier: GPL-3.0-only
//! Device vendors by MAC prefix, from the IEEE registry (bundled as data/oui/oui.tsv.gz, from the
//! oui-data project, BSD-2-Clause). Looked up on the phone only: no MAC address ever leaves it (Oui.kt).

use std::collections::HashMap;
use std::io::Read;
use std::sync::OnceLock;

static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
static GZ: &[u8] = include_bytes!("../../data/oui/oui.tsv.gz");

fn table() -> &'static HashMap<String, String> {
    TABLE.get_or_init(|| {
        let mut text = String::new();
        let _ = flate2::read::GzDecoder::new(GZ).read_to_string(&mut text);
        let mut m = HashMap::with_capacity(48_000);
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('\t') {
                if k.len() == 6 {
                    m.insert(k.to_string(), v.to_string());
                }
            }
        }
        m
    })
}

/// Loads the table ahead of time (off the main thread).
pub fn warm() {
    let _ = table();
}

/// The locally administered bit is set: a private (random) address, as phones use on Wi-Fi.
pub fn is_randomised(mac: &str) -> bool {
    let hex: String = mac.chars().filter(|c| c.is_ascii_alphanumeric()).take(2).collect();
    u8::from_str_radix(&hex, 16).map(|b| b & 0x02 != 0).unwrap_or(false)
}

/// The vendor of `mac`, or None (also for a randomised address).
pub fn vendor(mac: &str) -> Option<String> {
    let hex: String = mac.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    if hex.len() < 6 || is_randomised(mac) {
        return None;
    }
    table().get(&hex[..6]).map(|n| tidy(n))
}

/// "SAMSUNG ELECTRONICS CO.,LTD" → "Samsung Electronics".
pub fn tidy(name: &str) -> String {
    const SUFFIXES: [&str; 25] = [
        "CO.,LTD", "CO., LTD", "CO.LTD", "CO. LTD", "CO,LTD", "CO, LTD", "CO LTD", "CORPORATION", "CORP", "INC", "LTD", "LIMITED", "GMBH", "LLC", "S.A.", "S.A", "SA", "B.V.", "B.V",
        "BV", "AG", "CO", "COLTD", "SAS", "SPA",
    ];
    let mut s = name.trim().trim_end_matches('.').to_string();
    let upper = s.to_uppercase();
    for suf in SUFFIXES {
        if upper.ends_with(suf) {
            let cut = s.len() - suf.len();
            let before = s[..cut].chars().last();
            if before.is_some_and(|c| c.is_whitespace() || c == ',' || c == '.') {
                s.truncate(cut);
                break;
            }
        }
    }
    let s = s.trim().trim_end_matches([',', '.']).trim().to_string();
    if s == s.to_uppercase() && s.chars().count() > 3 {
        s.to_lowercase()
            .split(' ')
            .map(|w| {
                let mut c = w.chars();
                match c.next() {
                    Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors() {
        assert_eq!(tidy("SAMSUNG ELECTRONICS CO.,LTD"), "Samsung Electronics");
        assert_eq!(tidy("Apple, Inc."), "Apple");
        assert_eq!(tidy("XEROX CORPORATION"), "Xerox");
        assert!(is_randomised("DA:A1:19:00:00:01"));
        assert!(!is_randomised("00:00:01:00:00:01"));
        assert_eq!(vendor("00:00:00:12:34:56").as_deref(), Some("Xerox"));
        assert_eq!(vendor("DA:A1:19:00:00:01"), None);
    }
}
