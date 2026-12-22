// SPDX-License-Identifier: GPL-3.0-only
//! Tailscale, WireGuard, dynamic DNS, multi-WAN, the firmware check and the diagnostics (Extras.kt,
//! ExtrasModel.kt). Each call was checked against the OpenWrt 25.12 package or the LuCI app that owns
//! it, and every reply is parsed leniently.

use serde_json::{json, Value};

use super::calls::UciSection;
use super::{RouterError, Ubus, J};

type R<T> = Result<T, RouterError>;

/// Where AdGuard Home's program lives: OpenWrt's package, then AdGuard's own installer.
const ADGUARD_BINARIES: [&str; 2] = ["/usr/bin/AdGuardHome", "/opt/AdGuardHome/AdGuardHome"];

/// The optional parts found on a router; the Network tab only shows rows for what is there.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouterFeatures {
    pub tailscale: bool,
    /// The WireGuard interfaces (logical names, e.g. "wg0").
    pub wireguard: Vec<String>,
    pub ddns: bool,
    pub mwan3: bool,
    pub adguard_home: bool,
}

pub fn features_from(services: &[String], wireguard: Vec<String>, adguard_binary: bool) -> RouterFeatures {
    let names: Vec<String> = services.iter().map(|s| s.to_lowercase()).collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    RouterFeatures { tailscale: has("tailscale"), wireguard, ddns: has("ddns"), mwan3: has("mwan3"), adguard_home: adguard_binary || has("adguardhome") }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TailscalePeer {
    pub name: String,
    pub ips: Vec<String>,
    pub os: String,
    pub online: bool,
    /// This peer is the exit node the router uses now.
    pub exit_node: bool,
    /// This peer offers to be an exit node.
    pub exit_node_option: bool,
}

/// `tailscale status --json`, the parts WrtCtrl shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TailscaleStatus {
    pub version: String,
    /// Running, Stopped, NeedsLogin, … as Tailscale names it.
    pub state: String,
    pub name: String,
    pub ips: Vec<String>,
    pub tailnet: String,
    pub health: Vec<String>,
    pub peers: Vec<TailscalePeer>,
}

impl TailscaleStatus {
    pub fn running(&self) -> bool {
        self.state == "Running"
    }
    pub fn exit_node(&self) -> Option<&TailscalePeer> {
        self.peers.iter().find(|p| p.exit_node)
    }
}

fn short_dns(dns: &str) -> String {
    dns.split('.').next().unwrap_or("").to_string()
}

