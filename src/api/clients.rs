// SPDX-License-Identifier: GPL-3.0-only
//! Every device on the network, merged from what the router knows (Clients.kt), WrtCtrl's own block
//! rules (BlockRules.kt), per-device bandwidth (Bandwidth.kt) and recognising this phone
//! (PhoneAddresses.kt).

use std::collections::{BTreeSet, HashMap};

use serde_json::{json, Value};

use super::calls::{norm_mac, Station, UciSection, UciValues, Usage};
use super::{Acl, RouterError, Ubus, J};
use crate::data::{notes, oui};

type R<T> = Result<T, RouterError>;

/// How a device is connected right now.
#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Wired,
    /// On Wi-Fi: `band` like "2g", "5g", "6g"; signal in dBm; rates in kbit/s.
    Wifi { band: String, ssid: String, ifname: String, signal: i64, rx_rate: i64, tx_rate: i64 },
    /// Not seen on the network right now.
    Offline,
}

/// One device on the network.
#[derive(Clone, Debug)]
pub struct NetClient {
    pub mac: String,
    /// Hostname from DHCP or the router's host hints; empty when it never sent one.
    pub hostname: String,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub vendor: Option<String>,
    pub randomised_mac: bool,
    pub link: Link,
    /// Seconds until the DHCP lease runs out; None without a lease, <= 0 for one that doesn't expire.
    pub lease_expires: Option<i64>,
    /// The static lease (uci dhcp host section) for this MAC, if any.
    pub static_lease: Option<UciSection>,
    /// The firewall rule WrtCtrl added to block this device, if any.
    pub block_rule: Option<UciSection>,
    pub nickname: String,
    pub note: String,
    pub usage: Option<Usage>,
    /// The LAN bridge or device it was seen on (for Wake-on-LAN).
    pub dev: String,
}

impl NetClient {
    pub fn online(&self) -> bool {
        self.link != Link::Offline
    }
    pub fn name(&self) -> String {
        if !self.nickname.trim().is_empty() {
            return self.nickname.clone();
        }
        match self.static_lease.as_ref().map(|s| s.opt("name")).filter(|n| !n.is_empty()) {
            Some(n) => n,
            None => self.hostname.clone(),
        }
    }
    /// The name, the vendor, or "Unnamed device".
    pub fn label(&self) -> String {
        let n = self.name();
        if !n.is_empty() {
            return n;
        }
        self.vendor.clone().unwrap_or_else(|| crate::i18n::t("Unnamed device").to_string())
    }
    pub fn ip(&self) -> String {
        self.ipv4.first().or(self.ipv6.first()).cloned().unwrap_or_default()
    }
    pub fn is_static(&self) -> bool {
        self.static_lease.is_some()
    }
    pub fn blocked(&self) -> bool {
        self.block_rule.as_ref().is_some_and(|r| r.flag("enabled", true))
    }
    pub fn signal(&self) -> Option<i64> {
        match &self.link {
            Link::Wifi { signal, .. } => Some(*signal),
            _ => None,
        }
    }
    pub fn band(&self) -> Option<&str> {
        match &self.link {
            Link::Wifi { band, .. } => Some(band),
            _ => None,
        }
    }
    /// This device with the newest Wi-Fi signal and rates from `station`.
    pub fn with_station(mut self, station: Option<&Station>) -> NetClient {
        if let (Link::Wifi { signal, rx_rate, tx_rate, .. }, Some(s)) = (&mut self.link, station) {
            if s.mac == self.mac {
                *signal = s.signal;
                *rx_rate = s.rx_rate;
                *tx_rate = s.tx_rate;
            }
        }
        self
    }
}

/// Name prefix of the firewall rules WrtCtrl adds to block a device from the internet.
pub const BLOCK_RULE_PREFIX: &str = "WrtCtrl block ";

