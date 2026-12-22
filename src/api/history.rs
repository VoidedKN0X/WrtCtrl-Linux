// SPDX-License-Identifier: GPL-3.0-only
//! History from collectd (luci-app-statistics), as History.kt: collectd writes round-robin files
//! under /tmp/rrd/<host>/<plugin>/, and `rrdtool fetch` prints their averages as text. WrtCtrl
//! reads the common ones and draws them itself.

use std::collections::BTreeMap;

use serde_json::json;

use super::json::J;
use super::{RouterError, Ubus};

pub const RRDTOOL: &str = "/usr/bin/rrdtool";
/// A full `rrdtool fetch` line, to ask the login's permissions about before offering the page.
pub const RRDTOOL_FETCH_EXAMPLE: &str = "/usr/bin/rrdtool fetch /tmp/rrd/host/load/load.rrd AVERAGE -r 600 -s -86400";
const DEFAULT_RRD_DIR: &str = "/tmp/rrd";
/// A span is asked for in about this many steps.
pub const ROWS: i64 = 144;

/// What a history graph shows; decides its title and unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryKind {
    Cpu,
    Load,
    Memory,
    Traffic,
    Temperature,
    Connections,
    Ping,
}

/// One line of a graph: the round-robin file, which of its values, and what the line is called
/// (`label` is a key the screen turns into words).
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryLine {
    pub path: String,
    pub ds: &'static str,
    pub label: &'static str,
    pub invert_percent: bool,
}

/// One graph: `instance` tells graphs of the same kind apart (the interface, the core, the pinged host).
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryGraph {
    pub kind: HistoryKind,
    pub instance: String,
    pub lines: Vec<HistoryLine>,
}

impl HistoryGraph {
    pub fn id(&self) -> String {
        format!("{:?}:{}", self.kind, self.instance)
    }
}

/// The time a graph covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HistorySpan {
    Hour,
    Day,
    Week,
    Month,
    Year,
}

impl HistorySpan {
    pub const ALL: [HistorySpan; 5] = [HistorySpan::Hour, HistorySpan::Day, HistorySpan::Week, HistorySpan::Month, HistorySpan::Year];
    pub fn seconds(self) -> i64 {
        match self {
            HistorySpan::Hour => 3_600,
            HistorySpan::Day => 86_400,
            HistorySpan::Week => 604_800,
            HistorySpan::Month => 2_678_400,
            HistorySpan::Year => 31_622_400,
        }
    }
    /// The step to ask for: the span in [ROWS] rows, at least 10 s (collectd's shortest interval in practice).
    pub fn resolution(self) -> i64 {
        (self.seconds() / ROWS).max(10)
    }
}

/// What `rrdtool fetch` printed: a column per value name, a row per time (seconds). Missing values are None.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RrdData {
    pub names: Vec<String>,
    pub times: Vec<i64>,
    pub columns: Vec<Vec<Option<f64>>>,
}

impl RrdData {
    pub fn column(&self, name: &str) -> Option<&Vec<Option<f64>>> {
        self.names.iter().position(|n| n == name).map(|i| &self.columns[i])
    }
}

/// Parses `rrdtool fetch` output: a line with the value names, then `time: value value …` lines.
/// "nan" and "-nan" (nothing recorded) become None. None when the text isn't a fetch result.
pub fn parse_rrd_fetch(text: &str) -> Option<RrdData> {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let header: Vec<String> = lines.next().filter(|l| !l.contains(':'))?.split_whitespace().map(str::to_string).collect();
    if header.is_empty() {
        return None;
    }
    let mut times = vec![];
    let mut columns: Vec<Vec<Option<f64>>> = vec![vec![]; header.len()];
    for line in lines {
        let Some((t, rest)) = line.split_once(':') else { continue };
        let Ok(t) = t.trim().parse::<i64>() else { continue };
        let values: Vec<&str> = rest.split_whitespace().collect();
        if values.len() != header.len() {
            continue;
        }
        times.push(t);
        for (i, v) in values.iter().enumerate() {
            // Some builds print a decimal comma.
            columns[i].push(v.replace(',', ".").parse::<f64>().ok().filter(|x| x.is_finite()));
        }
    }
    Some(RrdData { names: header, times, columns })
}

/// A directory or file name WrtCtrl is willing to put on rrdtool's command line.
pub fn is_safe_rrd_name(name: &str) -> bool {
    let mut c = name.chars();
    c.next().is_some_and(|f| f.is_ascii_alphanumeric()) && c.all(|x| x.is_ascii_alphanumeric() || "._@:+-".contains(x)) && !name.contains("..")
}

