//! Linux TUN 网络资源追踪、journal 持久化与崩溃/退出清理。

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Resource {
    Route(u8, usize),
    Rule(u8),
    WireguardRule(u8),
    WireguardCapture(u8),
    WireguardRoute {
        prefix: String,
        link: Option<(String, u32)>,
    },
    WireguardEndpoint(IpAddr),
}

pub(super) const WIREGUARD_METRIC: u32 = 1024;
pub(super) const WIREGUARD_UNREACHABLE_METRIC: u32 = 4096;
pub(super) const MAX_RESOURCES: usize = 256;
pub(super) const V4: &[&str] = &[
    "default",
    "10.0.0.0/8",
    "100.64.0.0/10",
    "127.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "224.0.0.0/4",
    "255.255.255.255/32",
];
pub(super) const V6: &[&str] = &["default", "::1/128", "fc00::/7", "fe80::/10", "ff00::/8"];
impl Resource {
    pub(super) fn id(&self) -> String {
        match self {
            Self::Route(f, i) => format!("{f}:route:{i}"),
            Self::Rule(f) => format!("{f}:rule"),
            Self::WireguardRule(f) => format!("{f}:wg-rule"),
            Self::WireguardCapture(f) => format!("{f}:wg-capture"),
            Self::WireguardRoute { prefix, link: None } => format!("wg-block|{prefix}"),
            Self::WireguardRoute {
                prefix,
                link: Some((name, index)),
            } => {
                format!("wg-route|{name}|{index}|{prefix}")
            }
            Self::WireguardEndpoint(endpoint) => format!("wg-endpoint|{endpoint}"),
        }
    }
    pub(super) fn all() -> Vec<Self> {
        [4, 6]
            .into_iter()
            .flat_map(|f| (0..prefixes(f).len()).map(move |i| Self::Route(f, i)))
            .chain([Self::Rule(4), Self::Rule(6)])
            .collect()
    }
    pub(super) fn for_session(wireguard: Option<&WireguardPlan>) -> Vec<Self> {
        let mut resources = Vec::new();
        if let Some(plan) = wireguard {
            // Both routes are Crossbow-owned. If the kernel removes the device
            // route, the less preferred unreachable route still blocks fallback.
            for prefix in &plan.prefixes {
                resources.push(Self::WireguardRoute {
                    prefix: prefix.clone(),
                    link: None,
                });
                resources.push(Self::WireguardRoute {
                    prefix: prefix.clone(),
                    link: Some((plan.device.clone(), plan.ifindex)),
                });
            }
            resources.extend([Self::WireguardRule(4), Self::WireguardRule(6)]);
            resources.extend(plan.endpoints.iter().copied().map(Self::WireguardEndpoint));
        }
        // Install public capture last. Recovery removes it first.
        resources.extend(Self::all().into_iter().map(|resource| match resource {
            Self::Rule(family) if wireguard.is_some() => Self::WireguardCapture(family),
            resource => resource,
        }));
        resources
    }
    pub(super) fn parse(id: &str, version: u64) -> Option<Self> {
        if let Some(resource) = Self::all().into_iter().find(|r| r.id() == id) {
            return Some(resource);
        }
        if version != 2 {
            return None;
        }
        let parts: Vec<_> = id.split('|').collect();
        let resource = match parts.as_slice() {
            ["4:wg-rule"] => Self::WireguardRule(4),
            ["6:wg-rule"] => Self::WireguardRule(6),
            ["4:wg-capture"] => Self::WireguardCapture(4),
            ["6:wg-capture"] => Self::WireguardCapture(6),
            ["wg-block", prefix] => Self::WireguardRoute {
                prefix: network::normalize_wireguard_prefix(prefix)?,
                link: None,
            },
            ["wg-route", name, index, prefix] if network::valid_wireguard_device(name) => {
                let index = index.parse::<u32>().ok().filter(|index| *index > 0)?;
                Self::WireguardRoute {
                    prefix: network::normalize_wireguard_prefix(prefix)?,
                    link: Some((name.to_string(), index)),
                }
            }
            ["wg-endpoint", endpoint] => {
                let endpoint = endpoint.parse::<IpAddr>().ok()?;
                let prefix = Self::endpoint_prefix(endpoint);
                network::normalize_wireguard_prefix(&prefix)?;
                Self::WireguardEndpoint(endpoint)
            }
            _ => return None,
        };
        (resource.id() == id).then_some(resource)
    }
    fn endpoint_prefix(endpoint: IpAddr) -> String {
        let length = if endpoint.is_ipv4() { 32 } else { 128 };
        format!("{endpoint}/{length}")
    }
    pub(super) fn family(&self) -> u8 {
        match self {
            Self::Route(f, _)
            | Self::Rule(f)
            | Self::WireguardRule(f)
            | Self::WireguardCapture(f) => *f,
            Self::WireguardRoute { prefix, .. } if prefix.contains(':') => 6,
            Self::WireguardEndpoint(IpAddr::V6(_)) => 6,
            _ => 4,
        }
    }
    pub(super) fn is_rule(&self) -> bool {
        matches!(
            self,
            Self::Rule(_) | Self::WireguardRule(_) | Self::WireguardCapture(_)
        )
    }
    pub(super) fn table(&self) -> u32 {
        match self {
            Self::WireguardRule(_) | Self::WireguardRoute { .. } => WIREGUARD_TABLE,
            _ => TABLE,
        }
    }
    pub(super) fn args(&self, action: &str) -> Vec<String> {
        let mut args = vec![format!("-{}", self.family())];
        match self {
            Self::WireguardRule(_) | Self::WireguardCapture(_) => {
                args.extend([
                    "rule".into(),
                    action.into(),
                    "from".into(),
                    "all".into(),
                    "iif".into(),
                    "lo".into(),
                ]);
                let priority = if matches!(self, Self::WireguardCapture(_)) {
                    args.extend(["fwmark".into(), "0/0xffffffff".into()]);
                    PRIORITY
                } else {
                    WIREGUARD_PRIORITY
                };
                args.extend([
                    "table".into(),
                    self.table().to_string(),
                    "priority".into(),
                    priority.to_string(),
                    "protocol".into(),
                    PROTOCOL.to_string(),
                ]);
            }
            Self::WireguardRoute { prefix, link } => {
                args.extend(["route".into(), action.into()]);
                if link.is_none() {
                    args.push("unreachable".into());
                }
                args.push(prefix.clone());
                if let Some((device, _)) = link {
                    args.extend(["dev".into(), device.clone()]);
                }
                let metric = if link.is_some() {
                    WIREGUARD_METRIC
                } else {
                    WIREGUARD_UNREACHABLE_METRIC
                };
                args.extend([
                    "table".into(),
                    WIREGUARD_TABLE.to_string(),
                    "proto".into(),
                    PROTOCOL.to_string(),
                    "metric".into(),
                    metric.to_string(),
                ]);
            }
            Self::WireguardEndpoint(endpoint) => {
                args.extend([
                    "route".into(),
                    action.into(),
                    "throw".into(),
                    Self::endpoint_prefix(*endpoint),
                    "table".into(),
                    TABLE.to_string(),
                    "proto".into(),
                    PROTOCOL.to_string(),
                ]);
                if endpoint.is_ipv6() {
                    args.extend(["metric".into(), "1024".into()]);
                }
            }
            Self::Rule(_) => args.extend([
                "rule".into(),
                action.into(),
                "not".into(),
                "from".into(),
                "all".into(),
                "fwmark".into(),
                MARK.to_string(),
                "table".into(),
                TABLE.to_string(),
                "priority".into(),
                PRIORITY.to_string(),
                "protocol".into(),
                PROTOCOL.to_string(),
            ]),
            Self::Route(f, index) => {
                args.extend(["route".into(), action.into()]);
                if *index != 0 {
                    args.push("throw".into());
                }
                args.push(prefixes(*f)[*index].into());
                if *index == 0 {
                    args.extend(["dev".into(), DEVICE.into()]);
                }
                args.extend([
                    "table".into(),
                    TABLE.to_string(),
                    "proto".into(),
                    PROTOCOL.to_string(),
                ]);
                if *f == 6 {
                    args.extend(["metric".into(), "1024".into()]);
                }
            }
        }
        args
    }
    pub(super) fn matches(&self, row: &Value) -> bool {
        let number = |key: &str, n: u32| {
            row[key].as_u64() == Some(n as u64)
                || row[key].as_str().and_then(|s| s.parse::<u32>().ok()) == Some(n)
        };
        if !number("protocol", PROTOCOL) {
            return false;
        }
        match self {
            Self::WireguardRule(_) | Self::WireguardCapture(_) => {
                let capture = matches!(self, Self::WireguardCapture(_));
                number(
                    "priority",
                    if capture {
                        PRIORITY
                    } else {
                        WIREGUARD_PRIORITY
                    },
                ) && number("table", self.table())
                    && row["src"] == "all"
                    && row["iif"] == "lo"
                    && (!capture
                        || (number("fwmark", 0)
                            && row.get("fwmask").is_none_or(|mask| mask == "0xffffffff")))
                    && row.as_object().is_some_and(|fields| {
                        fields.keys().all(|key| {
                            matches!(
                                key.as_str(),
                                "priority" | "src" | "table" | "protocol" | "iif"
                            ) || (capture && matches!(key.as_str(), "fwmark" | "fwmask"))
                        })
                    })
            }
            Self::WireguardRoute { prefix, link } => {
                let (kind, device, metric) = if let Some((device, _)) = link {
                    ("unicast", Some(device.as_str()), WIREGUARD_METRIC)
                } else {
                    (
                        "unreachable",
                        (self.family() == 6).then_some("lo"),
                        WIREGUARD_UNREACHABLE_METRIC,
                    )
                };
                self.matches_route(row, prefix, kind, device, metric)
            }
            Self::WireguardEndpoint(endpoint) => self.matches_route(
                row,
                &Self::endpoint_prefix(*endpoint),
                "throw",
                endpoint.is_ipv6().then_some("lo"),
                if endpoint.is_ipv6() { 1024 } else { 0 },
            ),
            Self::Rule(_) => {
                number("priority", PRIORITY)
                    && number("table", TABLE)
                    && row.get("not").is_some()
                    && row["src"] == "all"
                    && row["fwmark"] == format!("0x{MARK:x}")
                    && row.get("fwmask").is_none_or(|mask| mask == "0xffffffff")
                    && row.as_object().is_some_and(|m| {
                        m.keys().all(|key| {
                            matches!(
                                key.as_str(),
                                "priority"
                                    | "table"
                                    | "protocol"
                                    | "not"
                                    | "fwmark"
                                    | "fwmask"
                                    | "src"
                            )
                        })
                    })
            }
            Self::Route(f, index) => {
                let prefix = prefixes(*f)[*index];
                // iproute2 omits the host-length suffix in its JSON output.
                let printed = prefix
                    .strip_suffix(if *f == 4 { "/32" } else { "/128" })
                    .unwrap_or(prefix);
                row["dst"] == printed
                    && row.as_object().is_some_and(|m| {
                        m.keys().all(|key| {
                            matches!(
                                key.as_str(),
                                "dst"
                                    | "dev"
                                    | "protocol"
                                    | "scope"
                                    | "flags"
                                    | "metric"
                                    | "pref"
                                    | "type"
                                    | "table"
                            )
                        })
                    })
                    && if *f == 6 {
                        number("metric", 1024)
                    } else {
                        row.get("metric").is_none_or(|metric| metric == 0)
                    }
                    && if *index == 0 {
                        row["dev"] == DEVICE && row.get("type").is_none_or(|kind| kind == "unicast")
                    } else {
                        row["type"] == "throw"
                            && if *f == 6 {
                                row["dev"] == "lo"
                            } else {
                                row.get("dev").is_none()
                            }
                    }
            }
        }
    }
    fn matches_route(
        &self,
        row: &Value,
        prefix: &str,
        kind: &str,
        device: Option<&str>,
        metric: u32,
    ) -> bool {
        let printed = prefix.strip_suffix(if self.family() == 4 { "/32" } else { "/128" });
        (row["dst"] == prefix || printed.is_some_and(|ip| row["dst"] == ip))
            && row["type"].as_str().unwrap_or("unicast") == kind
            && row["dev"].as_str() == device
            && row["metric"].as_u64().unwrap_or(0) == u64::from(metric)
            && row.as_object().is_some_and(|fields| {
                fields.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "dst"
                            | "dev"
                            | "protocol"
                            | "scope"
                            | "flags"
                            | "metric"
                            | "pref"
                            | "type"
                            | "table"
                    )
                })
            })
    }
    pub(super) fn exists(&self) -> Result<bool, String> {
        self.exists_in(&network::routing_rows(self.family(), self.is_rule())?)
    }
    pub(super) fn exists_in(&self, rows: &[Value]) -> Result<bool, String> {
        let count = rows
            .iter()
            .filter(|row| in_table(row, self.table()) && self.matches(row))
            .count();
        if count > 1 {
            return Err("发现重复网络资源，保留记录供核查".into());
        }
        Ok(count == 1)
    }
}
pub(super) fn in_table(row: &Value, table: u32) -> bool {
    row["table"].as_u64() == Some(u64::from(table))
        || row["table"]
            .as_str()
            .and_then(|value| value.parse::<u32>().ok())
            == Some(table)
}
pub(super) fn prefixes(family: u8) -> &'static [&'static str] {
    if family == 4 {
        V4
    } else {
        V6
    }
}
fn change(resource: &Resource, action: &str) -> Result<(), String> {
    let args = resource.args(action);
    network::ip(&args.iter().map(String::as_str).collect::<Vec<_>>())
        .map(|_| ())
        .map_err(|error| {
            if matches!(resource, Resource::Route(_, _) | Resource::Rule(_)) {
                error
            } else if action == "add" {
                "无法添加 WireGuard 共存路由资源".into()
            } else {
                "无法清理 WireGuard 共存路由资源".into()
            }
        })
}