pub fn parse_tailscale_status(text: &str) -> Option<TailscaleStatus> {
    let o: Value = serde_json::from_str(text).ok().filter(|v: &Value| v.is_object())?;
    if o.get("BackendState").is_none() && o.get("Self").is_none() {
        return None;
    }
    let me = o.o("Self");
    let name_of = |p: &Value| {
        let n = short_dns(&p.st("DNSName"));
        if n.is_empty() { p.st("HostName") } else { n }
    };
    let mut peers: Vec<TailscalePeer> = o
        .o("Peer")
        .as_object()
        .map(|m| {
            m.values()
                .filter(|v| v.is_object())
                .map(|p| TailscalePeer { name: name_of(p), ips: p.strs("TailscaleIPs"), os: p.st("OS"), online: p.flag("Online", false), exit_node: p.flag("ExitNode", false), exit_node_option: p.flag("ExitNodeOption", false) })
                .collect()
        })
        .unwrap_or_default();
    peers.sort_by(|a, b| b.online.cmp(&a.online).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    Some(TailscaleStatus { version: o.st("Version"), state: o.st("BackendState"), name: name_of(me), ips: me.strs("TailscaleIPs"), tailnet: o.o("CurrentTailnet").st("Name"), health: o.strs("Health"), peers })
}

/// An IPv4 or IPv6 address and nothing else: what may be handed to `tailscale set --exit-node=`.
pub fn is_plain_ip(s: &str) -> bool {
    !s.is_empty() && s.len() <= 45 && !s.starts_with('-') && (s.chars().all(|c| c.is_ascii_digit() || c == '.') || (s.contains(':') && s.chars().all(|c| c.is_ascii_hexdigit() || c == ':')))
}

/// The arguments for choosing `ip` as the exit node (keeping the local network reachable), or none.
pub fn exit_node_args(ip: Option<&str>) -> Vec<String> {
    match ip {
        None => vec!["set".into(), "--exit-node=".into()],
        Some(ip) => vec!["set".into(), format!("--exit-node={ip}"), "--exit-node-allow-lan-access=true".into()],
    }
}

pub const TAILSCALE: &str = "/usr/sbin/tailscale";

/// A peer as `wg show all dump` reports it, through LuCI's `luci.wireguard getWgInstances`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WgPeerStatus {
    pub public_key: String,
    pub endpoint: String,
    /// Seconds since the epoch of the last handshake, 0 when there never was one.
    pub latest_handshake: i64,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WgInstance {
    pub name: String,
    pub listen_port: String,
    pub peers: Vec<WgPeerStatus>,
}

pub fn parse_wg_instances(o: &Value) -> Vec<WgInstance> {
    let mut l: Vec<WgInstance> = o
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.is_object())
                .map(|(name, i)| WgInstance {
                    name: i.s("name").unwrap_or_else(|| name.clone()),
                    listen_port: i.st("listen_port"),
                    peers: i
                        .a("peers")
                        .iter()
                        .map(|p| WgPeerStatus {
                            public_key: p.st("public_key"),
                            endpoint: p.s("endpoint").filter(|e| e != "(none)").unwrap_or_default(),
                            latest_handshake: p.int("latest_handshake", 0),
                            rx_bytes: p.int("transfer_rx", 0),
                            tx_bytes: p.int("transfer_tx", 0),
                        })
                        .collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    l.sort_by(|a, b| a.name.cmp(&b.name));
    l
}

/// A configured peer: the uci section of type `wireguard_<interface>`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WgPeerConfig {
    pub section: String,
    pub description: String,
    pub public_key: String,
    pub disabled: bool,
    pub allowed_ips: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DdnsService {
    pub section: String,
    pub enabled: bool,
    pub lookup_host: String,
    pub provider: String,
    pub ipv6: bool,
    pub ip: String,
    pub last_update: String,
    pub next_update: String,
    pub running: bool,
}

pub fn ddns_services(sections: &[UciSection], status: &Value) -> Vec<DdnsService> {
    sections
        .iter()
        .map(|s| {
            let st = status.o(&s.name);
            let lookup = if s.opt("lookup_host").is_empty() { s.opt("domain") } else { s.opt("lookup_host") };
            let provider = if !s.opt("service_name").is_empty() {
                s.opt("service_name")
            } else if !s.opt("update_url").is_empty() {
                "custom".into()
            } else {
                String::new()
            };
            DdnsService {
                section: s.name.clone(),
                enabled: s.flag("enabled", false),
                lookup_host: lookup,
                provider,
                ipv6: s.flag("use_ipv6", false),
                // LuCI's helper joins several addresses with an HTML line break.
                ip: st.st("ip").replace("<br/>", ", ").replace("<br />", ", ").trim().to_string(),
                last_update: st.st("last_update"),
                next_update: st.st("next_update"),
                running: st.int("pid", 0) > 0,
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MwanTrackIp {
    pub ip: String,
    pub status: String,
    pub latency_ms: i64,
    pub loss_percent: i64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MwanInterface {
    pub name: String,
    /// online, offline, connecting, disconnecting, disabled, error, unknown: mwan3track's own word.
    pub status: String,
    pub enabled: bool,
    pub online_seconds: i64,
    pub offline_seconds: i64,
    pub track_ips: Vec<MwanTrackIp>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MwanStatus {
    pub interfaces: Vec<MwanInterface>,
    /// Policy name → (interface, percent).
    pub policies: Vec<(String, Vec<(String, i64)>)>,
}

pub fn parse_mwan_status(o: &Value) -> MwanStatus {
    let interfaces = o
        .o("interfaces")
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.is_object())
                .map(|(name, i)| MwanInterface {
                    name: name.clone(),
                    status: i.s("status").unwrap_or_else(|| "unknown".into()),
                    enabled: i.flag("enabled", false),
                    online_seconds: i.int("online", 0),
                    offline_seconds: i.int("offline", 0),
                    track_ips: i.a("track_ip").iter().map(|t| MwanTrackIp { ip: t.st("ip"), status: t.st("status"), latency_ms: t.int("latency", 0), loss_percent: t.int("packetloss", 0) }).collect(),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut policies = vec![];
    let pol = o.o("policies");
    for family in ["ipv4", "ipv6"] {
        let Some(m) = pol.o(family).as_object() else { continue };
        for (name, v) in m {
            let members: Vec<(String, i64)> = v.items().iter().map(|x| (x.st("interface"), x.f("percent").unwrap_or(0.0) as i64)).collect();
            let key = if family == "ipv6" { format!("{name} (IPv6)") } else { name.clone() };
            if !members.is_empty() || family == "ipv4" {
                policies.push((key, members));
            }
        }
    }
    MwanStatus { interfaces, policies }
}

/// "25.12.3" → [25, 12, 3, 1000]; "25.12.0-rc2" → [25, 12, 0, 2]: a release sorts after its RCs.
pub fn version_key(v: &str) -> Option<Vec<i64>> {
    let (main, suffix) = match v.split_once('-') {
        Some((a, b)) => (a, b),
        None => (v, ""),
    };
    let mut nums: Vec<i64> = main.split('.').map(|x| x.parse().ok()).collect::<Option<Vec<_>>>()?;
    if nums.len() < 2 {
        return None;
    }
    let rc = if suffix.is_empty() {
        1000
    } else if let Some(n) = suffix.strip_prefix("rc") {
        n.parse().ok()?
    } else {
        return None;
    };
    while nums.len() < 3 {
        nums.push(0);
    }
    nums.truncate(3);
    nums.push(rc);
    Some(nums)
}

/// "25.12.3" → "25.12".
pub fn branch_of(v: &str) -> String {
    v.split('-').next().unwrap_or("").split('.').take(2).collect::<Vec<_>>().join(".")
}

/// The releases worth upgrading to from `current`, newest first, as LuCI's attended sysupgrade picks
/// them from the upgrade server's `latest` list: every newer release down to the one of the branch
/// `current` is on. None when `current` isn't a release.
pub fn firmware_candidates(current: &str, latest: &[String]) -> Option<Vec<String>> {
    let cur = version_key(current)?;
    let branch = branch_of(current);
    let mut sorted: Vec<(String, Vec<i64>)> = latest.iter().filter_map(|v| version_key(v).map(|k| (v.clone(), k))).collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));
    let mut out = vec![];
    for (v, k) in sorted {
        if k <= cur {
            break;
        }
        let same = branch_of(&v) == branch;
        out.push(v);
        if same {
            break;
        }
    }
    Some(out)
}

/// The `latest` list of the upgrade server's overview, or None when `text` isn't that document.
pub fn parse_latest_releases(text: &str) -> Option<Vec<String>> {
    let o: Value = serde_json::from_str(text).ok()?;
    let a = o.get("latest")?.as_array()?;
    Some(a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
}

/// The result of a firmware check: the newer releases (newest first), or `not_a_release`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FirmwareCheck {
    pub current: String,
    pub newer: Vec<String>,
    pub not_a_release: bool,
}

pub const UCLIENT_FETCH: &str = "/bin/uclient-fetch";
pub const FIRMWARE_CHECK_ARGS: [&str; 6] = ["-q", "-T", "15", "-O", "-", "https://sysupgrade.openwrt.org/api/v1/overview"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagTool {
    Ping,
    Ping6,
    Traceroute,
    Traceroute6,
}

impl DiagTool {
    /// Where busybox (or iputils / traceroute packages) puts each tool.
    pub fn paths(self) -> [&'static str; 2] {
        match self {
            DiagTool::Ping => ["/bin/ping", "/usr/bin/ping"],
            DiagTool::Ping6 => ["/bin/ping6", "/usr/bin/ping6"],
            DiagTool::Traceroute => ["/usr/bin/traceroute", "/bin/traceroute"],
            DiagTool::Traceroute6 => ["/usr/bin/traceroute6", "/bin/traceroute6"],
        }
    }
    /// The arguments LuCI's diagnostics page uses, kept under rpcd's 30-second limit.
    pub fn args(self, host: &str) -> Vec<String> {
        let a: &[&str] = match self {
            DiagTool::Ping => &["-4", "-c", "5", "-W", "1"],
            DiagTool::Ping6 => &["-6", "-c", "5"],
            DiagTool::Traceroute => &["-4", "-q", "1", "-w", "1", "-n", "-m", "20"],
            DiagTool::Traceroute6 => &["-q", "1", "-w", "1", "-n", "-m", "20"],
        };
        a.iter().map(|s| s.to_string()).chain([host.to_string()]).collect()
    }
}

/// A hostname or an IPv4 / IPv6 address, and never something a program could take for an option.
pub fn is_diag_host(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphanumeric()) && s.len() <= 253 && c.all(|x| x.is_ascii_alphanumeric() || ".:_-".contains(x))
}

/// Valid dotted IPv4 address.
pub fn is_ipv4(s: &str) -> bool {
    let p: Vec<&str> = s.trim().split('.').collect();
    p.len() == 4 && p.iter().all(|x| !x.is_empty() && x.len() <= 3 && x.chars().all(|c| c.is_ascii_digit()) && x.parse::<u32>().map(|n| n <= 255).unwrap_or(false))
}

/// An IPv6 address in its usual spellings (hex groups and "::"), without a zone or prefix length.
pub fn is_ipv6(s: &str) -> bool {
    if !(2..=39).contains(&s.len()) || !s.contains(':') || !s.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
        return false;
    }
    if s.contains(":::") || s.matches("::").count() > 1 {
        return false;
    }
    let groups: Vec<&str> = s.split(':').collect();
    if groups.iter().any(|g| g.len() > 4) {
        return false;
    }
    let filled = groups.iter().filter(|g| !g.is_empty()).count();
    if s.contains("::") { filled <= 7 } else { groups.len() == 8 && filled == 8 }
}

/// A hostname dnsmasq accepts for a static lease: letters, digits and dashes, up to 63 characters.
pub fn is_hostname(s: &str) -> bool {
    s.is_empty() || dns_label(s, false)
}

fn dns_label(l: &str, underscore: bool) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || (underscore && c == '_');
    let b: Vec<char> = l.chars().collect();
    !b.is_empty() && b.len() <= 63 && ok(b[0]) && ok(b[b.len() - 1]) && b.iter().all(|&c| ok(c) || c == '-')
}

/// A name dnsmasq can answer for: labels of letters, digits and hyphens, joined by dots.
pub fn is_dns_name(s: &str) -> bool {
    (1..=253).contains(&s.len()) && s.split('.').all(|l| dns_label(l, true))
}

/// A dnsmasq DHCP option as uci's `dhcp_option` holds it: an option number or `option:name`, then its
/// values, each after a comma ("6,192.168.0.2"), optionally behind `tag:name,`.
pub fn is_dhcp_option(s: &str) -> bool {
    let mut rest = s;
    if let Some(r) = rest.strip_prefix("tag:") {
        let Some((tag, after)) = r.split_once(',') else { return false };
        if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return false;
        }
        rest = after;
    }
    let mut parts = rest.split(',');
    let head = parts.next().unwrap_or("");
    let head_ok = (!head.is_empty() && head.len() <= 3 && head.chars().all(|c| c.is_ascii_digit()))
        || head.strip_prefix("option6:").or_else(|| head.strip_prefix("option:")).is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let values: Vec<&str> = parts.collect();
    head_ok && !values.is_empty() && values.iter().all(|v| v.chars().next().is_some_and(|c| c != ',' && !c.is_whitespace()))
}

/// The option number of a `dhcp_option` value, for the well-known ones WrtCtrl names.
pub fn dhcp_option_code(s: &str) -> Option<i64> {
    s.split(',').find(|p| !p.starts_with("tag:"))?.parse().ok()
}

/// A port (1–65535) or a range like 8000-8010.
pub fn is_port_spec(s: &str) -> bool {
    let parts: Vec<&str> = s.trim().split('-').collect();
    if !(1..=2).contains(&parts.len()) {
        return false;
    }
    let Some(nums) = parts.iter().map(|p| p.trim().parse::<u32>().ok()).collect::<Option<Vec<_>>>() else { return false };
    nums.iter().all(|n| (1..=65535).contains(n)) && (nums.len() == 1 || nums[0] <= nums[1])
}

impl Ubus {
    /// Looks for Tailscale, dynamic DNS, mwan3 and AdGuard Home by their init scripts, for AdGuard
    /// Home also by its program, and for WireGuard by the protocol of the interfaces.
    pub async fn features(&self) -> RouterFeatures {
        let services: Vec<String> = self.services().await.map(|l| l.into_iter().map(|s| s.name).collect()).unwrap_or_default();
        let wg = self.interfaces().await.map(|l| l.into_iter().filter(|i| i.proto == "wireguard").map(|i| i.name).collect()).unwrap_or_default();
        let mut binary = false;
        if !services.iter().any(|s| s.eq_ignore_ascii_case("adguardhome")) {
            for p in ADGUARD_BINARIES {
                if self.exists(p).await {
                    binary = true;
                    break;
                }
            }
        }
        features_from(&services, wg, binary)
    }

    pub async fn tailscale_status(&self) -> R<Option<TailscaleStatus>> {
        Ok(parse_tailscale_status(&self.exec(TAILSCALE, &["status", "--json"], false).await?.stdout))
    }

    /// Sends the router's internet traffic through the peer with `ip`, or directly again with None.
    pub async fn tailscale_exit_node(&self, ip: Option<&str>) -> R<super::calls::ExecResult> {
        if ip.is_some_and(|i| !is_plain_ip(i)) {
            return Err(RouterError::Ubus(2, Some("not an IP address".into())));
        }
        let args = exit_node_args(ip);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.exec(TAILSCALE, &refs, true).await
    }

    pub async fn wireguard_instances(&self) -> R<Vec<WgInstance>> {
        Ok(parse_wg_instances(&self.call("luci.wireguard", "getWgInstances", json!({}), false).await?))
    }

    pub async fn wireguard_peers(&self, iface: &str) -> R<Vec<WgPeerConfig>> {
        Ok(self
            .uci_get("network", Some(&format!("wireguard_{iface}")))
            .await?
            .into_iter()
            .map(|s| WgPeerConfig { description: s.opt("description"), public_key: s.opt("public_key"), disabled: s.flag("disabled", false), allowed_ips: s.list("allowed_ips"), section: s.name })
            .collect())
    }

    pub async fn ddns_services(&self) -> R<Vec<DdnsService>> {
        let sections = self.uci_get("ddns", Some("service")).await?;
        let status = self.call("luci.ddns", "get_services_status", json!({}), false).await.unwrap_or_else(|_| json!({}));
        Ok(ddns_services(&sections, &status))
    }

    pub async fn mwan_status(&self) -> R<MwanStatus> {
        let interfaces = self.call("mwan3", "status", json!({ "section": "interfaces" }), false).await?;
        let policies = self.call("mwan3", "status", json!({ "section": "policies" }), false).await.unwrap_or_else(|_| json!({}));
        let mut merged = interfaces.as_object().cloned().unwrap_or_default();
        if let Some(p) = policies.as_object() {
            merged.extend(p.clone());
        }
        Ok(parse_mwan_status(&Value::Object(merged)))
    }

    /// Asks the router to fetch the release list from OpenWrt's upgrade server and compares it with
    /// `current`. The phone itself contacts nobody but the router. Err(None) = the router couldn't get
    /// the list.
    pub async fn firmware_check(&self, current: &str) -> Result<FirmwareCheck, Option<RouterError>> {
        if version_key(current).is_none() {
            return Ok(FirmwareCheck { current: current.into(), newer: vec![], not_a_release: true });
        }
        let res = self.exec(UCLIENT_FETCH, &FIRMWARE_CHECK_ARGS, false).await.map_err(Some)?;
        let latest = parse_latest_releases(&res.stdout).ok_or(None)?;
        Ok(FirmwareCheck { current: current.into(), newer: firmware_candidates(current, &latest).unwrap_or_default(), not_a_release: false })
    }

    /// Runs `tool` against `host` on the router and returns what it printed.
    pub async fn diagnose(&self, tool: DiagTool, host: &str) -> R<super::calls::ExecResult> {
        if !is_diag_host(host) {
            return Err(RouterError::Ubus(2, Some("not a host".into())));
        }
        let args = tool.args(host);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut last = None;
        for path in tool.paths() {
            match self.exec(path, &refs, false).await {
                Ok(r) => return Ok(r),
                // Not at this path, or this login may run it at the other path only: try the next one.
                Err(e) if e.is_code(super::status::NOT_FOUND) || matches!(e, RouterError::Forbidden(_)) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or(RouterError::Ubus(super::status::NOT_FOUND, None)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(version_key("25.12.3"), Some(vec![25, 12, 3, 1000]));
        assert_eq!(version_key("25.12.0-rc2"), Some(vec![25, 12, 0, 2]));
        assert_eq!(version_key("SNAPSHOT"), None);
        let latest = vec!["25.12.1".to_string(), "24.10.5".to_string(), "23.05.6".to_string()];
        assert_eq!(firmware_candidates("24.10.2", &latest), Some(vec!["25.12.1".into(), "24.10.5".into()]));
        assert_eq!(firmware_candidates("25.12.1", &latest), Some(vec![]));
        assert_eq!(firmware_candidates("25.12.0-rc1", &latest), Some(vec!["25.12.1".into()]));
    }

    #[test]
    fn validators() {
        assert!(is_dhcp_option("6,192.168.0.2,192.168.0.3"));
        assert!(is_dhcp_option("tag:guest,6,1.1.1.1"));
        assert!(is_dhcp_option("option:dns-server,1.1.1.1"));
        assert!(!is_dhcp_option("6"));
        assert!(!is_dhcp_option("6, 1.1.1.1"));
        assert_eq!(dhcp_option_code("tag:x,6,1.1.1.1"), Some(6));
        assert!(is_dns_name("nas.lan"));
        assert!(!is_dns_name("-bad.lan"));
        assert!(is_ipv6("fd00::1"));
        assert!(!is_ipv6("fd00:::1"));
        assert!(is_ipv4("192.168.0.50"));
        assert!(!is_ipv4("192.168.0.256"));
        assert!(is_port_spec("8000-8010"));
        assert!(!is_port_spec("8010-8000"));
        assert!(is_diag_host("openwrt.org"));
        assert!(!is_diag_host("-c1"));
        assert!(is_plain_ip("100.64.0.1"));
        assert!(!is_plain_ip("--x"));
        assert!(is_hostname("my-laptop"));
        assert!(!is_hostname("my laptop"));
    }

    #[test]
    fn tailscale_json() {
        let st = parse_tailscale_status(r#"{"Version":"1.80","BackendState":"Running","Self":{"DNSName":"router.tail1.ts.net.","TailscaleIPs":["100.64.0.1"]},"CurrentTailnet":{"Name":"example.org"},"Peer":{"a":{"DNSName":"phone.tail1.ts.net.","TailscaleIPs":["100.64.0.2"],"OS":"android","Online":true,"ExitNodeOption":true},"b":{"HostName":"nas","Online":false,"ExitNode":true}}}"#).unwrap();
        assert!(st.running());
        assert_eq!(st.name, "router");
        assert_eq!(st.peers[0].name, "phone");
        assert_eq!(st.exit_node().unwrap().name, "nas");
        assert_eq!(exit_node_args(Some("100.64.0.2"))[1], "--exit-node=100.64.0.2");
    }

    #[test]
    fn mwan_json() {
        let st = parse_mwan_status(&json!({"interfaces":{"wan":{"status":"online","enabled":true,"online":120,"track_ip":[{"ip":"1.1.1.1","status":"up","latency":12,"packetloss":0}]}},"policies":{"ipv4":{"balanced":[{"interface":"wan","percent":100}]},"ipv6":{"balanced":[]}}}));
        assert_eq!(st.interfaces[0].track_ips[0].latency_ms, 12);
        assert_eq!(st.policies, vec![("balanced".to_string(), vec![("wan".to_string(), 100)])]);
    }
}