/// The graphs WrtCtrl can draw from collectd's folders: `plugins` maps each folder under the
/// host's directory (e.g. "interface-eth0") to the files in it. Unknown folders are left out; the
/// order is the order on the page.
pub fn graphs_from(base: &str, plugins: &BTreeMap<String, Vec<String>>) -> Vec<HistoryGraph> {
    let mut out = vec![];
    let has = |dir: &str, file: &str| plugins.get(dir).is_some_and(|f| f.iter().any(|x| x == file));
    let dirs: Vec<&String> = plugins.keys().filter(|d| is_safe_rrd_name(d)).collect();
    let instance = |dir: &str, plugin: &str| dir.strip_prefix(plugin).unwrap_or(dir).trim_start_matches('-').to_string();
    let line = |path: String, ds: &'static str, label: &'static str| HistoryLine { path, ds, label, invert_percent: false };

    // Processor: collectd writes percentages when asked to; the raw tick counters aren't drawn.
    for d in dirs.iter().filter(|d| d.as_str() == "cpu" || d.starts_with("cpu-")) {
        let l = if has(d, "percent-active.rrd") {
            Some(line(format!("{base}/{d}/percent-active.rrd"), "value", "busy"))
        } else if has(d, "percent-idle.rrd") {
            Some(HistoryLine { invert_percent: true, ..line(format!("{base}/{d}/percent-idle.rrd"), "value", "busy") })
        } else {
            None
        };
        if let Some(l) = l {
            out.push(HistoryGraph { kind: HistoryKind::Cpu, instance: instance(d, "cpu"), lines: vec![l] });
        }
    }
    if has("load", "load.rrd") {
        out.push(HistoryGraph { kind: HistoryKind::Load, instance: String::new(), lines: vec![line(format!("{base}/load/load.rrd"), "shortterm", "load1"), line(format!("{base}/load/load.rrd"), "longterm", "load15")] });
    }
    if has("memory", "memory-used.rrd") {
        let mut lines = vec![line(format!("{base}/memory/memory-used.rrd"), "value", "used")];
        if has("memory", "memory-cached.rrd") {
            lines.push(line(format!("{base}/memory/memory-cached.rrd"), "value", "cached"));
        }
        out.push(HistoryGraph { kind: HistoryKind::Memory, instance: String::new(), lines });
    }
    for d in dirs.iter().filter(|d| d.starts_with("interface-") && has(d, "if_octets.rrd")) {
        out.push(HistoryGraph { kind: HistoryKind::Traffic, instance: instance(d, "interface"), lines: vec![line(format!("{base}/{d}/if_octets.rrd"), "rx", "rx"), line(format!("{base}/{d}/if_octets.rrd"), "tx", "tx")] });
    }
    for d in dirs.iter().filter(|d| d.starts_with("thermal-")) {
        let file = plugins.get(d.as_str()).into_iter().flatten().filter(|f| f.starts_with("temperature") && f.ends_with(".rrd") && is_safe_rrd_name(f)).min();
        if let Some(file) = file {
            out.push(HistoryGraph { kind: HistoryKind::Temperature, instance: instance(d, "thermal"), lines: vec![line(format!("{base}/{d}/{file}"), "value", "temperature")] });
        }
    }
    if has("conntrack", "conntrack.rrd") {
        out.push(HistoryGraph { kind: HistoryKind::Connections, instance: String::new(), lines: vec![line(format!("{base}/conntrack/conntrack.rrd"), "value", "connections")] });
    }
    let mut pings: Vec<&String> = plugins.get("ping").into_iter().flatten().filter(|f| f.starts_with("ping-") && f.ends_with(".rrd") && is_safe_rrd_name(f)).collect();
    pings.sort();
    for f in pings {
        let host = f.trim_start_matches("ping-").trim_end_matches(".rrd").to_string();
        out.push(HistoryGraph { kind: HistoryKind::Ping, instance: host, lines: vec![line(format!("{base}/ping/{f}"), "value", "ping")] });
    }
    out
}

/// A graph's data: the times and one list of values per line (same order as the graph's lines).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct HistoryData {
    pub times: Vec<i64>,
    pub values: Vec<Vec<Option<f64>>>,
}

impl HistoryData {
    pub fn is_empty(&self) -> bool {
        self.times.len() < 2 || self.values.iter().all(|v| v.iter().all(|x| x.is_none()))
    }
}

