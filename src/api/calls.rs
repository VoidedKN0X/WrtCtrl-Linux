// SPDX-License-Identifier: GPL-3.0-only
//! Typed calls for everything WrtCtrl reads from or does on a router (RouterApi.kt, Board.kt, Uci.kt,
//! Backup.kt, LogMerge.kt), each checked against OpenWrt 25.12's ubus objects and LuCI's own use of
//! them. Replies are parsed leniently: a missing field gives the default, never a failure.

use serde_json::{json, Map, Value};

use super::{RouterError, Ubus, J, PACKAGE_MANAGER};

type R<T> = Result<T, RouterError>;

// ---------------------------------------------------------------- board

/// `system.board`: what the router is and which OpenWrt it runs. Every field is optional.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardInfo {
    pub hostname: String,
    pub model: String,
    pub kernel: String,
    pub board_name: String,
    pub version: String,
    pub target: String,
    pub description: String,
}

impl BoardInfo {
    pub fn parse(d: &Value) -> BoardInfo {
        let r = d.o("release");
        BoardInfo { hostname: d.st("hostname"), model: d.st("model"), kernel: d.st("kernel"), board_name: d.st("board_name"), version: r.st("version"), target: r.st("target"), description: r.st("description") }
    }
}

// ---------------------------------------------------------------- system

/// `system.info`. Memory in bytes, load as the usual 1/5/15-minute averages.
#[derive(Clone, Debug, Default)]
pub struct SystemInfo {
    pub uptime: i64,
    pub load: Vec<f64>,
    pub mem_total: i64,
    pub mem_free: i64,
    pub mem_available: i64,
    pub mem_buffered: i64,
    pub mem_cached: i64,
    pub swap_total: i64,
    pub swap_free: i64,
}

impl SystemInfo {
    pub fn mem_used(&self) -> i64 {
        if self.mem_available > 0 { self.mem_total - self.mem_available } else { self.mem_total - self.mem_free - self.mem_buffered - self.mem_cached }
    }
    pub fn mem_fraction(&self) -> f64 {
        if self.mem_total > 0 { self.mem_used() as f64 / self.mem_total as f64 } else { 0.0 }
    }
}

/// One mounted filesystem from `luci.getMountPoints`.
#[derive(Clone, Debug, Default)]
pub struct Mount {
    pub mount: String,
    pub size: i64,
    pub free: i64,
}

impl Mount {
    pub fn used(&self) -> i64 {
        (self.size - self.free).max(0)
    }
    pub fn fraction(&self) -> f64 {
        if self.size > 0 { self.used() as f64 / self.size as f64 } else { 0.0 }
    }
}

/// Where settings and installed packages live: the overlay on flash routers, the root filesystem on x86.
pub fn storage(mounts: &[Mount]) -> Option<Mount> {
    mounts.iter().find(|m| m.mount == "/overlay").or_else(|| mounts.iter().find(|m| m.mount == "/")).cloned()
}

/// CPU time counters from /proc/stat ("cpu" line): busy and total jiffies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuTimes {
    pub busy: i64,
    pub total: i64,
}

pub fn parse_cpu(text: &str) -> Option<CpuTimes> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let n: Vec<i64> = line.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if n.len() < 4 {
        return None;
    }
    // user nice system idle iowait irq softirq steal
    let idle = n[3] + n.get(4).copied().unwrap_or(0);
    let total: i64 = n.iter().take(8).sum();
    Some(CpuTimes { busy: total - idle, total })
}

pub fn cpu_fraction(prev: Option<CpuTimes>, now: Option<CpuTimes>) -> Option<f64> {
    let (p, n) = (prev?, now?);
    let dt = n.total - p.total;
    if dt <= 0 {
        return None;
    }
    Some(((n.busy - p.busy) as f64 / dt as f64).clamp(0.0, 1.0))
}

/// Result of `file.exec`.
#[derive(Clone, Debug, Default)]
pub struct ExecResult {
    pub code: i64,
    pub stdout: String,
    pub stderr: String,
}

// ---------------------------------------------------------------- interfaces and devices

#[derive(Clone, Debug, Default, PartialEq)]
pub struct IpAddr {
    pub address: String,
    pub mask: i64,
}

