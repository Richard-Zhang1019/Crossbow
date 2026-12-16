//! sing-box 受控 GEOIP/GEOSITE `.srs` 规则集预下载、多镜像回退与完整性校验（#766）。
//!
//! 设计要点：
//! 1. **多镜像受控回退**：按 `SRS_MIRRORS` 顺序（`gh-proxy` → `jsdelivr` → `github-raw`）
//!    预下载规则集并注入 `type: "local"`，消除 sing-box 启动期对单一第三方代理的强依赖。
//! 2. **分层完整性校验**：
//!    - 大小上下限（防截断与 DoS 响应）
//!    - SRS 二进制头部（`b"SRS"` + 版本 `1..=5`；sing-box v1.14.2 的 RuleSetVersionCurrent）+ zlib 完整解压与 Adler-32 校验 +
//!      首部 uvarint `rule_count >= 1`（防 HTML 错误页、半截残片与压缩炸弹）
//!    - 固定 SHA-256 清单（内置表 + `work_dir/rule-sets/checksums.json`，命中时严格 fail-closed）
//!    - 跨源摘要交叉验证：无固定清单时，若首个命中为第三方镜像，自动向独立源复核 SHA-256；
//!      若与官方源冲突则以官方源为准，若两第三方镜像冲突且官方源不可达则 fail-closed 拒绝；
//!      仅在其余独立源均不可达的受限网络下，降级接受通过格式与 zlib 校验的单镜像并落审计日志。
//! 3. **本地缓存防篡改与离线兜底**：
//!    - 每次复用缓存前重新计算本地 `.srs` 的 SHA-256 并与 `cache-index.json` 核对；
//!    - TTL 24 小时内直接复用，过期刷新全部失败时可安全回退到已校验的旧缓存。

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbow_core::singbox_convert::{
    extract_managed_srs_rule_sets, localize_srs_rule_sets, ManagedSrsRuleSet, SrsMirror,
};
use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::platform::fs_perms;

/// 单个 `.srs` 规则集下载体积上限（16 MiB）：真实 geoip/geosite 二进制通常在数 KB 到数 MB。
pub const MAX_SRS_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// `.srs` zlib 解压上限（64 MiB）：防止恶意压缩炸弹耗尽内存。
pub const MAX_SRS_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// 本地缓存刷新周期（24 小时，与原 `update_interval: "24h"` 对齐）。
pub const SRS_CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const SRS_HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const RULE_SETS_DIR: &str = "rule-sets";
const CACHE_INDEX_FILE: &str = "cache-index.json";
const PINNED_CHECKSUMS_FILE: &str = "checksums.json";