impl Ubus {
    /// Builds the client list from DHCP leases, host hints, the neighbour table and every Wi-Fi
    /// network's association list, plus static leases and WrtCtrl's block rules. Each source is
    /// optional: whatever the login may read is used, the rest is skipped.
    pub async fn load_clients(&self, router_id: &str, usage: &HashMap<String, Usage>) -> Vec<NetClient> {
        let acl = self.acl();
        let can = |o: &str, m: &str| acl.as_ref().is_none_or(|a| a.can_call(o, m));
        let leases_f = async { if can("luci-rpc", "getDHCPLeases") { self.dhcp_leases().await.unwrap_or_default() } else { vec![] } };
        let hints_f = async { if can("luci-rpc", "getHostHints") { self.host_hints().await.unwrap_or_default() } else { vec![] } };
        let neigh_f = async { if acl.as_ref().is_none_or(|a| a.can_exec("/sbin/ip -4 -j neigh show")) { self.neighbours().await } else { vec![] } };
        let wifi_f = async {
            if !can("luci-rpc", "getWirelessDevices") {
                return vec![];
            }
            let radios = self.wireless().await.unwrap_or_default();
            let mut out = vec![];
            for iface in radios.into_iter().flat_map(|r| r.ifaces).filter(|i| !i.ifname.is_empty() && !i.disabled) {
                let st = if can("iwinfo", "assoclist") { self.stations(&iface.ifname).await.unwrap_or_default() } else { vec![] };
                out.push((iface, st));
            }
            out
        };
        let hosts_f = async { if acl.as_ref().is_none_or(|a| a.can_read_uci("dhcp")) { self.uci_get("dhcp", Some("host")).await.unwrap_or_default() } else { vec![] } };
        let rules_f = async { if acl.as_ref().is_none_or(|a| a.can_read_uci("firewall")) { self.uci_get("firewall", Some("rule")).await.unwrap_or_default() } else { vec![] } };
        let (leases, hints, neigh, wifi, hosts, rules) = futures_util::join!(leases_f, hints_f, neigh_f, wifi_f, hosts_f, rules_f);
        // The notes are encrypted at rest, and opening them can ask the keyring: off the async threads.
        let rid = router_id.to_string();
        let notes = tokio::task::spawn_blocking(move || notes::all(&rid)).await.unwrap_or_default();

        let mut macs: Vec<String> = vec![];
        let mut push = |m: &str| {
            if !m.is_empty() && !macs.iter().any(|x| x == m) {
                macs.push(m.to_string());
            }
        };
        leases.iter().for_each(|l| push(&l.mac));
        hints.iter().for_each(|h| push(&h.mac));
        neigh.iter().for_each(|n| push(&n.mac));
        wifi.iter().for_each(|(_, st)| st.iter().for_each(|s| push(&s.mac)));
        for h in &hosts {
            for m in h.words("mac") {
                push(&norm_mac(&m));
            }
        }
        let station_by_mac: HashMap<&str, (&super::calls::WifiIface, &Station)> = wifi.iter().flat_map(|(i, st)| st.iter().map(move |s| (s.mac.as_str(), (i, s)))).collect();

        macs.iter()
            .map(|mac| {
                let my_leases: Vec<_> = leases.iter().filter(|l| &l.mac == mac).collect();
                let hint = hints.iter().find(|h| &h.mac == mac);
                let my_neigh: Vec<_> = neigh.iter().filter(|n| &n.mac == mac).collect();
                let host = hosts.iter().find(|h| h.words("mac").iter().any(|m| &norm_mac(m) == mac)).cloned();
                let rule = rules.iter().find(|r| BlockRules::is_ours(r) && r.words("src_mac").iter().any(|m| &norm_mac(m) == mac)).cloned();
                let mut v4: Vec<String> = vec![];
                let add = |list: &mut Vec<String>, ip: &str| {
                    if !ip.is_empty() && !list.iter().any(|x| x == ip) {
                        list.push(ip.to_string());
                    }
                };
                my_leases.iter().filter(|l| l.ip.contains('.')).for_each(|l| add(&mut v4, &l.ip));
                hint.iter().flat_map(|h| h.ipv4.iter()).for_each(|ip| add(&mut v4, ip));
                my_neigh.iter().filter(|n| n.ip.contains('.')).for_each(|n| add(&mut v4, &n.ip));
                if let Some(h) = &host {
                    add(&mut v4, &h.opt("ip"));
                }
                let mut v6: Vec<String> = vec![];
                my_leases.iter().filter(|l| l.ip.contains(':')).for_each(|l| add(&mut v6, &l.ip));
                hint.iter().flat_map(|h| h.ipv6.iter()).for_each(|ip| add(&mut v6, ip));
                my_neigh.iter().filter(|n| n.ip.contains(':') && !n.ip.starts_with("fe80")).for_each(|n| add(&mut v6, &n.ip));
                let link = if let Some((i, s)) = station_by_mac.get(mac.as_str()) {
                    Link::Wifi { band: i.band.clone(), ssid: i.ssid.clone(), ifname: i.ifname.clone(), signal: s.signal, rx_rate: s.rx_rate, tx_rate: s.tx_rate }
                } else if my_neigh.iter().any(|n| n.online()) {
                    Link::Wired
                } else {
                    Link::Offline
                };
                let note = notes.get(mac);
                NetClient {
                    mac: mac.clone(),
                    hostname: my_leases.iter().find(|l| !l.hostname.is_empty()).map(|l| l.hostname.clone()).or_else(|| hint.map(|h| h.name.clone())).unwrap_or_default(),
                    ipv4: v4,
                    ipv6: v6,
                    vendor: oui::vendor(mac),
                    randomised_mac: oui::is_randomised(mac),
                    link,
                    lease_expires: my_leases.iter().find(|l| l.ip.contains('.')).or(my_leases.first()).map(|l| l.expires),
                    static_lease: host,
                    block_rule: rule,
                    nickname: note.map(|n| n.nickname.clone()).unwrap_or_default(),
                    note: note.map(|n| n.note.clone()).unwrap_or_default(),
                    usage: usage.get(mac).copied(),
                    dev: my_neigh.first().map(|n| n.dev.clone()).unwrap_or_default(),
                }
            })
            .collect()
    }