impl std::fmt::Display for IpAddr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.mask > 0 { write!(f, "{}/{}", self.address, self.mask) } else { f.write_str(&self.address) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Route {
    pub target: String,
    pub mask: i64,
    pub nexthop: String,
}

/// One logical interface from `network.interface.dump` (lan, wan, wan6, …).
#[derive(Clone, Debug, Default)]
pub struct NetInterface {
    pub name: String,
    pub up: bool,
    pub pending: bool,
    pub proto: String,
    pub device: String,
    pub l3_device: String,
    pub uptime: i64,
    pub ipv4: Vec<IpAddr>,
    pub ipv6: Vec<IpAddr>,
    pub ipv6_prefixes: Vec<IpAddr>,
    pub routes: Vec<Route>,
    pub dns: Vec<String>,
    pub errors: Vec<String>,
}

impl NetInterface {
    pub fn gateway(&self) -> Option<String> {
        self.routes.iter().find(|r| (r.target == "0.0.0.0" || r.target == "::") && r.mask == 0).map(|r| r.nexthop.clone())
    }
    /// The device carrying the traffic: the layer-3 device once up (pppoe-wan), the configured one otherwise.
    pub fn stats_device(&self) -> String {
        if self.l3_device.is_empty() { self.device.clone() } else { self.l3_device.clone() }
    }
}

fn ips(a: &[Value]) -> Vec<IpAddr> {
    a.iter().map(|i| IpAddr { address: i.st("address"), mask: i.int("mask", 0) }).collect()
}

pub fn parse_interfaces(d: &Value) -> Vec<NetInterface> {
    d.a("interface")
        .iter()
        .map(|i| NetInterface {
            name: i.st("interface"),
            up: i.flag("up", false),
            pending: i.flag("pending", false),
            proto: i.st("proto"),
            device: i.st("device"),
            l3_device: i.st("l3_device"),
            uptime: i.int("uptime", 0),
            ipv4: ips(i.a("ipv4-address")),
            ipv6: ips(i.a("ipv6-address")),
            ipv6_prefixes: i
                .a("ipv6-prefix-assignment")
                .iter()
                .map(|p| {
                    let local = p.o("local-address");
                    if local.is_object() { IpAddr { address: local.st("address"), mask: local.int("mask", 0) } } else { IpAddr { address: p.st("address"), mask: p.int("mask", 0) } }
                })
                .collect(),
            routes: i.a("route").iter().map(|r| Route { target: r.st("target"), mask: r.int("mask", 0), nexthop: r.st("nexthop") }).collect(),
            dns: i.a("dns-server").iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
            errors: i.a("errors").iter().map(|e| [e.st("subsystem"), e.st("code")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(": ")).collect(),
        })
        .collect()
}

/// The WAN: the interface called "wan", or else the first IPv4 interface with a default route.
pub fn wan(list: &[NetInterface]) -> Option<&NetInterface> {
    list.iter().find(|i| i.name == "wan").or_else(|| list.iter().find(|i| i.name != "loopback" && !i.ipv4.is_empty() && i.gateway().is_some()))
}

pub fn wan6(list: &[NetInterface]) -> Option<&NetInterface> {
    list.iter().find(|i| i.name == "wan6")
}

/// Traffic counters of a network device.
#[derive(Clone, Debug, Default)]
pub struct DeviceStats {
    pub rx_bytes: i64,
    pub tx_bytes: i64,
}

fn parse_device(d: &Value) -> DeviceStats {
    let st = d.o("statistics");
    DeviceStats { rx_bytes: st.int("rx_bytes", 0), tx_bytes: st.int("tx_bytes", 0) }
}

// ---------------------------------------------------------------- clients

#[derive(Clone, Debug, Default)]
pub struct DhcpLease {
    pub mac: String,
    pub ip: String,
    pub hostname: String,
    pub expires: i64,
}

#[derive(Clone, Debug, Default)]
pub struct HostHint {
    pub mac: String,
    pub name: String,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
}

/// A neighbour (ARP / NDP) entry; `state` like REACHABLE, STALE, FAILED.
#[derive(Clone, Debug, Default)]
pub struct Neighbour {
    pub ip: String,
    pub mac: String,
    pub dev: String,
    pub state: String,
}

impl Neighbour {
    pub fn online(&self) -> bool {
        matches!(self.state.as_str(), "REACHABLE" | "DELAY" | "PROBE" | "STALE" | "PERMANENT")
    }
}

/// Upper-case, colon-separated MAC address, or "" for anything that isn't one.
pub fn norm_mac(mac: &str) -> String {
    let hex: String = mac.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return String::new();
    }
    hex.as_bytes().chunks(2).map(|c| String::from_utf8_lossy(c).to_string()).collect::<Vec<_>>().join(":")
}

// ---------------------------------------------------------------- Wi-Fi

/// One Wi-Fi network (wifi-iface) on a radio.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WifiIface {
    pub section: String,
    pub radio: String,
    pub ifname: String,
    pub ssid: String,
    pub network: Vec<String>,
    pub encryption: String,
    pub mode: String,
    pub disabled: bool,
    pub up: bool,
    pub band: String,
}

impl WifiIface {
    /// A guest network: on an interface called "guest", or with "guest" in its name.
    pub fn is_guest(&self) -> bool {
        self.network.iter().any(|n| n.to_lowercase().contains("guest")) || self.ssid.to_lowercase().contains("guest")
    }
}

#[derive(Clone, Debug, Default)]
pub struct WifiRadio {
    pub name: String,
    pub up: bool,
    pub disabled: bool,
    pub band: String,
    pub channel: String,
    pub htmode: String,
    pub txpower: String,
    pub ifaces: Vec<WifiIface>,
}