/// Puts the fetched files of one graph together; lines of a file that couldn't be read are all gaps.
pub fn history_data(graph: &HistoryGraph, fetched: &BTreeMap<String, Option<RrdData>>) -> HistoryData {
    let times: Vec<i64> = graph.lines.iter().find_map(|l| fetched.get(&l.path).and_then(|r| r.as_ref()).map(|r| &r.times).filter(|t| !t.is_empty())).cloned().unwrap_or_default();
    let values: Vec<Vec<Option<f64>>> = graph
        .lines
        .iter()
        .map(|l| {
            let rrd = fetched.get(&l.path).and_then(|r| r.as_ref());
            let column = rrd.filter(|r| r.times == times).and_then(|r| r.column(l.ds)).cloned().unwrap_or_else(|| vec![None; times.len()]);
            if l.invert_percent { column.into_iter().map(|v| v.map(|x| (100.0 - x).clamp(0.0, 100.0))).collect() } else { column }
        })
        .collect();
    // rrdtool ends with the row that is still being filled: drop trailing rows without any value.
    let mut end = times.len();
    while end > 0 && values.iter().all(|v| v[end - 1].is_none()) {
        end -= 1;
    }
    HistoryData { times: times[..end].to_vec(), values: values.into_iter().map(|v| v[..end].to_vec()).collect() }
}

/// What the router keeps history for; `has_rrdtool` is false when the program that reads it is missing.
#[derive(Clone, Debug, Default)]
pub struct Catalogue {
    pub has_rrdtool: bool,
    pub graphs: Vec<HistoryGraph>,
}

impl Ubus {
    /// The names in a directory on the router: folders when `directories`, else files. A directory
    /// that isn't there is empty; with `strict` any other failure (no permission, router
    /// unreachable) is an error instead of "empty".
    async fn names(&self, path: &str, directories: bool, strict: bool) -> Result<Vec<String>, RouterError> {
        match self.call("file", "list", json!({ "path": path }), false).await {
            Ok(d) => Ok(d.a("entries").iter().filter(|e| (e.st("type") == "directory") == directories).map(|e| e.st("name")).collect()),
            Err(e) if strict && !e.is_code(super::status::NOT_FOUND) => Err(e),
            Err(_) => Ok(vec![]),
        }
    }

    /// What the router has history for. `hostname` picks the right folder when collectd also
    /// stores other hosts' data.
    pub async fn history_catalogue(&self, hostname: &str) -> Result<Catalogue, RouterError> {
        if !self.exists(RRDTOOL).await {
            return Ok(Catalogue::default());
        }
        let data_dir = self
            .uci_get("luci_statistics", None)
            .await
            .ok()
            .and_then(|all| all.iter().find(|s| s.name == "collectd_rrdtool").map(|s| s.opt("DataDir")))
            .filter(|d| d.starts_with('/') && d.split('/').skip(1).all(is_safe_rrd_name))
            .unwrap_or_else(|| DEFAULT_RRD_DIR.to_string());
        let hosts: Vec<String> = self.names(&data_dir, true, true).await?.into_iter().filter(|h| is_safe_rrd_name(h)).collect();
        let Some(host) = hosts.iter().find(|h| h.as_str() == hostname).or(hosts.first()) else { return Ok(Catalogue { has_rrdtool: true, graphs: vec![] }) };
        let base = format!("{data_dir}/{host}");
        let mut plugins = BTreeMap::new();
        for p in self.names(&base, true, false).await?.into_iter().filter(|p| is_safe_rrd_name(p)) {
            let files = self.names(&format!("{base}/{p}"), false, false).await?;
            plugins.insert(p, files);
        }
        Ok(Catalogue { has_rrdtool: true, graphs: graphs_from(&base, &plugins) })
    }