    /// Stages `ops` with uci (applied later through the apply flow).
    pub async fn stage(&self, ops: &[UciOp]) -> R<()> {
        for op in ops {
            match op {
                UciOp::Add { config, kind, values } => {
                    self.uci_add(config, kind, values).await?;
                }
                UciOp::Set { config, section, values } => self.uci_set(config, section, values).await?,
                UciOp::Delete { config, section, options } => self.uci_delete(config, section, options).await?,
            }
        }
        Ok(())
    }

    pub async fn nlbw_periods(&self) -> R<Vec<Date>> {
        Ok(parse_periods(&self.exec(NLBW, &["-c", "list"], false).await?.stdout))
    }

    pub async fn nlbw_usage(&self, start: Date) -> R<HashMap<String, Usage>> {
        let d = start.to_string();
        Ok(super::calls::parse_usage(&self.exec(NLBW, &["-c", "json", "-g", "mac", "-t", &d], false).await?.stdout))
    }

    /// The last `max` periods for `mac`, oldest first; a period the device didn't use counts as 0.
    pub async fn nlbw_history(&self, mac: &str, max: usize) -> R<Vec<PeriodUsage>> {
        let m = norm_mac(mac);
        let periods = self.nlbw_periods().await?;
        let mut out = vec![];
        for p in periods.iter().skip(periods.len().saturating_sub(max)) {
            let u = self.nlbw_usage(*p).await.ok().and_then(|x| x.get(&m).copied());
            out.push(PeriodUsage { start: *p, rx_bytes: u.map_or(0, |u| u.rx_bytes), tx_bytes: u.map_or(0, |u| u.tx_bytes) });
        }
        Ok(out)
    }

    pub async fn conntrack(&self) -> R<Vec<ConnEntry>> {
        let reply = self.call("luci", "getConntrackList", json!({}), false).await?;
        Ok(parse_conntrack(&reply))
    }
}

// ---------------------------------------------------------------- staged uci changes

/// A staged uci change, so what WrtCtrl will send can be checked (and tested) before it's sent.
#[derive(Clone, Debug, PartialEq)]
pub enum UciOp {
    Add { config: String, kind: String, values: UciValues },
    Set { config: String, section: String, values: UciValues },
    Delete { config: String, section: String, options: Vec<String> },
}

// ---------------------------------------------------------------- block rules

/// How a blocked device's traffic is refused: REJECT tells it at once, DROP leaves it waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockTarget {
    Reject,
    Drop,
}

impl BlockTarget {
    pub fn name(self) -> &'static str {
        match self {
            BlockTarget::Reject => "REJECT",
            BlockTarget::Drop => "DROP",
        }
    }
}

/// A clock time (hours, minutes, seconds).
pub type Time = (u32, u32, u32);

/// When a block applies, in the router's local time: from `start` to `stop` on `days` (0 = Monday …
/// 6 = Sunday; every day when empty). A `stop` earlier than `start` runs past midnight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockSchedule {
    pub start: Time,
    pub stop: Time,
    pub days: BTreeSet<u8>,
}