pub fn parse_wireless(d: &Value) -> Vec<WifiRadio> {
    let Some(m) = d.as_object() else { return vec![] };
    m.iter()
        .filter(|(_, v)| v.is_object())
        .map(|(name, r)| {
            let cfg = r.o("config");
            let band = cfg.s("band").or_else(|| cfg.s("hwmode")).unwrap_or_default();
            WifiRadio {
                name: name.clone(),
                up: r.flag("up", false),
                disabled: r.flag("disabled", false) || cfg.flag("disabled", false),
                band: band.clone(),
                channel: cfg.st("channel"),
                htmode: cfg.st("htmode"),
                txpower: cfg.st("txpower"),
                ifaces: r
                    .a("interfaces")
                    .iter()
                    .map(|i| {
                        let ic = i.o("config");
                        WifiIface {
                            section: i.st("section"),
                            radio: name.clone(),
                            ifname: i.st("ifname"),
                            ssid: ic.st("ssid"),
                            network: ic.strs("network"),
                            encryption: ic.st("encryption"),
                            mode: ic.st("mode"),
                            disabled: ic.flag("disabled", false),
                            up: !i.st("ifname").is_empty() && r.flag("up", false) && !ic.flag("disabled", false),
                            band: band.clone(),
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

/// One associated Wi-Fi station from `iwinfo.assoclist`. Rates in kbit/s.
#[derive(Clone, Debug, Default)]
pub struct Station {
    pub mac: String,
    pub signal: i64,
    pub rx_rate: i64,
    pub tx_rate: i64,
}

// ---------------------------------------------------------------- services, logs, packages

#[derive(Clone, Debug, Default)]
pub struct Service {
    pub name: String,
    pub enabled: bool,
    pub running: bool,
}

/// One line of the system log. `id` is logd's own line number (counting up by one), or -1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogLine {
    /// Unix ms.
    pub time: i64,
    pub source: String,
    pub priority: i64,
    pub msg: String,
    pub id: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PackageUpdate {
    pub name: String,
    pub installed: String,
    pub available: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageManager {
    Apk,
    Opkg,
}

/// "name-1.2-r3 x86_64 {feed} (License) [upgradable from: name-1.1-r1]" → name, 1.1-r1, 1.2-r3.
pub fn parse_apk_upgradable(line: &str) -> Option<PackageUpdate> {
    let from = line.split_once("[upgradable from: ")?.1.split(']').next()?.trim();
    if from.is_empty() {
        return None;
    }
    let (name, new) = split_apk(line.split(' ').next()?)?;
    let old = split_apk(from).map(|(_, v)| v).unwrap_or_else(|| from.to_string());
    Some(PackageUpdate { name, installed: old, available: new })
}

/// apk's "name-version-rN" into name and "version-rN" (versions themselves contain no '-').
fn split_apk(full: &str) -> Option<(String, String)> {
    let dash_r = full.rfind("-r")?;
    let rel = &full[dash_r + 2..];
    if rel.is_empty() || !rel.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let base = &full[..dash_r];
    let dash = base.rfind('-')?;
    if dash == 0 {
        return None;
    }
    Some((base[..dash].to_string(), format!("{}{}", &base[dash + 1..], &full[dash_r..])))
}

/// The wrapper's JSON answer to install / update / upgrade: exit code and output.
#[derive(Clone, Debug, Default)]
pub struct PackageResult {
    pub code: i64,
    pub output: String,
}

/// Optional packages WrtCtrl uses when they're there, found by their program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptionalPackage {
    Nlbwmon,
    Etherwake,
    Collectd,
}

impl OptionalPackage {
    pub const ALL: [OptionalPackage; 3] = [OptionalPackage::Nlbwmon, OptionalPackage::Etherwake, OptionalPackage::Collectd];
    pub fn pkg(self) -> &'static str {
        match self {
            OptionalPackage::Nlbwmon => "nlbwmon",
            OptionalPackage::Etherwake => "etherwake",
            OptionalPackage::Collectd => "collectd",
        }
    }
    pub fn binary(self) -> &'static str {
        match self {
            OptionalPackage::Nlbwmon => "/usr/sbin/nlbw",
            OptionalPackage::Etherwake => "/usr/bin/etherwake",
            OptionalPackage::Collectd => "/usr/sbin/collectd",
        }
    }
}

/// Data use per MAC address from nlbwmon (this accounting period).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub rx_bytes: i64,
    pub tx_bytes: i64,
    pub connections: i64,
}

/// `nlbw -c json -g mac`: totals per MAC (columns by name; the same MAC per address family added up).
pub fn parse_usage(stdout: &str) -> std::collections::HashMap<String, Usage> {
    let mut out = std::collections::HashMap::new();
    let Ok(o) = serde_json::from_str::<Value>(stdout) else { return out };
    let cols: Vec<String> = o.a("columns").iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
    let idx = |n: &str| cols.iter().position(|c| c == n);
    let Some(i_mac) = idx("mac") else { return out };
    let (i_rx, i_tx, i_conn) = (idx("rx_bytes"), idx("tx_bytes"), idx("conns"));
    for row in o.a("data") {
        let Some(r) = row.as_array() else { continue };
        let at = |i: Option<usize>| -> i64 {
            i.and_then(|i| r.get(i)).map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)).unwrap_or(0)
        };
        let mac = norm_mac(r.get(i_mac).and_then(|v| v.as_str()).unwrap_or(""));
        if mac.is_empty() {
            continue;
        }
        let u = Usage { rx_bytes: at(i_rx), tx_bytes: at(i_tx), connections: at(i_conn) };
        let e = out.entry(mac).or_insert(Usage::default());
        e.rx_bytes += u.rx_bytes;
        e.tx_bytes += u.tx_bytes;
        e.connections += u.connections;
    }
    out
}

// ---------------------------------------------------------------- uci

/// One uci section with its options (lists as JSON arrays).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UciSection {
    pub name: String,
    pub kind: String,
    /// It has no name of its own: the router names it by its place (see fresh.rs).
    pub anonymous: bool,
    pub index: i64,
    pub options: Value,
}

impl UciSection {
    pub fn opt(&self, key: &str) -> String {
        self.options.st(key)
    }
    pub fn opt_or(&self, key: &str, default: &str) -> String {
        self.options.s(key).unwrap_or_else(|| default.to_string())
    }
    pub fn list(&self, key: &str) -> Vec<String> {
        self.options.strs(key)
    }
    /// A list that may also be written as one option with spaces, such as the MAC addresses of a host.
    pub fn words(&self, key: &str) -> Vec<String> {
        self.list(key).iter().flat_map(|x| x.split_whitespace()).map(str::to_string).collect()
    }
    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.options.flag(key, default)
    }
}