    /// One graph's values over `span`. An error when rrdtool can't be run at all; a single
    /// unreadable file is a gap.
    pub async fn history(&self, graph: &HistoryGraph, span: HistorySpan) -> Result<HistoryData, RouterError> {
        let mut fetched: BTreeMap<String, Option<RrdData>> = BTreeMap::new();
        for l in &graph.lines {
            if fetched.contains_key(&l.path) {
                continue;
            }
            let (r, s) = (span.resolution().to_string(), format!("-{}", span.seconds()));
            let res = self.exec(RRDTOOL, &["fetch", &l.path, "AVERAGE", "-r", &r, "-s", &s], false).await?;
            fetched.insert(l.path.clone(), if res.code == 0 { parse_rrd_fetch(&res.stdout) } else { None });
        }
        Ok(history_data(graph, &fetched))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_output() {
        let text = "                      shortterm            midterm           longterm\n\n1766400000: 1,2000000000e-01 2.0e-01 3.0e-01\n1766400600: nan -nan 4.0e-01\n1766401200: bad line\nnot a row\n";
        let d = parse_rrd_fetch(text).unwrap();
        assert_eq!(d.names, vec!["shortterm", "midterm", "longterm"]);
        assert_eq!(d.times, vec![1766400000, 1766400600]);
        assert_eq!(d.column("shortterm").unwrap(), &vec![Some(0.12), None]);
        assert_eq!(d.column("longterm").unwrap(), &vec![Some(0.3), Some(0.4)]);
        assert!(d.column("other").is_none());
        assert!(parse_rrd_fetch("ERROR: opening 'x': No such file").is_none());
        assert!(parse_rrd_fetch("").is_none());
    }

    #[test]
    fn safe_names() {
        for ok in ["load", "interface-br-lan", "ping-192.168.0.1.rrd", "cpu-0", "thermal-thermal_zone0", "a@b:c+d"] {
            assert!(is_safe_rrd_name(ok), "{ok}");
        }
        for bad in ["", "-r", "a b", "a/b", "..", "a..b", "x;rm", "$(x)", ".hidden"] {
            assert!(!is_safe_rrd_name(bad), "{bad}");
        }
    }

    fn plugins(list: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        list.iter().map(|(d, f)| (d.to_string(), f.iter().map(|x| x.to_string()).collect())).collect()
    }

    #[test]
    fn graphs_in_page_order() {
        let p = plugins(&[
            ("cpu-0", &["percent-idle.rrd"]),
            ("cpu-1", &["cpu-user.rrd"]),
            ("load", &["load.rrd"]),
            ("memory", &["memory-used.rrd", "memory-cached.rrd"]),
            ("interface-br-lan", &["if_octets.rrd", "if_packets.rrd"]),
            ("interface-bad name", &["if_octets.rrd"]),
            ("thermal-thermal_zone0", &["temperature.rrd"]),
            ("conntrack", &["conntrack.rrd"]),
            ("ping", &["ping-192.168.0.1.rrd", "ping_stddev-192.168.0.1.rrd"]),
            ("unknown", &["x.rrd"]),
        ]);
        let g = graphs_from("/tmp/rrd/router", &p);
        let ids: Vec<String> = g.iter().map(|x| x.id()).collect();
        assert_eq!(ids, vec!["Cpu:0", "Load:", "Memory:", "Traffic:br-lan", "Temperature:thermal_zone0", "Connections:", "Ping:192.168.0.1"]);
        assert!(g[0].lines[0].invert_percent);
        assert_eq!(g[2].lines.len(), 2);
        assert_eq!(g[3].lines[1].path, "/tmp/rrd/router/interface-br-lan/if_octets.rrd");
        assert_eq!(g[3].lines[1].ds, "tx");
        assert!(graphs_from("/tmp/rrd/router", &BTreeMap::new()).is_empty());
    }

    #[test]
    fn data_of_a_graph() {
        let g = graphs_from("/b", &plugins(&[("cpu", &["percent-idle.rrd"]), ("memory", &["memory-used.rrd", "memory-cached.rrd"])]));
        let rrd = |vals: Vec<Option<f64>>| Some(RrdData { names: vec!["value".into()], times: vec![10, 20, 30], columns: vec![vals] });
        // Idle percent is turned into busy; the row still being filled is dropped.
        let cpu = history_data(&g[0], &BTreeMap::from([("/b/cpu/percent-idle.rrd".to_string(), rrd(vec![Some(90.0), Some(120.0), None]))]));
        assert_eq!(cpu.times, vec![10, 20]);
        assert_eq!(cpu.values, vec![vec![Some(10.0), Some(0.0)]]);
        assert!(!cpu.is_empty());
        // A file that couldn't be read is all gaps; the other line still shows.
        let mem = history_data(&g[1], &BTreeMap::from([("/b/memory/memory-used.rrd".to_string(), rrd(vec![Some(1.0), Some(2.0), Some(3.0)])), ("/b/memory/memory-cached.rrd".to_string(), None)]));
        assert_eq!(mem.values, vec![vec![Some(1.0), Some(2.0), Some(3.0)], vec![None, None, None]]);
        // Nothing recorded at all.
        let none = history_data(&g[0], &BTreeMap::from([("/b/cpu/percent-idle.rrd".to_string(), rrd(vec![None, None, None]))]));
        assert!(none.is_empty());
        assert!(history_data(&g[0], &BTreeMap::new()).is_empty());
    }

    #[test]
    fn spans() {
        assert_eq!(HistorySpan::Hour.resolution(), 25);
        assert_eq!(HistorySpan::Day.resolution(), 600);
        assert_eq!(HistorySpan::Year.seconds(), 31_622_400);
    }
}