/// A firewall rule WrtCtrl added to block a device (its name starts with [BLOCK_RULE_PREFIX]).
#[derive(Clone, Debug, PartialEq)]
pub struct BlockRule {
    pub section: String,
    pub macs: Vec<String>,
    /// What follows the prefix in the name: the device's name when it was blocked.
    pub label: String,
    pub target: BlockTarget,
    pub enabled: bool,
    pub schedule: Option<BlockSchedule>,
}

impl BlockRule {
    /// Whether the rule blocks right now, given the clock (`weekday` 0 = Monday, `t`).
    pub fn active_at(&self, weekday: u8, t: Time) -> bool {
        self.enabled && self.schedule.as_ref().is_none_or(|s| BlockRules::in_schedule(s, weekday, t))
    }
}

pub const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const WEEKDAY_FULL: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

/// The rules for building and reading WrtCtrl's block rules. Pure, so they're unit-tested.
pub struct BlockRules;

impl BlockRules {
    /// fw4's time options that WrtCtrl writes; removed again when a schedule is taken off.
    pub const TIME_OPTIONS: [&'static str; 3] = ["start_time", "stop_time", "weekdays"];

    /// Only rules whose name starts with the prefix are WrtCtrl's; every other rule is left alone.
    pub fn is_ours(s: &UciSection) -> bool {
        s.kind == "rule" && s.opt("name").starts_with(BLOCK_RULE_PREFIX)
    }

    pub fn parse(s: &UciSection) -> Option<BlockRule> {
        if !Self::is_ours(s) {
            return None;
        }
        let (start, stop) = (Self::parse_time(&s.opt("start_time")), Self::parse_time(&s.opt("stop_time")));
        let days = Self::parse_weekdays(&s.opt("weekdays"));
        Some(BlockRule {
            section: s.name.clone(),
            macs: s.words("src_mac").iter().map(|m| norm_mac(m)).filter(|m| !m.is_empty()).collect(),
            label: s.opt("name").trim_start_matches(BLOCK_RULE_PREFIX).to_string(),
            target: if s.opt("target").eq_ignore_ascii_case("DROP") { BlockTarget::Drop } else { BlockTarget::Reject },
            enabled: s.flag("enabled", true),
            schedule: match (start, stop) {
                (Some(a), Some(b)) => Some(BlockSchedule { start: a, stop: b, days }),
                _ => None,
            },
        })
    }

    /// "H", "H:M" or "H:M:S" as fw4 accepts them; None for anything else.
    pub fn parse_time(raw: &str) -> Option<Time> {
        let parts: Vec<&str> = raw.trim().split(':').collect();
        if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || p.len() > 2 || !p.chars().all(|c| c.is_ascii_digit())) {
            return None;
        }
        let n: Vec<u32> = parts.iter().map(|p| p.parse().unwrap_or(99)).collect();
        let (h, m, s) = (n[0], *n.get(1).unwrap_or(&0), *n.get(2).unwrap_or(&0));
        (h <= 23 && m <= 59 && s <= 59).then_some((h, m, s))
    }

    pub fn format_time(t: Time) -> String {
        format!("{:02}:{:02}", t.0, t.1)
    }

    /// fw4's weekdays: names matched by prefix, ignoring case. A leading "!" means "every day except".
    /// Unknown names give "every day" (empty).
    pub fn parse_weekdays(raw: &str) -> BTreeSet<u8> {
        let mut s = raw.trim();
        if s.is_empty() {
            return BTreeSet::new();
        }
        let invert = s.starts_with('!');
        if invert {
            s = s[1..].trim();
        }
        let mut days = BTreeSet::new();
        for token in s.split_whitespace() {
            let t = token.to_lowercase();
            match WEEKDAY_FULL.iter().position(|d| !t.is_empty() && d.starts_with(&t)) {
                Some(i) => {
                    days.insert(i as u8);
                }
                None => return BTreeSet::new(),
            }
        }
        let result: BTreeSet<u8> = if invert { (0..7).filter(|d| !days.contains(d)).collect() } else { days };
        if result.len() == 7 { BTreeSet::new() } else { result }
    }