pub fn parse_uci(values: &Value) -> Vec<UciSection> {
    let Some(m) = values.as_object() else { return vec![] };
    let mut list: Vec<UciSection> = m
        .iter()
        .filter(|(_, v)| v.is_object())
        .map(|(name, o)| {
            let opts: Map<String, Value> = o.as_object().map(|m| m.iter().filter(|(k, _)| !k.starts_with('.')).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
            UciSection { name: o.s(".name").unwrap_or_else(|| name.clone()), kind: o.st(".type"), anonymous: o.flag(".anonymous", false), index: o.int(".index", 0), options: Value::Object(opts) }
        })
        .collect();
    list.sort_by_key(|s| s.index);
    list
}

/// A value to stage with uci: text, or a list.
#[derive(Clone, Debug, PartialEq)]
pub enum UciValue {
    S(String),
    L(Vec<String>),
}

impl From<&str> for UciValue {
    fn from(s: &str) -> Self {
        UciValue::S(s.to_string())
    }
}
impl From<String> for UciValue {
    fn from(s: String) -> Self {
        UciValue::S(s)
    }
}
impl From<Vec<String>> for UciValue {
    fn from(l: Vec<String>) -> Self {
        UciValue::L(l)
    }
}

pub type UciValues = Vec<(String, UciValue)>;

/// Builds staged values: `vals(&[("disabled", "1".into())])`.
pub fn vals(pairs: &[(&str, UciValue)]) -> UciValues {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn values_object(values: &UciValues) -> Value {
    let mut m = Map::new();
    for (k, v) in values {
        m.insert(
            k.clone(),
            match v {
                UciValue::S(s) => Value::String(s.clone()),
                UciValue::L(l) => Value::Array(l.iter().map(|x| Value::String(x.clone())).collect()),
            },
        );
    }
    Value::Object(m)
}

// ---------------------------------------------------------------- logs (LogMerge.kt)

fn increasing_ids(lines: &[LogLine]) -> bool {
    let mut last = -1;
    for l in lines {
        if l.id <= last {
            return false;
        }
        last = l.id;
    }
    true
}

/// Joins the log lines already shown (`previous`, oldest first) with a freshly read `tail`, so a
/// refresh only downloads the tail. At most the newest `max` lines; `previous` itself when the tail
/// holds nothing new; None when they can't be joined safely (then the whole log is read again).
pub fn merge_log_tail(previous: &[LogLine], tail: &[LogLine], max: usize) -> Option<Vec<LogLine>> {
    if previous.is_empty() || tail.is_empty() || max == 0 || !increasing_ids(previous) || !increasing_ids(tail) {
        return None;
    }
    let first = tail[0].id;
    if tail.last()?.id < previous.last()?.id {
        return None;
    }
    let start = previous.binary_search_by_key(&first, |l| l.id).ok()?;
    let (mut i, mut j) = (start, 0);
    while i < previous.len() && j < tail.len() {
        if previous[i] != tail[j] {
            return None;
        }
        i += 1;
        j += 1;
    }
    if i < previous.len() {
        return None;
    }
    let mut merged = previous.to_vec();
    merged.extend_from_slice(&tail[j..]);
    if merged.len() > max {
        merged.drain(..merged.len() - max);
    }
    Some(merged)
}

// ---------------------------------------------------------------- the calls

impl Ubus {
    pub async fn board(&self) -> R<BoardInfo> {
        Ok(BoardInfo::parse(&self.call("system", "board", json!({}), false).await?))
    }

    pub async fn system_info(&self) -> R<SystemInfo> {
        let d = self.call("system", "info", json!({}), false).await?;
        let (mem, swap) = (d.o("memory"), d.o("swap"));
        // ubus sends the load averages as fixed point (1.0 = 65536).
        let load = d.a("load").iter().filter_map(|v| v.as_f64()).map(|v| v / 65536.0).collect();
        Ok(SystemInfo {
            uptime: d.int("uptime", 0),
            load,
            mem_total: mem.int("total", 0),
            mem_free: mem.int("free", 0),
            mem_available: mem.int("available", 0),
            mem_buffered: mem.int("buffered", 0),
            mem_cached: mem.int("cached", 0),
            swap_total: swap.int("total", 0),
            swap_free: swap.int("free", 0),
        })
    }

    pub async fn mount_points(&self) -> R<Vec<Mount>> {
        let d = self.call("luci", "getMountPoints", json!({}), false).await?;
        Ok(d.a("result").iter().map(|m| Mount { mount: m.st("mount"), size: m.int("size", 0), free: m.int("free", 0) }).collect())
    }

    /// `file.read`: the file's text, or None when it can't be read (missing or not allowed).
    pub async fn read_file(&self, path: &str) -> Option<String> {
        self.call("file", "read", json!({ "path": path }), false).await.ok().map(|d| d.st("data"))
    }

    /// `file.stat`: whether `path` exists.
    pub async fn exists(&self, path: &str) -> bool {
        self.call("file", "stat", json!({ "path": path }), false).await.map(|d| !d.st("type").is_empty()).unwrap_or(false)
    }

    pub async fn cpu_times(&self) -> Option<CpuTimes> {
        parse_cpu(&self.read_file("/proc/stat").await?)
    }

    /// The highest temperature any thermal zone reports, in °C, or None when none can be read.
    pub async fn temperature(&self) -> Option<f64> {
        let mut best: Option<f64> = None;
        for i in 0..8 {
            let Some(raw) = self.read_file(&format!("/sys/class/thermal/thermal_zone{i}/temp")).await else { break };
            let Ok(milli) = raw.trim().parse::<i64>() else { continue };
            let c = milli as f64 / 1000.0;
            if c > -40.0 && c < 150.0 {
                best = Some(best.map_or(c, |b: f64| b.max(c)));
            }
        }
        best
    }

    /// `file.exec` of `command` with `params`; the ACL must allow the full command line.
    pub async fn exec(&self, command: &str, params: &[&str], write: bool) -> R<ExecResult> {
        let d = self.call("file", "exec", json!({ "command": command, "params": params }), write).await?;
        Ok(ExecResult { code: d.int("code", 0), stdout: d.st("stdout"), stderr: d.st("stderr") })
    }

    pub async fn reboot(&self) -> R<()> {
        self.call("system", "reboot", json!({}), true).await.map(|_| ())
    }

    pub async fn interfaces(&self) -> R<Vec<NetInterface>> {
        Ok(parse_interfaces(&self.call("network.interface", "dump", json!({}), false).await?))
    }

    pub async fn device_stats(&self, name: &str) -> R<DeviceStats> {
        Ok(parse_device(&self.call("network.device", "status", json!({ "name": name }), false).await?))
    }

    pub async fn all_device_stats(&self) -> R<std::collections::HashMap<String, DeviceStats>> {
        let d = self.call("network.device", "status", json!({}), false).await?;
        Ok(d.as_object().map(|m| m.iter().filter(|(_, v)| v.is_object()).map(|(k, v)| (k.clone(), parse_device(v))).collect()).unwrap_or_default())
    }

    /// Takes an interface down and brings it up again.
    pub async fn restart_interface(&self, name: &str) -> R<()> {
        let obj = format!("network.interface.{name}");
        self.call(&obj, "down", json!({}), true).await?;
        self.call(&obj, "up", json!({}), true).await?;
        Ok(())
    }

    pub async fn dhcp_leases(&self) -> R<Vec<DhcpLease>> {
        let d = self.call("luci-rpc", "getDHCPLeases", json!({}), false).await?;
        let mut out: Vec<DhcpLease> = d.a("dhcp_leases").iter().map(|l| DhcpLease { mac: norm_mac(&l.st("macaddr")), ip: l.st("ipaddr"), hostname: l.st("hostname"), expires: l.int("expires", -1) }).collect();
        for l in d.a("dhcp6_leases") {
            let mac = norm_mac(&l.st("macaddr"));
            let ip = l.s("ip6addr").or_else(|| l.strs("ip6addrs").into_iter().next()).unwrap_or_default();
            if !mac.is_empty() && !ip.is_empty() {
                out.push(DhcpLease { mac, ip: ip.split('/').next().unwrap_or("").to_string(), hostname: l.st("hostname"), expires: l.int("expires", -1) });
            }
        }
        Ok(out)
    }

    pub async fn host_hints(&self) -> R<Vec<HostHint>> {
        let d = self.call("luci-rpc", "getHostHints", json!({}), false).await?;
        Ok(d.as_object().map(|m| m.iter().filter(|(_, v)| v.is_object()).map(|(mac, o)| HostHint { mac: norm_mac(mac), name: o.st("name"), ipv4: o.strs("ipaddrs"), ipv6: o.strs("ip6addrs") }).collect()).unwrap_or_default())
    }

    /// The neighbour table, through `ip -j neigh show` (the same command LuCI's routes page runs).
    pub async fn neighbours(&self) -> Vec<Neighbour> {
        let mut out = vec![];
        for family in ["-4", "-6"] {
            let Ok(res) = self.exec("/sbin/ip", &[family, "-j", "neigh", "show"], false).await else { continue };
            let Ok(arr) = serde_json::from_str::<Value>(&res.stdout) else { continue };
            for n in arr.items() {
                let mac = norm_mac(&n.st("lladdr"));
                if !mac.is_empty() {
                    let state = n.strs("state").into_iter().next().unwrap_or_default().to_uppercase();
                    out.push(Neighbour { ip: n.st("dst"), mac, dev: n.st("dev"), state });
                }
            }
        }
        out
    }

    pub async fn wireless(&self) -> R<Vec<WifiRadio>> {
        Ok(parse_wireless(&self.call("luci-rpc", "getWirelessDevices", json!({}), false).await?))
    }

    pub async fn stations(&self, ifname: &str) -> R<Vec<Station>> {
        let d = self.call("iwinfo", "assoclist", json!({ "device": ifname }), false).await?;
        Ok(d.a("results").iter().map(|s| Station { mac: norm_mac(&s.st("mac")), signal: s.int("signal", 0), rx_rate: s.o("rx").int("rate", 0), tx_rate: s.o("tx").int("rate", 0) }).collect())
    }

    /// Disconnects `mac` from the Wi-Fi network on `ifname` (hostapd deauth with a one-minute ban).
    pub async fn deauth(&self, ifname: &str, mac: &str) -> R<()> {
        self.call(&format!("hostapd.{ifname}"), "del_client", json!({ "addr": mac.to_lowercase(), "reason": 5, "deauth": true, "ban_time": 60_000 }), true).await.map(|_| ())
    }

    pub async fn services(&self) -> R<Vec<Service>> {
        let d = self.call("rc", "list", json!({}), false).await?;
        let mut l: Vec<Service> = d.as_object().map(|m| m.iter().filter(|(_, v)| v.is_object()).map(|(n, o)| Service { name: n.clone(), enabled: o.flag("enabled", false), running: o.flag("running", false) }).collect()).unwrap_or_default();
        l.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(l)
    }

    /// `rc.init`: start, stop, restart, reload, enable or disable an init script.
    pub async fn service_action(&self, name: &str, action: &str) -> R<()> {
        self.call("rc", "init", json!({ "name": name, "action": action }), true).await.map(|_| ())
    }

    /// The last `lines` lines of the system log, oldest first.
    pub async fn system_log(&self, lines: i64) -> R<Vec<LogLine>> {
        let d = self.call("log", "read", json!({ "lines": lines, "oneshot": true, "stream": false }), false).await?;
        Ok(d.a("log")
            .iter()
            .map(|l| {
                let t = l.int("time", 0);
                LogLine { time: if (1..=99_999_999_999).contains(&t) { t * 1000 } else { t }, source: l.st("source"), priority: l.int("priority", 6), msg: l.st("msg"), id: l.int("id", -1) }
            })
            .collect())
    }

    /// The last `max` lines for a screen that already shows `previous`, reading only the tail when it
    /// can be joined on without a doubt.
    pub async fn system_log_update(&self, previous: Option<&[LogLine]>) -> R<Vec<LogLine>> {
        let (max, tail) = (1000, 100);
        match previous {
            Some(p) if !p.is_empty() && p.last().is_some_and(|l| l.id >= 0) => {
                let t = self.system_log(tail).await?;
                match merge_log_tail(p, &t, max as usize) {
                    Some(m) => Ok(m),
                    None => self.system_log(max).await,
                }
            }
            _ => self.system_log(max).await,
        }
    }

    pub async fn package_manager(&self) -> PackageManager {
        if self.exists("/usr/bin/apk").await { PackageManager::Apk } else { PackageManager::Opkg }
    }

    /// Packages with a newer version in the repositories (from the lists of the last update).
    pub async fn upgradable(&self, pm: PackageManager) -> R<Vec<PackageUpdate>> {
        let mut l: Vec<PackageUpdate> = match pm {
            PackageManager::Apk => self.exec("/usr/bin/apk", &["list", "--upgradable"], false).await?.stdout.lines().filter_map(parse_apk_upgradable).collect(),
            PackageManager::Opkg => self
                .exec("/bin/opkg", &["list-upgradable"], false)
                .await?
                .stdout
                .lines()
                .filter_map(|line| {
                    let p: Vec<&str> = line.split(" - ").collect();
                    (p.len() >= 3).then(|| PackageUpdate { name: p[0].trim().into(), installed: p[1].trim().into(), available: p[2].trim().into() })
                })
                .collect(),
        };
        l.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(l)
    }

    async fn pkg_call(&self, args: &[&str]) -> R<PackageResult> {
        let res = self.exec(PACKAGE_MANAGER, args, true).await?;
        Ok(match serde_json::from_str::<Value>(&res.stdout).ok().filter(|v| v.is_object()) {
            Some(o) => PackageResult { code: o.int("code", 0), output: [o.st("pkmcmd"), o.st("stdout"), o.st("stderr")].into_iter().filter(|x| !x.trim().is_empty()).collect::<Vec<_>>().join("\n\n") },
            None => PackageResult { code: res.code, output: format!("{}\n{}", res.stdout, res.stderr).trim().to_string() },
        })
    }

    pub async fn update_package_lists(&self) -> R<PackageResult> {
        self.pkg_call(&["update"]).await
    }

    pub async fn upgrade_packages(&self, names: &[String]) -> R<PackageResult> {
        let mut args = vec!["upgrade"];
        args.extend(names.iter().map(String::as_str));
        self.pkg_call(&args).await
    }

    pub async fn install_package(&self, name: &str) -> R<PackageResult> {
        self.pkg_call(&["install", name]).await
    }

    pub async fn installed_optional(&self) -> Vec<OptionalPackage> {
        let mut out = vec![];
        for p in OptionalPackage::ALL {
            if self.exists(p.binary()).await {
                out.push(p);
            }
        }
        out
    }

    pub async fn usage_by_mac(&self) -> R<std::collections::HashMap<String, Usage>> {
        Ok(parse_usage(&self.exec("/usr/sbin/nlbw", &["-c", "json", "-g", "mac"], false).await?.stdout))
    }

    /// Sends a Wake-on-LAN packet to `mac` on `bridge` with etherwake.
    pub async fn wake(&self, mac: &str, bridge: &str) -> R<ExecResult> {
        self.exec("/usr/bin/etherwake", &["-D", "-i", bridge, mac], true).await
    }

    // ------------------------------------------------------------ uci

    /// Reads `config` (optionally only sections of `kind`), with this session's unapplied changes.
    pub async fn uci_get(&self, config: &str, kind: Option<&str>) -> R<Vec<UciSection>> {
        let mut args = json!({ "config": config });
        if let Some(k) = kind {
            args["type"] = json!(k);
        }
        match self.call("uci", "get", args, false).await {
            // An answer without the settings doesn't mean that there are none.
            Ok(d) if d.o("values").is_null() => Err(RouterError::NotAsExpected(super::fresh::Why::Unreadable)),
            Ok(d) => Ok(parse_uci(d.o("values"))),
            // An empty or missing config (no wireless on an x86 router) isn't an error for the caller.
            Err(e) if e.is_code(super::status::NOT_FOUND) => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    pub async fn uci_set(&self, config: &str, section: &str, values: &UciValues) -> R<()> {
        self.call("uci", "set", json!({ "config": config, "section": section, "values": values_object(values) }), true).await.map(|_| ())
    }

    pub async fn uci_add(&self, config: &str, kind: &str, values: &UciValues) -> R<String> {
        Ok(self.call("uci", "add", json!({ "config": config, "type": kind, "values": values_object(values) }), true).await?.st("section"))
    }

    pub async fn uci_delete(&self, config: &str, section: &str, options: &[String]) -> R<()> {
        let mut args = json!({ "config": config, "section": section });
        if !options.is_empty() {
            args["options"] = json!(options);
        }
        self.call("uci", "delete", args, true).await.map(|_| ())
    }

    pub async fn uci_revert(&self, config: &str) -> R<()> {
        self.call("uci", "revert", json!({ "config": config }), false).await.map(|_| ())
    }

    /// How many unapplied changes this session has, per config.
    pub async fn uci_changes(&self) -> R<Vec<(String, usize)>> {
        let d = self.call("uci", "changes", json!({}), false).await?;
        Ok(d.o("changes").as_object().map(|m| m.iter().filter_map(|(k, v)| v.as_array().map(|a| (k.clone(), a.len()))).collect()).unwrap_or_default())
    }

    /// Applies the staged changes with OpenWrt's rollback.
    pub async fn uci_apply(&self, timeout_s: i64) -> R<()> {
        self.call("uci", "apply", json!({ "rollback": true, "timeout": timeout_s }), true).await.map(|_| ())
    }

    pub async fn uci_confirm(&self) -> R<()> {
        self.call("uci", "confirm", json!({}), false).await.map(|_| ())
    }

    pub async fn uci_rollback(&self) -> R<()> {
        self.call("uci", "rollback", json!({}), false).await.map(|_| ())
    }

    // ------------------------------------------------------------ backup

    /// Downloads a configuration backup (LuCI's "Generate archive", `sysupgrade -b`) through cgi-io's
    /// backup endpoint, with this login's session. The login needs the cgi-io "backup" permission.
    pub async fn download_backup(&self) -> R<Vec<u8>> {
        // A fresh session first: cgi-io checks it, but can't sign in again by itself.
        self.call("system", "board", json!({}), false).await?;
        let base = self.base().trim_end_matches('/').to_string();
        if !super::loopback_only_ok(&base) {
            return Err(RouterError::Unreachable("test loopback only".into()));
        }
        if !crate::data::routers::http_allowed(&base) {
            return Err(RouterError::CleartextBlocked(self.router().host()));
        }
        let sid = self.secrets()?.session;
        let body = url::form_urlencoded::Serializer::new(String::new()).append_pair("sessionid", &sid).finish();
        let r = self.http().post(format!("{base}/cgi-bin/cgi-backup")).header("Content-Type", "application/x-www-form-urlencoded").body(body).send().await.map_err(|e| RouterError::from_reqwest(&e))?;
        match r.status().as_u16() {
            200 => {}
            403 => return Err(RouterError::Forbidden(Some("cgi-io backup".into()))),
            404 => return Err(RouterError::NotOpenWrt(Some("cgi-backup: HTTP 404".into()))),
            c => return Err(RouterError::Ubus(c as i64, Some(format!("cgi-backup: HTTP {c}")))),
        }
        let html = r.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("text/html"));
        if html {
            return Err(RouterError::Forbidden(Some("cgi-io backup".into())));
        }
        Ok(r.bytes().await.map_err(|e| RouterError::from_reqwest(&e))?.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apk_lines() {
        let p = parse_apk_upgradable("luci-base-25.12.1-r1 aarch64 {luci} (Apache-2.0) [upgradable from: luci-base-25.12.0-r3]").unwrap();
        assert_eq!(p, PackageUpdate { name: "luci-base".into(), installed: "25.12.0-r3".into(), available: "25.12.1-r1".into() });
        assert!(parse_apk_upgradable("busybox-1.36 x").is_none());
    }

    #[test]
    fn macs_and_cpu() {
        assert_eq!(norm_mac("aa-bb-cc-dd-ee-ff"), "AA:BB:CC:DD:EE:FF");
        assert_eq!(norm_mac("zz"), "");
        let a = parse_cpu("cpu  100 0 100 800 0 0 0 0\ncpu0 1").unwrap();
        let b = parse_cpu("cpu  150 0 150 900 0 0 0 0").unwrap();
        assert_eq!(cpu_fraction(Some(a), Some(b)), Some(0.5));
    }

    #[test]
    fn log_merge() {
        let l = |id: i64| LogLine { time: id, source: "s".into(), priority: 6, msg: format!("m{id}"), id };
        let prev: Vec<LogLine> = (1..=5).map(l).collect();
        let tail: Vec<LogLine> = (4..=7).map(l).collect();
        assert_eq!(merge_log_tail(&prev, &tail, 100).unwrap().len(), 7);
        assert_eq!(merge_log_tail(&prev, &tail, 3).unwrap().iter().map(|x| x.id).collect::<Vec<_>>(), vec![5, 6, 7]);
        let gap: Vec<LogLine> = (7..=9).map(l).collect();
        assert!(merge_log_tail(&prev, &gap, 100).is_none());
        let same: Vec<LogLine> = (3..=5).map(l).collect();
        assert_eq!(merge_log_tail(&prev, &same, 100).unwrap(), prev);
    }

    #[test]
    fn usage_json() {
        let u = parse_usage(r#"{"columns":["family","mac","rx_bytes","tx_bytes","conns"],"data":[[4,"aa:bb:cc:dd:ee:ff",100,50,3],[6,"aa:bb:cc:dd:ee:ff",10,5,1]]}"#);
        assert_eq!(u["AA:BB:CC:DD:EE:FF"], Usage { rx_bytes: 110, tx_bytes: 55, connections: 4 });
    }

    #[test]
    fn uci_sections() {
        let s = parse_uci(&json!({ "b": { ".name": "b", ".type": "host", ".index": 1, "mac": ["aa"], "ip": "1" }, "a": { ".name": "a", ".type": "host", ".index": 0, "name": "x" } }));
        assert_eq!(s[0].name, "a");
        assert_eq!(s[1].list("mac"), vec!["aa".to_string()]);
        assert!(s[1].options.get(".type").is_none());
    }
}