pub(super) struct Journal {
    pub(super) ifindex: u32,
    pub(super) resources: Vec<Resource>,
    pub(super) pending: Option<Resource>,
}
impl Journal {
    pub(super) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| "网络恢复记录损坏")?;
        let fields = value.as_object().ok_or("网络恢复记录损坏")?;
        if !fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "version" | "uid" | "ifindex" | "resources" | "pending"
            )
        }) {
            return Err("网络恢复记录包含未预期字段".into());
        }
        let version = value["version"]
            .as_u64()
            .filter(|version| matches!(version, 1 | 2))
            .ok_or("网络恢复记录版本不受支持")?;
        if value["uid"] != uid() {
            return Err("网络恢复记录不属于当前服务用户".into());
        }
        let ifindex = value["ifindex"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or("invalid interface record")?;
        let mut resources = Vec::new();
        let ids = value["resources"].as_array().ok_or("invalid resources")?;
        if ids.len() > MAX_RESOURCES {
            return Err("too many network resources".into());
        }
        for id in ids {
            let resource = id
                .as_str()
                .and_then(|id| Resource::parse(id, version))
                .ok_or("unknown resource in journal")?;
            if resources.contains(&resource) {
                return Err("duplicate journal resource".into());
            }
            resources.push(resource);
        }
        let pending = if value["pending"].is_null() {
            None
        } else {
            let resource = value["pending"]
                .as_str()
                .and_then(|id| Resource::parse(id, version))
                .ok_or("invalid pending resource")?;
            if resources.contains(&resource) {
                return Err("duplicate pending journal resource".into());
            }
            Some(resource)
        };
        Ok(Self {
            ifindex,
            resources,
            pending,
        })
    }
    pub(super) fn save(&self) -> Result<(), String> {
        let has_wireguard = self
            .resources
            .iter()
            .chain(self.pending.as_ref())
            .any(|resource| !matches!(resource, Resource::Route(_, _) | Resource::Rule(_)));
        let value = json!({"version":if has_wireguard { 2 } else { 1 },"uid":uid(),"ifindex":self.ifindex,
            "resources":self.resources.iter().map(Resource::id).collect::<Vec<_>>(),
            "pending":self.pending.as_ref().map(Resource::id)});
        let temp = Path::new(RUNTIME).join("network.json.tmp");
        write_private(
            &temp,
            &serde_json::to_vec(&value).map_err(|e| e.to_string())?,
        )?;
        fs::rename(&temp, JOURNAL).map_err(|e| e.to_string())?;
        File::open(RUNTIME)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())
    }
    pub(super) fn install(&mut self, resources: &[Resource]) -> Result<(), String> {
        self.save()?;
        for resource in resources {
            self.install_one(
                resource.clone(),
                || resource.exists(),
                || change(resource, "add"),
                Self::save,
            )?;
        }
        Ok(())
    }
    pub(super) fn install_one(
        &mut self,
        resource: Resource,
        exists: impl FnOnce() -> Result<bool, String>,
        add: impl FnOnce() -> Result<(), String>,
        mut save: impl FnMut(&Self) -> Result<(), String>,
    ) -> Result<(), String> {
        if exists()? {
            return Err("所需网络资源已存在，没有接管该资源".into());
        }
        self.pending = Some(resource.clone());
        save(self)?;
        if let Err(error) = add() {
            // An unsuccessful add (notably EEXIST) does not establish ownership.
            self.pending = None;
            save(self).map_err(|persist| format!("{error}；恢复记录保存失败：{persist}"))?;
            return Err(error);
        }
        self.resources.push(resource);
        self.pending = None;
        save(self)
    }
}