    pub fn format_weekdays(days: &BTreeSet<u8>) -> String {
        days.iter().filter(|&&d| d < 7).map(|&d| WEEKDAYS[d as usize]).collect::<Vec<_>>().join(" ")
    }

    pub fn in_schedule(s: &BlockSchedule, weekday: u8, t: Time) -> bool {
        if !s.days.is_empty() && !s.days.contains(&weekday) {
            return false;
        }
        if s.start <= s.stop { t >= s.start && t < s.stop } else { t >= s.start || t < s.stop }
    }

    pub fn valid_schedule(s: &BlockSchedule) -> bool {
        s.start != s.stop
    }

    /// The rule name for a device: the prefix and its name (or MAC), kept short and on one line.
    pub fn rule_name(label: &str, mac: &str) -> String {
        let clean: String = label.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let clean = clean.trim();
        let l = if clean.is_empty() { mac.to_string() } else { clean.to_string() };
        format!("{BLOCK_RULE_PREFIX}{}", l.chars().take(48).collect::<String>())
    }

    fn schedule_values(s: &BlockSchedule) -> Option<UciValues> {
        if !Self::valid_schedule(s) {
            return None;
        }
        let mut v: UciValues = vec![("start_time".into(), Self::format_time(s.start).into()), ("stop_time".into(), Self::format_time(s.stop).into())];
        if !s.days.is_empty() && s.days.len() < 7 {
            v.push(("weekdays".into(), Self::format_weekdays(&s.days).into()));
        }
        Some(v)
    }

    /// Blocking a device that isn't blocked yet: a rule from the LAN zone to the WAN zone, everything from `mac`.
    pub fn block_ops(mac: &str, label: &str, target: BlockTarget, schedule: Option<&BlockSchedule>) -> Option<Vec<UciOp>> {
        let m = norm_mac(mac);
        if m.is_empty() {
            return None;
        }
        let mut values: UciValues = vec![
            ("name".into(), Self::rule_name(label, &m).into()),
            ("src".into(), "lan".into()),
            ("dest".into(), "wan".into()),
            ("src_mac".into(), m.into()),
            ("proto".into(), "all".into()),
            ("target".into(), target.name().into()),
        ];
        if let Some(s) = schedule {
            values.extend(Self::schedule_values(s)?);
        }
        Some(vec![UciOp::Add { config: "firewall".into(), kind: "rule".into(), values }])
    }

    /// Changing how an existing block works. Refuses a section that isn't one of WrtCtrl's rules.
    pub fn update_ops(rule: &UciSection, target: BlockTarget, schedule: Option<&BlockSchedule>) -> Option<Vec<UciOp>> {
        if !Self::is_ours(rule) {
            return None;
        }
        let mut set: UciValues = vec![("target".into(), target.name().into()), ("enabled".into(), "1".into())];
        let mut delete: Vec<String> = vec![];
        match schedule {
            None => delete.extend(Self::TIME_OPTIONS.iter().filter(|o| !rule.opt(o).is_empty()).map(|o| o.to_string())),
            Some(s) => {
                let v = Self::schedule_values(s)?;
                let has_days = v.iter().any(|(k, _)| k == "weekdays");
                set.extend(v);
                if !has_days && !rule.opt("weekdays").is_empty() {
                    delete.push("weekdays".into());
                }
            }
        }
        let mut ops = vec![UciOp::Set { config: "firewall".into(), section: rule.name.clone(), values: set }];
        if !delete.is_empty() {
            ops.push(UciOp::Delete { config: "firewall".into(), section: rule.name.clone(), options: delete });
        }
        Some(ops)
    }

    /// Removing a block. Refuses any rule that isn't WrtCtrl's. With a `mac`, the other devices of a rule that
    /// blocks several stay blocked.
    pub fn unblock_ops(rule: &UciSection, mac: Option<&str>) -> Option<Vec<UciOp>> {
        if !Self::is_ours(rule) {
            return None;
        }
        let left: Vec<String> = rule.words("src_mac").into_iter().filter(|m| mac.is_some_and(|x| norm_mac(m) != norm_mac(x))).collect();
        let (config, section) = ("firewall".into(), rule.name.clone());
        Some(vec![if left.is_empty() { UciOp::Delete { config, section, options: vec![] } } else { UciOp::Set { config, section, values: vec![("src_mac".into(), left.into())] } }])
    }