/// 可扩展的内置固定 SHA-256 表（`relative_path -> 64-hex lowercase sha256`）。
/// 说明：上游 `MetaCubeX/meta-rules-dat@sing` 为每日滚动分支且未发布官方签名清单，
/// 因此默认留空，由「跨源摘要交叉验证 + SRS/zlib 格式校验」与可选的本地
/// `rule-sets/checksums.json` 清单共同保障；待上游提供固定版本/摘要接口后可直接填入。
pub const PINNED_SRS_SHA256: &[(&str, &str)] = &[];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VerificationKind {
    PinnedSha256,
    OfficialUpstream,
    CrossMirrorConsensus,
    SingleMirrorFormatOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CacheRecord {
    tag: String,
    relative_path: String,
    sha256: String,
    source: String,
    verification: VerificationKind,
    updated_at: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct CacheIndex {
    entries: BTreeMap<String, CacheRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedSrs {
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub source_name: String,
    pub verification: VerificationKind,
}

/// 校验 `.srs` 二进制格式完整性：
/// - 体积界限（`6..=MAX_SRS_FILE_BYTES`）
/// - 3 字节魔数 `b"SRS"` + 1 字节协议版本（`1..=5`；sing-box v1.14.2 的 RuleSetVersionCurrent）
/// - 完整 zlib 解压（含 Adler-32 校验）与解压体积上限
/// - 解压流首部合法 uvarint `rule_count >= 1`
pub fn validate_srs_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 6 {
        return Err(crate::trf!(
            "SRS 文件过短（{} 字节）",
            "SRS file too short ({} bytes)",
            bytes.len()
        ));
    }
    if (bytes.len() as u64) > MAX_SRS_FILE_BYTES {
        return Err(crate::trf!(
            "SRS 文件超出体积上限（{} > {MAX_SRS_FILE_BYTES} 字节）",
            "SRS file exceeds size limit ({} > {MAX_SRS_FILE_BYTES} bytes)",
            bytes.len()
        ));
    }
    if &bytes[..3] != b"SRS" {
        return Err(crate::tr_msg(
            "SRS 文件魔数无效（非 sing-box 二进制规则集）",
            "Invalid SRS magic header (not a sing-box binary rule-set)",
        )
        .into());
    }
    let version = bytes[3];
    if !(1..=5).contains(&version) {
        return Err(crate::trf!(
            "不支持的 SRS 格式版本：{version}",
            "Unsupported SRS format version: {version}"
        ));
    }
    let mut decoder = ZlibDecoder::new(&bytes[4..]);
    let mut uncompressed = Vec::new();
    let mut limited = (&mut decoder).take(MAX_SRS_UNCOMPRESSED_BYTES.saturating_add(1));
    limited.read_to_end(&mut uncompressed).map_err(|e| {
        crate::trf!(
            "SRS zlib 数据损坏或截断：{e}",
            "SRS zlib payload corrupted or truncated: {e}"
        )
    })?;
    if (uncompressed.len() as u64) > MAX_SRS_UNCOMPRESSED_BYTES {
        return Err(crate::trf!(
            "SRS 解压后体积超出上限（>{MAX_SRS_UNCOMPRESSED_BYTES} 字节）",
            "SRS decompressed payload exceeds limit (>{MAX_SRS_UNCOMPRESSED_BYTES} bytes)"
        ));
    }
    let rule_count = read_uvarint(&uncompressed)
        .ok_or_else(|| crate::tr_msg("SRS 规则计数头部损坏", "Corrupted SRS rule count header"))?;
    if rule_count == 0 {
        return Err(crate::tr_msg(
            "SRS 规则集为空（rule_count = 0）",
            "Empty SRS rule-set (rule_count = 0)",
        )
        .into());
    }
    Ok(())
}

/// 解析 Go `encoding/binary.Uvarint`（最多 10 字节，防溢出）。
fn read_uvarint(input: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    let mut shift: u32 = 0;
    for (idx, &byte) in input.iter().take(10).enumerate() {
        if byte < 0x80 {
            if idx == 9 && byte > 1 {
                return None;
            }
            return Some(value | (u64::from(byte) << shift));
        }
        value |= u64::from(byte & 0x7f) << shift;
        shift += 7;
    }
    None
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_safe_tag_filename(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.contains('/')
        && !tag.contains('\\')
        && !tag.contains("..")
        && tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'!' | b'@'))
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn load_pinned_checksums(rule_sets_dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut map: BTreeMap<String, String> = PINNED_SRS_SHA256
        .iter()
        .map(|(rel, hex)| ((*rel).to_string(), hex.to_ascii_lowercase()))
        .collect();
    let manifest_path = rule_sets_dir.join(PINNED_CHECKSUMS_FILE);
    if !manifest_path.exists() {
        return Ok(map);
    }
    let raw = std::fs::read_to_string(&manifest_path).map_err(|e| {
        crate::trf!(
            "读取规则集校验清单失败：{e}",
            "Failed to read rule-set checksum manifest: {e}"
        )
    })?;
    let parsed: BTreeMap<String, String> = serde_json::from_str(&raw).map_err(|e| {
        crate::trf!(
            "解析规则集校验清单失败：{e}",
            "Failed to parse rule-set checksum manifest: {e}"
        )
    })?;
    for (rel, hex) in parsed {
        let normalized = hex.trim().to_ascii_lowercase();
        if !is_valid_sha256_hex(&normalized) {
            return Err(crate::trf!(
                "校验清单中 {rel} 的 SHA-256 格式无效",
                "Invalid SHA-256 format in checksum manifest for {rel}"
            ));
        }
        map.insert(rel, normalized);
    }
    Ok(map)
}

fn load_cache_index(rule_sets_dir: &Path) -> CacheIndex {
    let path = rule_sets_dir.join(CACHE_INDEX_FILE);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_cache_index(rule_sets_dir: &Path, index: &CacheIndex) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(index).map_err(|e| e.to_string())?;
    fs_perms::write_private(&rule_sets_dir.join(CACHE_INDEX_FILE), &bytes)
        .map_err(|e| e.to_string())
}

fn write_srs_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest.parent().ok_or_else(|| {
        crate::tr_msg(
            "规则集缓存路径缺少父目录",
            "Rule-set cache path missing parent",
        )
        .to_string()
    })?;
    let mut temp = tempfile::Builder::new()
        .prefix(".srs-")
        .tempfile_in(parent)
        .map_err(|e| format!("create srs temp file: {e}"))?;
    temp.write_all(bytes)
        .map_err(|e| format!("write srs temp file: {e}"))?;
    temp.flush()
        .map_err(|e| format!("flush srs temp file: {e}"))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("sync srs temp file: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o600));
    }
    temp.persist(dest)
        .map_err(|e| format!("install srs file: {}", e.error))?;
    Ok(())
}

/// 核验本地缓存的 `.srs` 文件是否完整且与 `cache-index.json`（及可选固定校验和）一致。
fn verify_cached_file(
    path: &Path,
    record: Option<&CacheRecord>,
    pinned_sha256: Option<&str>,
) -> Option<String> {
    let record = record?;
    let bytes = std::fs::read(path).ok()?;
    validate_srs_bytes(&bytes).ok()?;
    let actual = sha256_hex_bytes(&bytes);
    if actual != record.sha256 {
        return None;
    }
    if let Some(expected) = pinned_sha256 {
        if actual != expected {
            return None;
        }
    }
    Some(actual)
}

fn download_srs_http(url: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new().timeout(SRS_HTTP_TIMEOUT).build();
    let resp = agent.get(url).call().map_err(|e| e.to_string())?;
    if resp.status() >= 400 {
        return Err(format!("HTTP {}", resp.status()));
    }
    if let Some(len) = resp
        .header("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&len| len > MAX_SRS_FILE_BYTES)
    {
        return Err(format!(
            "response exceeds limit ({len} > {MAX_SRS_FILE_BYTES} bytes)"
        ));
    }
    let mut reader = resp
        .into_reader()
        .take(MAX_SRS_FILE_BYTES.saturating_add(1));
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|e| format!("read body: {e}"))?;
    if (buf.len() as u64) > MAX_SRS_FILE_BYTES {
        return Err(format!(
            "downloaded file exceeds limit (>{MAX_SRS_FILE_BYTES} bytes)"
        ));
    }
    Ok(buf)
}

/// 多镜像回退 + 分层完整性校验的核心状态机（纯函数注入 fetcher，便于单测全覆盖）。
pub(crate) fn fetch_and_verify_with(
    rule_set: &ManagedSrsRuleSet,
    pinned_sha256: Option<&str>,
    mut fetcher: impl FnMut(&str) -> Result<Vec<u8>, String>,
    mut log: impl FnMut(&str),
) -> Result<VerifiedSrs, String> {
    let mut errors: Vec<String> = Vec::new();

    if let Some(expected) = pinned_sha256 {
        let expected_lower = expected.to_ascii_lowercase();
        for (mirror, url) in &rule_set.sources {
            match fetcher(url) {
                Ok(bytes) => {
                    if let Err(err) = validate_srs_bytes(&bytes) {
                        errors.push(format!("{}: {err}", mirror.name));
                        continue;
                    }
                    let actual = sha256_hex_bytes(&bytes);
                    if actual != expected_lower {
                        let msg = format!(
                            "{}: SHA-256 mismatch (got {actual}, want {expected_lower})",
                            mirror.name
                        );
                        log(&format!("SRS {} rejected: {msg}", rule_set.tag));
                        errors.push(msg);
                        continue;
                    }
                    return Ok(VerifiedSrs {
                        bytes,
                        sha256: actual,
                        source_name: mirror.name.to_string(),
                        verification: VerificationKind::PinnedSha256,
                    });
                }
                Err(err) => errors.push(format!("{}: {err}", mirror.name)),
            }
        }
        return Err(crate::trf!(
            "{} 所有镜像均未通过固定 SHA-256 校验：{}",
            "{} failed pinned SHA-256 verification across all mirrors: {}",
            rule_set.tag,
            errors.join("; ")
        ));
    }

    // 无固定清单：依次拉取，并对第三方镜像执行独立源 SHA-256 交叉校验。
    let mut first_candidate: Option<(SrsMirror, Vec<u8>, String)> = None;
    let mut mismatch_detected = false;

    for (mirror, url) in &rule_set.sources {
        let bytes = match fetcher(url) {
            Ok(bytes) => bytes,
            Err(err) => {
                errors.push(format!("{}: {err}", mirror.name));
                continue;
            }
        };
        if let Err(err) = validate_srs_bytes(&bytes) {
            errors.push(format!("{}: {err}", mirror.name));
            continue;
        }
        let sha256 = sha256_hex_bytes(&bytes);

        if mirror.is_official {
            if let Some((prev_mirror, _, ref prev_sha)) = first_candidate {
                if prev_sha != &sha256 {
                    log(&format!(
                        "SRS {} mirror mismatch: {} ({}) != {} ({}); using official upstream",
                        rule_set.tag, prev_mirror.name, prev_sha, mirror.name, sha256
                    ));
                }
            }
            return Ok(VerifiedSrs {
                bytes,
                sha256,
                source_name: mirror.name.to_string(),
                verification: VerificationKind::OfficialUpstream,
            });
        }

        match &first_candidate {
            None => {
                first_candidate = Some((*mirror, bytes, sha256));
            }
            Some((prev_mirror, prev_bytes, prev_sha)) => {
                if *prev_sha == sha256 {
                    return Ok(VerifiedSrs {
                        bytes: prev_bytes.clone(),
                        sha256,
                        source_name: format!("{}+{}", prev_mirror.name, mirror.name),
                        verification: VerificationKind::CrossMirrorConsensus,
                    });
                }
                mismatch_detected = true;
                let msg = format!(
                    "mirror digest conflict: {} ({prev_sha}) != {} ({sha256})",
                    prev_mirror.name, mirror.name
                );
                log(&format!(
                    "SRS {} {msg}; consulting official upstream",
                    rule_set.tag
                ));
                errors.push(msg);
            }
        }
    }

    if mismatch_detected {
        return Err(crate::trf!(
            "{} 第三方镜像摘要不一致且官方源不可达，已拒绝加载：{}",
            "{} third-party mirror digests conflict and official upstream is unreachable: {}",
            rule_set.tag,
            errors.join("; ")
        ));
    }

    if let Some((mirror, bytes, sha256)) = first_candidate {
        log(&format!(
            "SRS {} downloaded from single reachable mirror {} (sha256={sha256}); cross-source verification unavailable: {}",
            rule_set.tag,
            mirror.name,
            errors.join("; ")
        ));
        return Ok(VerifiedSrs {
            bytes,
            sha256,
            source_name: mirror.name.to_string(),
            verification: VerificationKind::SingleMirrorFormatOnly,
        });
    }

    Err(crate::trf!(
        "{} 所有镜像源均失败：{}",
        "{} failed across all mirrors: {}",
        rule_set.tag,
        errors.join("; ")
    ))
}

/// 准备 sing-box 配置中所有受控 `geoip-*` / `geosite-*` 规则集：
/// 通过多镜像预下载 + 完整性校验缓存到 `work_dir/rule-sets/<tag>.srs`，
/// 并将配置中的对应条目改写为 `type: "local"`。
pub fn prepare_singbox_rule_sets(work_dir: &Path, singbox_json: &str) -> Result<String, String> {
    prepare_singbox_rule_sets_with(work_dir, singbox_json, now_epoch_secs(), download_srs_http)
}

pub(crate) fn prepare_singbox_rule_sets_with(
    work_dir: &Path,
    singbox_json: &str,
    now_secs: u64,
    mut fetcher: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<String, String> {
    let managed = extract_managed_srs_rule_sets(singbox_json)?;
    if managed.is_empty() {
        return Ok(singbox_json.to_string());
    }

    let rule_sets_dir = work_dir.join(RULE_SETS_DIR);
    crossbow_core::secure_write::ensure_private_dir(&rule_sets_dir)
        .map_err(|e| format!("create rule-sets dir: {e}"))?;

    let pinned = load_pinned_checksums(&rule_sets_dir)?;
    let mut index = load_cache_index(&rule_sets_dir);
    let mut localized_paths = BTreeMap::new();
    let mut index_dirty = false;

    for rule_set in &managed {
        if !is_safe_tag_filename(&rule_set.tag) {
            return Err(crate::trf!(
                "规则集标识不安全：{}",
                "Unsafe rule-set tag: {}",
                rule_set.tag
            ));
        }
        let dest = rule_sets_dir.join(format!("{}.srs", rule_set.tag));
        let expected_sha = pinned.get(&rule_set.relative_path).map(String::as_str);
        let existing_record = index.entries.get(&rule_set.tag);
        let cached_sha = verify_cached_file(&dest, existing_record, expected_sha);

        if let (Some(_), Some(record)) = (&cached_sha, existing_record) {
            if now_secs.saturating_sub(record.updated_at) < SRS_CACHE_TTL_SECS {
                localized_paths.insert(rule_set.tag.clone(), dest.display().to_string());
                continue;
            }
        }

        let log_work_dir = work_dir.to_path_buf();
        match fetch_and_verify_with(rule_set, expected_sha, &mut fetcher, |line| {
            crate::engine::manager::append_decision(&log_work_dir, line);
        }) {
            Ok(verified) => {
                write_srs_atomic(&dest, &verified.bytes)?;
                index.entries.insert(
                    rule_set.tag.clone(),
                    CacheRecord {
                        tag: rule_set.tag.clone(),
                        relative_path: rule_set.relative_path.clone(),
                        sha256: verified.sha256,
                        source: verified.source_name,
                        verification: verified.verification,
                        updated_at: now_secs,
                    },
                );
                index_dirty = true;
                localized_paths.insert(rule_set.tag.clone(), dest.display().to_string());
            }
            Err(err) => {
                if cached_sha.is_some() {
                    crate::engine::manager::append_decision(
                        work_dir,
                        &format!(
                            "SRS {} refresh failed ({err}); falling back to verified local cache",
                            rule_set.tag
                        ),
                    );
                    localized_paths.insert(rule_set.tag.clone(), dest.display().to_string());
                } else {
                    return Err(err);
                }
            }
        }
    }

    if index_dirty {
        save_cache_index(&rule_sets_dir, &index)?;
    }

    localize_srs_rule_sets(singbox_json, &localized_paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::path::PathBuf;

    fn make_valid_srs(version: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![b'S', b'R', b'S', version];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(payload).unwrap();
        let compressed = encoder.finish().unwrap();
        out.extend_from_slice(&compressed);
        out
    }

    fn sample_converted_config() -> String {
        let yaml = r#"
proxies:
  - name: HK-01
    type: ss
    server: 127.0.0.1
    port: 8388
    cipher: aes-128-gcm
    password: pw
rules:
  - GEOIP,CN,DIRECT
  - GEOSITE,cn,DIRECT
  - MATCH,HK-01
"#;
        crossbow_core::convert_to_singbox(yaml, 7897, false, None).unwrap()
    }

    #[test]
    fn validate_srs_bytes_accepts_valid_v1_to_v5_and_rejects_corrupt_inputs() {
        for version in 1..=5 {
            let valid = make_valid_srs(version, &[0x01, 0x00, 0xff, 0x00]);
            validate_srs_bytes(&valid).unwrap_or_else(|e| panic!("v{version} failed: {e}"));
        }

        // 非 SRS 魔数（例如代理返回 HTML 错误页）
        assert!(validate_srs_bytes(b"<html>502 Bad Gateway</html>").is_err());
        // 不支持的版本号
        assert!(validate_srs_bytes(&make_valid_srs(0, &[0x01, 0xff])).is_err());
        assert!(validate_srs_bytes(&make_valid_srs(99, &[0x01, 0xff])).is_err());
        // 截断的 zlib 载荷
        let mut truncated = make_valid_srs(2, &[0x02, 0x00, 0x01, 0x02, 0xff]);
        truncated.pop();
        truncated.pop();
        assert!(validate_srs_bytes(&truncated).is_err());
        // 规则计数为 0
        assert!(validate_srs_bytes(&make_valid_srs(2, &[0x00])).is_err());
        // 过短
        assert!(validate_srs_bytes(b"SRS\x02").is_err());
    }

    #[test]
    fn pinned_sha256_falls_back_past_tampered_mirror_and_fails_closed_when_all_mismatch() {
        let cfg = sample_converted_config();
        let managed = extract_managed_srs_rule_sets(&cfg).unwrap();
        let geoip = &managed[0];
        let good = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);
        let tampered = make_valid_srs(2, &[0x02, 0x00, 0xff, 0x00]);
        let good_sha = sha256_hex_bytes(&good);

        let mut logs = Vec::new();
        let verified = fetch_and_verify_with(
            geoip,
            Some(&good_sha),
            |url| {
                if url.contains("gh-proxy.com") {
                    Ok(tampered.clone())
                } else if url.contains("cdn.jsdelivr.net") {
                    Ok(good.clone())
                } else {
                    Err("offline".into())
                }
            },
            |line| logs.push(line.to_string()),
        )
        .unwrap();
        assert_eq!(verified.verification, VerificationKind::PinnedSha256);
        assert_eq!(verified.source_name, "jsdelivr");
        assert_eq!(verified.sha256, good_sha);
        assert!(logs.iter().any(|l| l.contains("SHA-256 mismatch")));

        // 所有源均不匹配 → fail closed
        let err = fetch_and_verify_with(geoip, Some(&good_sha), |_| Ok(tampered.clone()), |_| {})
            .unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");
    }

    #[test]
    fn cross_mirror_consensus_accepts_matching_mirrors_and_official_overrides_tampered_mirror() {
        let cfg = sample_converted_config();
        let managed = extract_managed_srs_rule_sets(&cfg).unwrap();
        let geoip = &managed[0];
        let good = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);
        let tampered = make_valid_srs(2, &[0x03, 0x00, 0xff, 0x00]);

        // 两独立镜像一致 → CrossMirrorConsensus（无需打官方源）
        let consensus = fetch_and_verify_with(
            geoip,
            None,
            |url| {
                if url.contains("gh-proxy.com") || url.contains("cdn.jsdelivr.net") {
                    Ok(good.clone())
                } else {
                    panic!("should not query official source after consensus");
                }
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(
            consensus.verification,
            VerificationKind::CrossMirrorConsensus
        );
        assert_eq!(consensus.bytes, good);

        // gh-proxy 篡改，jsdelivr 不可达，官方源返回正版 → 采纳官方源
        let mut logs = Vec::new();
        let official = fetch_and_verify_with(
            geoip,
            None,
            |url| {
                if url.contains("gh-proxy.com") {
                    Ok(tampered.clone())
                } else if url.contains("cdn.jsdelivr.net") {
                    Err("timeout".into())
                } else {
                    Ok(good.clone())
                }
            },
            |l| logs.push(l.to_string()),
        )
        .unwrap();
        assert_eq!(official.verification, VerificationKind::OfficialUpstream);
        assert_eq!(official.bytes, good);
        assert!(logs.iter().any(|l| l.contains("mirror mismatch")));

        // 两个第三方镜像冲突且官方源不可达 → fail closed
        let err = fetch_and_verify_with(
            geoip,
            None,
            |url| {
                if url.contains("gh-proxy.com") {
                    Ok(tampered.clone())
                } else if url.contains("cdn.jsdelivr.net") {
                    Ok(good.clone())
                } else {
                    Err("network unreachable".into())
                }
            },
            |_| {},
        )
        .unwrap_err();
        assert!(
            err.contains("冲突") || err.contains("不一致") || err.contains("conflict"),
            "{err}"
        );
    }

    #[test]
    fn single_reachable_mirror_succeeds_with_format_validation_and_audit_log() {
        let cfg = sample_converted_config();
        let managed = extract_managed_srs_rule_sets(&cfg).unwrap();
        let geoip = &managed[0];
        let good = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);

        let mut logs = Vec::new();
        let verified = fetch_and_verify_with(
            geoip,
            None,
            |url| {
                if url.contains("gh-proxy.com") {
                    Ok(good.clone())
                } else {
                    Err("connection reset".into())
                }
            },
            |l| logs.push(l.to_string()),
        )
        .unwrap();
        assert_eq!(
            verified.verification,
            VerificationKind::SingleMirrorFormatOnly
        );
        assert!(logs.iter().any(|l| l.contains("single reachable mirror")));
    }

    #[test]
    fn prepare_localizes_rule_sets_reuses_cache_and_recovers_from_tampered_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = sample_converted_config();
        let good_ip = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);
        let good_site = make_valid_srs(2, &[0x02, 0x00, 0xff, 0x00]);

        let mut fetch_calls = 0usize;
        let localized = prepare_singbox_rule_sets_with(dir.path(), &cfg, 1_000, |url| {
            fetch_calls += 1;
            if url.ends_with("/geo/geoip/cn.srs") {
                Ok(good_ip.clone())
            } else {
                Ok(good_site.clone())
            }
        })
        .unwrap();
        assert!(fetch_calls >= 2);

        let doc: serde_json::Value = serde_json::from_str(&localized).unwrap();
        let defs = doc["route"]["rule_set"].as_array().unwrap();
        assert_eq!(defs.len(), 2);
        for def in defs {
            assert_eq!(def["type"], "local");
            assert_eq!(def["format"], "binary");
            assert!(def.get("url").is_none());
            assert!(def.get("download_detour").is_none());
            assert!(def.get("update_interval").is_none());
            let path = PathBuf::from(def["path"].as_str().unwrap());
            assert!(path.exists(), "localized srs must exist on disk");
        }

        // TTL 内再次准备：直接复用本地缓存，不发起任何网络请求
        let mut cached_calls = 0usize;
        prepare_singbox_rule_sets_with(dir.path(), &cfg, 1_000 + 3600, |_| {
            cached_calls += 1;
            Err("should not fetch".into())
        })
        .unwrap();
        assert_eq!(cached_calls, 0);

        // 本地缓存文件被篡改 → 拒绝复用并强制重新下载
        let ip_path = dir.path().join("rule-sets").join("geoip-cn.srs");
        std::fs::write(&ip_path, make_valid_srs(2, &[0x09, 0x00, 0xff, 0x00])).unwrap();
        let mut repair_calls = 0usize;
        prepare_singbox_rule_sets_with(dir.path(), &cfg, 1_000 + 3600, |url| {
            repair_calls += 1;
            if url.ends_with("/geo/geoip/cn.srs") {
                Ok(good_ip.clone())
            } else {
                Err("should not refetch intact geosite".into())
            }
        })
        .unwrap();
        assert!(repair_calls >= 1);
        assert_eq!(std::fs::read(&ip_path).unwrap(), good_ip);

        // 过期后全网离线 → 安全回退到已校验的旧本地缓存
        prepare_singbox_rule_sets_with(dir.path(), &cfg, 1_000 + SRS_CACHE_TTL_SECS + 10, |_| {
            Err("offline".into())
        })
        .unwrap();
    }

    #[test]
    fn checksums_manifest_enforces_pinned_sha256_on_prepare() {
        let dir = tempfile::tempdir().unwrap();
        let rule_sets_dir = dir.path().join("rule-sets");
        std::fs::create_dir_all(&rule_sets_dir).unwrap();
        let good_ip = make_valid_srs(2, &[0x01, 0x00, 0xff, 0x00]);
        let good_site = make_valid_srs(2, &[0x02, 0x00, 0xff, 0x00]);
        let manifest = serde_json::json!({
            "geo/geoip/cn.srs": sha256_hex_bytes(&good_ip),
            "geo/geosite/cn.srs": sha256_hex_bytes(&good_site),
        });
        std::fs::write(
            rule_sets_dir.join(PINNED_CHECKSUMS_FILE),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let cfg = sample_converted_config();
        let bad = make_valid_srs(2, &[0x07, 0x00, 0xff, 0x00]);
        // 全部返回不匹配内容时严格拒绝
        let err =
            prepare_singbox_rule_sets_with(dir.path(), &cfg, 100, |_| Ok(bad.clone())).unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");

        // 匹配清单时成功
        prepare_singbox_rule_sets_with(dir.path(), &cfg, 100, |url| {
            if url.ends_with("/geo/geoip/cn.srs") {
                Ok(good_ip.clone())
            } else {
                Ok(good_site.clone())
            }
        })
        .unwrap();
    }
}