pub(super) fn read_private_journal(path: &Path) -> Result<Vec<u8>, String> {
    // O_NOFOLLOW blocks symlink redirection; O_NONBLOCK prevents a same-UID
    // FIFO replacement from stalling ExecStopPost until systemd kills cleanup.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err("网络恢复记录文件权限或类型异常".into());
    }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file)
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 65536 {
        return Err("network journal too large".into());
    }
    Ok(bytes)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn cleanup_journal_with(
    read_journal: impl FnOnce() -> Result<Vec<u8>, String>,
    mut save_journal: impl FnMut(&Journal) -> Result<(), String>,
    remove_journal: impl FnOnce() -> Result<(), String>,
    mut device_index: impl FnMut() -> Result<Option<u32>, String>,
    mut wireguard_index: impl FnMut(&str) -> Result<Option<u32>, String>,
    mut resource_exists: impl FnMut(&Resource) -> Result<bool, String>,
    mut delete_resource: impl FnMut(&Resource) -> Result<(), String>,
    delete_device: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let bytes = read_journal()?;
    let mut journal = Journal::decode(&bytes)?;
    if device_index()?.is_some_and(|index| index != journal.ifindex) {
        return Err("Crossbow 接口身份已变化，没有删除其他接口或网络记录".into());
    }
    while let Some(resource) = journal.resources.last() {
        if resource_exists(resource)? {
            if let Resource::WireguardRoute {
                link: Some((name, index)),
                ..
            } = resource
            {
                if wireguard_index(name)? != Some(*index) {
                    return Err("WireGuard 接口身份已变化，保留待核查的网络记录".into());
                }
            }
            delete_resource(resource)?;
            if resource_exists(resource)? {
                return Err("网络资源尚未移除，保留恢复记录".into());
            }
        }
        journal.resources.pop();
        save_journal(&journal)?;
    }
    // An intent recorded before `ip add` is not proof that the add succeeded.
    // In the crash window, prefer an explicit recovery error to deleting a
    // resource another network manager might have created concurrently.
    if let Some(pending) = &journal.pending {
        if resource_exists(pending)? {
            return Err(
                "网络恢复记录含有未确认创建的资源，已保留；请管理员核查并恢复后重试".into(),
            );
        }
        journal.pending = None;
        save_journal(&journal)?;
    }
    if device_index()? == Some(journal.ifindex) {
        delete_device()?;
    }
    remove_journal()
}

pub(super) fn cleanup() -> Result<(), String> {
    match fs::symlink_metadata(RUNTIME) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.to_string()),
    }
    own_directory(Path::new(RUNTIME))?;
    match fs::symlink_metadata(JOURNAL) {
        Ok(_) => {
            cleanup_journal_with(
                || read_private_journal(Path::new(JOURNAL)),
                Journal::save,
                || fs::remove_file(JOURNAL).map_err(|e| e.to_string()),
                network::tun_device_index,
                network::wireguard_interface_index,
                Resource::exists,
                |resource| change(resource, "del"),
                || network::ip(&["link", "delete", "dev", DEVICE]).map(|_| ()),
            )?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    match fs::symlink_metadata(SESSION) {
        Ok(_) => {
            own_directory(Path::new(SESSION))?;
            fs::remove_dir_all(SESSION).map_err(|e| e.to_string())?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    Ok(())
}