    /// Puts a block that was just removed back as it was.
    pub fn again_ops(rule: &UciSection) -> Option<Vec<UciOp>> {
        let o = rule.options.as_object().filter(|_| Self::is_ours(rule))?;
        let values = o.iter().map(|(k, v)| (k.clone(), if v.is_array() { rule.list(k).into() } else { rule.opt(k).into() })).collect();
        Some(vec![UciOp::Add { config: "firewall".into(), kind: "rule".into(), values }])
    }
}

// ---------------------------------------------------------------- this phone

/// Lower case, without a zone (%wlan0) or prefix length, so IPv6 forms compare equal.
pub fn normalise_ip(ip: &str) -> String {
    ip.trim().split('%').next().unwrap_or("").split('/').next().unwrap_or("").to_lowercase()
}

/// Whether a device is the phone WrtCtrl runs on: one of its addresses is one of the phone's own.
pub fn is_this_phone(device_ips: &[String], phone_ips: &[String]) -> bool {
    let phone: Vec<String> = phone_ips.iter().map(|i| normalise_ip(i)).filter(|i| !i.is_empty()).collect();
    device_ips.iter().any(|d| phone.contains(&normalise_ip(d)))
}

/// The phone's own IP addresses on every network (from /proc: IPv4 local routes, IPv6 addresses).
pub fn phone_addresses() -> Vec<String> {
    let mut out = vec![];
    if let Ok(t) = std::fs::read_to_string("/proc/net/fib_trie") {
        let mut last: Option<String> = None;
        for line in t.lines() {
            let l = line.trim();
            if let Some(ip) = l.strip_prefix("|-- ") {
                last = Some(ip.to_string());
            } else if l.contains("host LOCAL") {
                if let Some(ip) = &last {
                    if !ip.starts_with("127.") && !out.contains(ip) {
                        out.push(ip.clone());
                    }
                }
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string("/proc/net/if_inet6") {
        for line in t.lines() {
            let Some(hex) = line.split_whitespace().next().filter(|h| h.len() == 32) else { continue };
            let groups: Vec<String> = (0..8).map(|i| format!("{:x}", u16::from_str_radix(&hex[i * 4..i * 4 + 4], 16).unwrap_or(0))).collect();
            let ip = compress_v6(&groups);
            if ip != "::1" {
                out.push(ip);
            }
        }
    }
    out
}

fn compress_v6(groups: &[String]) -> String {
    // The longest run of zero groups becomes "::".
    let (mut best, mut best_len, mut i) = (usize::MAX, 0, 0);
    while i < groups.len() {
        if groups[i] == "0" {
            let s = i;
            while i < groups.len() && groups[i] == "0" {
                i += 1;
            }
            if i - s > best_len && i - s > 1 {
                best = s;
                best_len = i - s;
            }
        } else {
            i += 1;
        }
    }
    if best == usize::MAX {
        return groups.join(":");
    }
    format!("{}::{}", groups[..best].join(":"), groups[best + best_len..].join(":"))
}

// ---------------------------------------------------------------- bandwidth

pub const NLBW: &str = "/usr/sbin/nlbw";

/// What the login and the router allow for bandwidth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandwidthSource {
    Nlbwmon,
    Conntrack,
    None,
}

/// A calendar date (year, month, day).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(pub i32, pub u32, pub u32);

impl std::fmt::Display for Date {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.0, self.1, self.2)
    }
}

