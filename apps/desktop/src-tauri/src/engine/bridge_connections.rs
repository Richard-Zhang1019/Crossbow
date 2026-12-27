//! connections 快照瘦身、进程解析补充与时间戳解析。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use crate::platform::process_resolve::{
    socket_address, ConnectionSocket, ProcessLookup, SocketKey,
};
use serde::{Deserialize, Serialize};

/// 默认下推给前端的连接窗口行数；后端保留完整最新快照以支持全量过滤、
/// 按进程聚合与按需展开，避免巨型 IPC 载荷拖慢 WebView。
pub(crate) const CONN_DEFAULT_LIMIT: usize = 1000;
/// 防止异常 IPC 参数请求无限大窗口。
const CONN_MAX_LIMIT: usize = 20_000;

#[derive(Clone, Serialize)]
pub(super) struct ConnRow {
    id: String,
    host: String,
    rule: String,
    chains: String,
    up: u64,
    down: u64,
    network: String,
    kind: String,
    process: String,
    process_path: String,
    elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnQuery {
    #[serde(default)]
    pub filter: String,
    #[serde(default)]
    pub unknown_process_only: bool,
    #[serde(default)]
    pub sort: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProcessAgg {
    pub process: String,
    pub count: usize,
    pub up: u64,
    pub down: u64,
    pub max_elapsed: Option<u64>,
}

#[derive(Serialize)]
pub struct ConnPayload {
    rows: Vec<ConnRow>,
    upload_total: Option<u64>,
    download_total: Option<u64>,
    memory: Option<u64>,
    /// 超过当前窗口被截断时的原始总行数。
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated: Option<usize>,
    /// 内核快照里的未过滤总连接数。
    total: usize,
    /// 当前过滤条件在完整快照中命中的连接数。
    matched: usize,
    /// 按当前过滤条件在完整快照上聚合得到的进程列表。
    #[serde(skip_serializing_if = "Option::is_none")]
    apps: Option<Vec<ProcessAgg>>,
}

#[derive(Clone)]
pub(super) struct FullConnectionsSnapshot {
    rows: Vec<ConnRow>,
    upload_total: Option<u64>,
    download_total: Option<u64>,
    memory: Option<u64>,
}

impl FullConnectionsSnapshot {
    pub(super) fn prune(&mut self, id: &str) {
        self.rows.retain(|row| row.id != id);
    }

    pub(super) fn project(&self, query: &ConnQuery) -> ConnPayload {
        let total = self.rows.len();
        let needle = query.filter.trim().to_lowercase();
        let mut filtered: Vec<&ConnRow> = if query.unknown_process_only && needle.is_empty() {
            self.rows
                .iter()
                .filter(|r| r.process.trim().is_empty())
                .collect()
        } else if !needle.is_empty() {
            self.rows
                .iter()
                .filter(|r| {
                    [&r.host, &r.rule, &r.chains, &r.process]
                        .iter()
                        .any(|field| field.to_lowercase().contains(&needle))
                })
                .collect()
        } else {
            self.rows.iter().collect()
        };

        let matched = filtered.len();
        match query.sort.as_str() {
            "down" => filtered.sort_by(|a, b| b.down.cmp(&a.down).then_with(|| a.id.cmp(&b.id))),
            "up" => filtered.sort_by(|a, b| b.up.cmp(&a.up).then_with(|| a.id.cmp(&b.id))),
            "age" => filtered.sort_by(|a, b| {
                cmp_opt_u64_desc(a.elapsed_ms, b.elapsed_ms).then_with(|| a.id.cmp(&b.id))
            }),
            _ => {}
        }

        let mut app_map: HashMap<String, ProcessAgg> = HashMap::new();
        for r in &filtered {
            let key = r.process.trim().to_string();
            let entry = app_map.entry(key.clone()).or_insert_with(|| ProcessAgg {
                process: key,
                count: 0,
                up: 0,
                down: 0,
                max_elapsed: None,
            });
            entry.count += 1;
            entry.up = entry.up.saturating_add(r.up);
            entry.down = entry.down.saturating_add(r.down);
            if let Some(elapsed) = r.elapsed_ms {
                entry.max_elapsed =
                    Some(entry.max_elapsed.map_or(elapsed, |prev| prev.max(elapsed)));
            }
        }
        let mut apps: Vec<ProcessAgg> = app_map.into_values().collect();
        apps.sort_by(|a, b| {
            let ord = match query.sort.as_str() {
                "down" => b.down.cmp(&a.down),
                "up" => b.up.cmp(&a.up),
                "age" => cmp_opt_u64_desc(a.max_elapsed, b.max_elapsed),
                _ => b
                    .down
                    .saturating_add(b.up)
                    .cmp(&a.down.saturating_add(a.up)),
            };
            ord.then_with(|| a.process.cmp(&b.process))
        });

        let limit = query
            .limit
            .filter(|&n| n > 0)
            .unwrap_or(CONN_DEFAULT_LIMIT)
            .min(CONN_MAX_LIMIT);
        let rows: Vec<ConnRow> = filtered.into_iter().take(limit).cloned().collect();
        let truncated = (matched > rows.len()).then_some(total);

        ConnPayload {
            rows,
            upload_total: self.upload_total,
            download_total: self.download_total,
            memory: self.memory,
            truncated,
            total,
            matched,
            apps: Some(apps),
        }
    }
}

fn cmp_opt_u64_desc(a: Option<u64>, b: Option<u64>) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => b.cmp(&a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub(super) fn local_proxy_socket(
    id: &str,
    metadata: &serde_json::Value,
) -> Option<ConnectionSocket> {
    if id.is_empty() {
        return None;
    }
    let text = |key: &str| {
        metadata
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    };
    // Limit OS lookups to a verified local proxy ingress. TUN and LAN client
    // metadata may describe a flow that has no corresponding local socket.
    let source = text("sourceIP").parse::<IpAddr>().ok()?.to_canonical();
    let inbound = text("inboundIP").parse::<IpAddr>().ok()?.to_canonical();
    if !source.is_loopback() || !inbound.is_loopback() {
        return None;
    }
    let port = |key: &str| {
        let value = metadata.get(key)?;
        let number = value
            .as_str()
            .and_then(|s| s.parse::<u16>().ok())
            .or_else(|| value.as_u64().and_then(|n| u16::try_from(n).ok()))?;
        (number != 0).then_some(number)
    };
    let local = socket_address(source, port("sourcePort")?);
    let peer = socket_address(inbound, port("inboundPort")?);
    let socket = match (text("network"), text("type")) {
        ("tcp", "HTTP" | "HTTPS" | "Socks4" | "Socks5")
            if cfg!(any(target_os = "macos", windows)) =>
        {
            SocketKey::Tcp { local, peer }
        }
        ("udp", "Socks5") if cfg!(windows) => SocketKey::Udp(local),
        _ => return None,
    };
    Some(ConnectionSocket {
        id: id.to_owned(),
        socket,
    })
}

/// Parse the full core snapshot; callers project windows/filters on demand.
pub(super) fn parse_connections(
    raw: &str,
    process_lookup: Option<&mut ProcessLookup>,
) -> Option<FullConnectionsSnapshot> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let now_ms = now_unix_ms();
    let mut rows = Vec::new();
    let mut requests = HashSet::new();
    let mut positions = Vec::new();
    let conns = v.get("connections").and_then(|c| c.as_array());
    if let Some(conns) = conns {
        rows.reserve(conns.len());
        for c in conns {
            let md = &c["metadata"];
            let str_at = |k: &str| md.get(k).and_then(|x| x.as_str()).unwrap_or("");
            let host = {
                let h = str_at("host");
                let port = str_at("destinationPort");
                let target = if h.is_empty() {
                    str_at("destinationIP")
                } else {
                    h
                };
                if port.is_empty() {
                    target.to_owned()
                } else if target.contains(':') && !target.starts_with('[') {
                    format!("[{target}]:{port}")
                } else {
                    format!("{target}:{port}")
                }
            };
            let id = c["id"].as_str().unwrap_or("");
            let process_path = str_at("processPath");
            let process = if str_at("process").is_empty() {
                process_path.rsplit(['/', '\\']).next().unwrap_or("")
            } else {
                str_at("process")
            };
            if process_lookup.is_some() && process.is_empty() && process_path.is_empty() {
                if let Some(request) = local_proxy_socket(id, md) {
                    requests.insert(request);
                    positions.push(rows.len());
                }
            }
            rows.push(ConnRow {
                id: id.to_owned(),
                host,
                rule: format!(
                    "{}{}",
                    c.get("rule").and_then(|x| x.as_str()).unwrap_or(""),
                    c.get("rulePayload")
                        .and_then(|x| x.as_str())
                        .map(|p| format!(" {p}"))
                        .unwrap_or_default()
                ),
                chains: c
                    .get("chains")
                    .and_then(|x| x.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|s| s.as_str())
                            .collect::<Vec<_>>()
                            .join(" → ")
                    })
                    .unwrap_or_default(),
                up: c.get("upload").and_then(|x| x.as_u64()).unwrap_or(0),
                down: c.get("download").and_then(|x| x.as_u64()).unwrap_or(0),
                network: str_at("network").to_string(),
                kind: str_at("type").to_string(),
                process: process.to_owned(),
                process_path: process_path.to_owned(),
                elapsed_ms: c
                    .get("start")
                    .and_then(|x| x.as_str())
                    .and_then(parse_rfc3339_ms)
                    .and_then(|start| now_ms.checked_sub(start)),
            });
        }
    }
    if let (Some(lookup), Some(conns)) = (process_lookup, conns) {
        let resolved = lookup.update(requests);
        for index in positions {
            let row = &mut rows[index];
            let Some(request) = local_proxy_socket(&row.id, &conns[index]["metadata"]) else {
                continue;
            };
            if let Some(process) = resolved.get(&request) {
                row.process.clone_from(&process.name);
                row.process_path.clone_from(&process.path);
            }
        }
    }
    Some(FullConnectionsSnapshot {
        rows,
        upload_total: v.get("uploadTotal").and_then(|x| x.as_u64()),
        download_total: v.get("downloadTotal").and_then(|x| x.as_u64()),
        memory: v.get("memory").and_then(|x| x.as_u64()),
    })
}