impl Date {
    pub fn parse(s: &str) -> Option<Date> {
        let p: Vec<&str> = s.trim().split('-').collect();
        if p.len() != 3 || p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 {
            return None;
        }
        let d = Date(p[0].parse().ok()?, p[1].parse().ok()?, p[2].parse().ok()?);
        (1..=12).contains(&d.1).then_some(())?;
        (1..=31).contains(&d.2).then_some(d)
    }
    /// Days since 1970-01-01.
    pub fn days(self) -> i64 {
        let (y, m, d) = (self.0 as i64, self.1 as i64, self.2 as i64);
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = (m + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146_097 + doe - 719_468
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeriodUsage {
    pub start: Date,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
}

impl PeriodUsage {
    pub fn total(&self) -> i64 {
        self.rx_bytes + self.tx_bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeriodLength {
    Day,
    Week,
    Month,
    Other,
}

/// One tracked connection; `key` identifies it between two samples.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnEntry {
    pub key: String,
    pub src: String,
    pub dst: String,
    pub bytes: i64,
}

pub fn can_read_nlbw_periods(acl: &Acl) -> bool {
    acl.can_exec(&format!("{NLBW} -c list")) && acl.can_exec(&format!("{NLBW} -c json -g mac -t 2026-01-01"))
}

pub fn bandwidth_source(acl: &Acl, nlbw_installed: bool) -> BandwidthSource {
    if nlbw_installed && can_read_nlbw_periods(acl) {
        BandwidthSource::Nlbwmon
    } else if acl.can_call("luci", "getConntrackList") {
        BandwidthSource::Conntrack
    } else {
        BandwidthSource::None
    }
}

/// `nlbw -c list`: one YYYY-MM-DD per line.
pub fn parse_periods(stdout: &str) -> Vec<Date> {
    let mut v: Vec<Date> = stdout.lines().filter_map(Date::parse).collect();
    v.sort();
    v.dedup();
    v
}

pub fn period_length(periods: &[Date]) -> PeriodLength {
    if periods.len() < 2 {
        return PeriodLength::Other;
    }
    let gaps: Vec<i64> = periods.windows(2).map(|w| w[1].days() - w[0].days()).collect();
    if gaps.iter().all(|&g| g == 1) {
        PeriodLength::Day
    } else if gaps.iter().all(|&g| g == 7) {
        PeriodLength::Week
    } else if periods.windows(2).all(|w| w[0].2 == w[1].2 && ((w[1].0 * 12 + w[1].1 as i32) - (w[0].0 * 12 + w[0].1 as i32)) == 1) {
        PeriodLength::Month
    } else {
        PeriodLength::Other
    }
}

/// `luci.getConntrackList`: `{ result: [ { layer3, layer4, src, dst, sport, dport, bytes, … } ] }`.
pub fn parse_conntrack(reply: &Value) -> Vec<ConnEntry> {
    reply
        .a("result")
        .iter()
        .filter_map(|e| {
            let (src, dst) = (e.st("src"), e.st("dst"));
            if src.is_empty() || dst.is_empty() {
                return None;
            }
            let key = [e.st("layer3"), e.st("layer4"), src.clone(), e.st("sport"), dst.clone(), e.st("dport")].join("|");
            Some(ConnEntry { key, src: src.to_lowercase(), dst: dst.to_lowercase(), bytes: e.int("bytes", 0) })
        })
        .collect()
}

/// Bytes per second of the device with `ips` between two samples `seconds` apart (an estimate).
pub fn rate(before: &[ConnEntry], after: &[ConnEntry], ips: &[String], seconds: f64) -> f64 {
    if seconds <= 0.0 {
        return 0.0;
    }
    let mine: Vec<String> = ips.iter().map(|i| normalise_ip(i)).filter(|i| !i.is_empty()).collect();
    if mine.is_empty() {
        return 0.0;
    }
    let old: HashMap<&str, i64> = before.iter().map(|c| (c.key.as_str(), c.bytes)).collect();
    let mut total = 0i64;
    for c in after {
        if !mine.contains(&c.src) && !mine.contains(&c.dst) {
            continue;
        }
        total += match old.get(c.key.as_str()) {
            Some(&p) if c.bytes >= p => c.bytes - p,
            _ => c.bytes,
        };
    }
    total as f64 / seconds
}

/// Whether conntrack counts bytes at all (nf_conntrack_acct on).
pub fn counts_bytes(entries: &[ConnEntry]) -> bool {
    entries.is_empty() || entries.iter().any(|e| e.bytes > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, opts: Value) -> UciSection {
        let mut o = opts;
        o["name"] = json!(name);
        UciSection { name: "cfg01".into(), kind: "rule".into(), options: o, ..Default::default() }
    }

    #[test]
    fn blocks() {
        let ops = BlockRules::block_ops("aa:bb:cc:dd:ee:ff", "Alex's tablet", BlockTarget::Drop, Some(&BlockSchedule { start: (22, 0, 0), stop: (7, 0, 0), days: [0, 1].into() })).unwrap();
        let UciOp::Add { values, .. } = &ops[0] else { panic!() };
        assert!(values.contains(&("name".into(), "WrtCtrl block Alex's tablet".into())));
        assert!(values.contains(&("target".into(), "DROP".into())));
        assert!(values.contains(&("weekdays".into(), "Mon Tue".into())));
        assert!(values.contains(&("src_mac".into(), "AA:BB:CC:DD:EE:FF".into())));
        let other = rule("Allow-Ping", json!({}));
        assert!(BlockRules::unblock_ops(&other, None).is_none() && BlockRules::again_ops(&other).is_none());
        assert!(BlockRules::update_ops(&other, BlockTarget::Reject, None).is_none());
        let ours = rule("WrtCtrl block tv", json!({ "src_mac": "aa:bb:cc:dd:ee:ff", "start_time": "22:00", "stop_time": "07:00", "weekdays": "Sat Sun" }));
        let r = BlockRules::parse(&ours).unwrap();
        assert_eq!(r.label, "tv");
        // Back as it was; and of several devices only the one it's about.
        let UciOp::Add { values, .. } = &BlockRules::again_ops(&ours).unwrap()[0] else { panic!() };
        assert_eq!(values.len(), 5);
        assert!(values.contains(&("weekdays".into(), "Sat Sun".into())));
        assert!(matches!(&BlockRules::unblock_ops(&ours, Some("AA:BB:CC:DD:EE:FF")).unwrap()[0], UciOp::Delete { options, .. } if options.is_empty()));
        let two = rule("WrtCtrl block two", json!({ "src_mac": ["AA:BB:CC:DD:EE:FF", "AA:BB:CC:DD:EE:01"] }));
        assert_eq!(BlockRules::unblock_ops(&two, Some("aa:bb:cc:dd:ee:ff")).unwrap(), vec![UciOp::Set { config: "firewall".into(), section: "cfg01".into(), values: vec![("src_mac".into(), vec!["AA:BB:CC:DD:EE:01".to_string()].into())] }]);
        assert!(matches!(&BlockRules::unblock_ops(&two, None).unwrap()[0], UciOp::Delete { .. }));
        assert_eq!(r.schedule.as_ref().unwrap().days, [5, 6].into());
        let up = BlockRules::update_ops(&ours, BlockTarget::Reject, None).unwrap();
        assert_eq!(up.len(), 2);
        assert!(BlockRules::in_schedule(r.schedule.as_ref().unwrap(), 5, (23, 0, 0)));
        assert!(BlockRules::in_schedule(r.schedule.as_ref().unwrap(), 6, (6, 0, 0)));
        assert!(!BlockRules::in_schedule(r.schedule.as_ref().unwrap(), 6, (8, 0, 0)));
        assert!(!BlockRules::in_schedule(r.schedule.as_ref().unwrap(), 0, (23, 0, 0)));
        assert_eq!(BlockRules::parse_weekdays("!Sat Sun"), [0, 1, 2, 3, 4].into());
        assert_eq!(BlockRules::parse_weekdays("Monday Tue Wed Thu Fri Sat Sun"), BTreeSet::new());
        assert_eq!(BlockRules::parse_time("7"), Some((7, 0, 0)));
        assert_eq!(BlockRules::parse_time("24:00"), None);
    }

    #[test]
    fn bandwidth() {
        let p = parse_periods("2026-01-01\n2026-02-01\n2026-03-01\n");
        assert_eq!(period_length(&p), PeriodLength::Month);
        let d = parse_periods("2026-01-01\n2026-01-02\n");
        assert_eq!(period_length(&d), PeriodLength::Day);
        let a = parse_conntrack(&json!({ "result": [ { "layer3": "ipv4", "layer4": "tcp", "src": "192.168.0.5", "dst": "1.1.1.1", "sport": "1", "dport": "443", "bytes": 1000 } ] }));
        let b = parse_conntrack(&json!({ "result": [ { "layer3": "ipv4", "layer4": "tcp", "src": "192.168.0.5", "dst": "1.1.1.1", "sport": "1", "dport": "443", "bytes": 4000 } ] }));
        assert_eq!(rate(&a, &b, &["192.168.0.5".into()], 3.0), 1000.0);
        assert_eq!(Date(2026, 1, 1).days() - Date(2025, 12, 31).days(), 1);
    }

    #[test]
    fn phone() {
        assert!(is_this_phone(&["fe80::1%wlan0".into()], &["FE80::1".into()]));
        assert_eq!(compress_v6(&["fd00".into(), "0".into(), "0".into(), "0".into(), "0".into(), "0".into(), "0".into(), "1".into()]), "fd00::1");
    }
}