#[cfg(test)]
pub(super) fn compact_connections(
    raw: &str,
    process_lookup: Option<&mut ProcessLookup>,
) -> Option<serde_json::Value> {
    parse_connections(raw, process_lookup)
        .and_then(|snapshot| serde_json::to_value(snapshot.project(&ConnQuery::default())).ok())
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Parse RFC3339 without dropping the timezone after fractional seconds.
pub(super) fn parse_rfc3339_ms(s: &str) -> Option<u64> {
    if !s.is_ascii() || s.len() < 20 {
        return None;
    }
    if &s[4..5] != "-"
        || &s[7..8] != "-"
        || !matches!(&s[10..11], "T" | "t")
        || &s[13..14] != ":"
        || &s[16..17] != ":"
    {
        return None;
    }
    let number = |a: usize, b: usize| -> Option<i64> {
        let part = s.get(a..b)?;
        if !part.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let year = number(0, 4)?;
    let mo = number(5, 7)?;
    let day = number(8, 10)?;
    let hour = number(11, 13)?;
    let minute = number(14, 16)?;
    let second = number(17, 19)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=days_in_month).contains(&day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut suffix = &s[19..];
    let mut millis = 0i64;
    if let Some(fraction) = suffix.strip_prefix('.') {
        let digits = fraction.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        let first = &fraction[..digits.min(3)];
        millis = first.parse::<i64>().ok()? * 10i64.pow(3 - first.len() as u32);
        suffix = &fraction[digits..];
    }
    let offset = if suffix == "Z" || suffix == "z" {
        0
    } else {
        if suffix.len() != 6 || !matches!(&suffix[..1], "+" | "-") || &suffix[3..4] != ":" {
            return None;
        }
        if !suffix[1..3]
            .bytes()
            .chain(suffix[4..6].bytes())
            .all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let h = suffix[1..3].parse::<i64>().ok()?;
        let m = suffix[4..6].parse::<i64>().ok()?;
        if h > 23 || m > 59 {
            return None;
        }
        (h * 60 + m) * if suffix.starts_with('-') { -1 } else { 1 }
    };
    let y = year - if mo <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = mo + if mo > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let days = era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468;
    let timestamp =
        (days * 86400 + hour * 3600 + minute * 60 + second - offset * 60) * 1000 + millis;
    u64::try_from(timestamp).ok()
}
