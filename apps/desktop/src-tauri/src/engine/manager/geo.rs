//! GeoIP / GeoSite 数据库校验、镜像回退下载与占用重试安装。

use super::*;

/// GeoIP/GeoSite 数据源：镜像优先，直连 GitHub 兜底。
/// 镜像失效时调整此列表即可（均为数据文件，不参与代码构建）。
pub const GEO_FILES: &[(&str, bool, u64, &[&str])] = &[
    (
        "geoip.metadb",
        true,
        4_000_000, // 完整 metadb ~8-9MB；4MB 下限过滤弱网截断残片
        &[
            // 2026-10 在 CN 网络实测可用；jsDelivr 为 CDN 备源
            "https://gh-proxy.com/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geoip.metadb",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/geoip.metadb",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geoip.metadb",
        ],
    ),
    (
        "geosite.dat",
        false, // 尽力而为：仅当规则用到 GEOSITE 时内核才需要
        500_000,
        &[
            "https://gh-proxy.com/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geosite.dat",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@meta/geosite.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/geosite.dat",
        ],
    ),
];

/// 确保内核工作目录里有可用的 geo 数据文件；缺失/过小时逐镜像下载。
pub(super) fn ensure_geo_files(
    work_dir: &std::path::Path,
    binary_path: &std::path::Path,
    exclude: Option<u32>,
) -> Result<(), String> {
    let kill = || kill_geo_file_holders(binary_path, work_dir, exclude);
    ensure_geo_files_with(work_dir, GEO_FILES, |name: &str, dest: &std::path::Path| {
        download_to(name, dest, &kill)
    })
}

pub(super) fn ensure_geo_files_with(
    work_dir: &std::path::Path,
    files: &[(&str, bool, u64, &[&str])],
    download: impl Fn(&str, &std::path::Path) -> Result<(), String>,
) -> Result<(), String> {
    for (name, required, min_bytes, _) in files {
        let dest = work_dir.join(name);
        // 已存在的文件也要过健全性检查：弱网截断的残片（≥旧阈值但内容不完整）
        // 会让内核报「MMDB invalid」并进入自身下载死循环——实测踩坑（新用户首启）。
        if dest.exists() && geo_file_ok(name, &dest, *min_bytes) {
            continue;
        }
        match download(name, &dest) {
            Ok(()) => {}
            Err(e) if !required => {
                // 尽力而为的文件（geosite）：失败时清掉残留的坏文件——
                // 留着会让内核解析规则时直接失败；缺失时内核会自行下载。
                let _ = std::fs::remove_file(&dest);
                append_core_log(
                    work_dir,
                    &format!("{name} download failed (non-fatal): {e}"),
                );
            }
            Err(e) => {
                return Err(crate::trf!(
                    "{name}: {e}。若多次失败：可临时用手机热点完成首次下载，或从其他可用设备复制该文件到 runtime 目录",
                    "{name}: {e}. If downloads keep failing, temporarily use a mobile hotspot for the initial download or copy this file from another device into the runtime directory"
                ))
            }
        }
    }
    Ok(())
}

/// 下载/已存文件的健全性检查：大小下限；metadb 额外要求文件尾部存在
/// MMDB metadata 标志串（\xab\xcd\xef"MaxMind.com"）——弱网中断的截断残片
/// 会丢失尾部标志，这正是内核报「MMDB invalid」并进入自身下载死循环的
/// 形态（新用户首启实测踩坑）。
pub(super) fn geo_file_ok(name: &str, path: &std::path::Path, min_bytes: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.len() < min_bytes {
        return false;
    }
    if !name.ends_with("metadb") {
        return true; // geosite.dat：protobuf 容器，无可靠尾部标志，靠大小下限
    }
    const MARKER: &[u8] = b"\xab\xcd\xefMaxMind.com";
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    use std::io::{Read, Seek, SeekFrom};
    let start = meta.len().saturating_sub(64 * 1024);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut buf = Vec::with_capacity((meta.len() - start) as usize);
    if f.read_to_end(&mut buf).is_err() {
        return false;
    }
    buf.windows(MARKER.len()).any(|w| w == MARKER)
}

/// 依次尝试 GeoFiles 里该文件的镜像源；下载后做健全性检查（大小 + metadb 尾部标志）。
/// 把下载完成的 .part 安装到目标位。Windows 上目标被其他进程打开时
/// rename 报 ACCESS_DENIED（os error 5）——常见持有者：上次会话残留的
/// 内核进程（运行中的内核持有 geo 句柄）或杀毒软件实时扫描。识别到
/// 占用即清理残留内核并带退避重试；持续失败给出可操作的分类文案（#676）。
pub(super) fn install_geo_file(
    tmp: &std::path::Path,
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    install_geo_file_with(dest, kill_leftovers, &|| {
        std::fs::rename(tmp, dest).map_err(|e| (e, 700u64))
    })
}

/// 注入 rename 与退避时钟的安装内核：`rename_fn` 返回 (io::Error, 建议退避毫秒)。
pub(super) fn install_geo_file_with(
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
    rename: &dyn Fn() -> Result<(), (std::io::Error, u64)>,
) -> Result<(), String> {
    fn access_denied(e: &std::io::Error) -> bool {
        // Windows 的 ERROR_ACCESS_DENIED 也会映射成 PermissionDenied；
        // 数字 5 只在 Windows 有「拒绝访问」语义，Unix 的 errno 5 是 EIO，
        // 不能当作占用去清内核。
        e.kind() == std::io::ErrorKind::PermissionDenied
            || (cfg!(windows) && e.raw_os_error() == Some(5))
    }
    let attempts = 3;
    let mut last: Option<std::io::Error> = None;
    for attempt in 0..attempts {
        match rename() {
            Ok(()) => return Ok(()),
            Err((e, backoff_ms)) if access_denied(&e) => {
                let killed = kill_leftovers();
                append_core_log(
                    dest.parent().unwrap_or(std::path::Path::new(".")),
                    &format!(
                        "geo file occupied (attempt {}/{}): killed {} leftover core(s)",
                        attempt + 1,
                        attempts,
                        killed
                    ),
                );
                last = Some(e);
                if attempt + 1 < attempts {
                    // 杀软/句柄释放是瞬态的：给一个短退避窗口
                    std::thread::sleep(Duration::from_millis(backoff_ms.max(1)));
                }
            }
            Err((e, _)) => return Err(e.to_string()),
        }
    }
    let e = last
        .map(|err| err.to_string())
        .unwrap_or_else(|| "retry loop exhausted without an error".to_string());
    Err(crate::trf!(
        "文件被其他程序占用（可能有残留的内核进程或杀毒软件正在扫描）：{e}",
        "File is in use by another program (a leftover core process or antivirus scanner may hold it): {e}"
    ))
}

pub(super) fn download_to(
    name: &str,
    dest: &std::path::Path,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    let (urls, min_bytes) = GEO_FILES
        .iter()
        .find(|(n, _, _, _)| *n == name)
        .map(|(_, _, min, urls)| (*urls, *min))
        .ok_or_else(|| format!("unknown geo file {name}"))?;
    fetch_first_ok(name, urls, dest, min_bytes, kill_leftovers)
}

const GEO_DOWNLOAD_ALLOWED_HOSTS: &[&str] = &[
    "gh-proxy.com",
    "github.com",
    ".githubusercontent.com",
    ".jsdelivr.net",
];

/// 依次尝试镜像源下载；下载后做最小健全性检查（大小下限；metadb 另查文件头）。
pub(super) fn fetch_first_ok(
    name: &str,
    urls: &[&str],
    dest: &std::path::Path,
    min_bytes: u64,
    kill_leftovers: &dyn Fn() -> usize,
) -> Result<(), String> {
    fetch_first_ok_with_options(
        name,
        urls,
        dest,
        min_bytes,
        kill_leftovers,
        crossbow_core::safe_http::FetchOptions::tun_aware_https_allowlisted(
            GEO_DOWNLOAD_ALLOWED_HOSTS,
        ),
    )
}

pub(super) fn fetch_first_ok_with_options(
    name: &str,
    urls: &[&str],
    dest: &std::path::Path,
    min_bytes: u64,
    kill_leftovers: &dyn Fn() -> usize,
    opts: crossbow_core::safe_http::FetchOptions<'_>,
) -> Result<(), String> {
    let mut last_err = String::from("no source attempted");
    for url in urls {
        append_core_log(
            dest.parent().unwrap_or(std::path::Path::new(".")),
            &format!("Downloading {name} from {url}"),
        );
        match crossbow_core::safe_http::get_checked_with_options(
            url,
            Duration::from_secs(90),
            None,
            opts,
        ) {
            Ok(resp) => {
                let reader = resp.into_body().into_reader();
                let tmp = dest.with_extension("part");
                let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
                let copied = match write_download(reader, file, MAX_GEO_FILE_BYTES) {
                    Ok(copied) => copied,
                    Err(e) => {
                        last_err = format!("{url}: {e}");
                        let _ = std::fs::remove_file(&tmp);
                        continue;
                    }
                };
                if copied > MAX_GEO_FILE_BYTES {
                    last_err = format!("{url}: downloaded file is too large");
                    let _ = std::fs::remove_file(&tmp);
                    continue;
                }
                if !geo_file_ok(name, &tmp, min_bytes) {
                    last_err = format!("{url}: downloaded file failed sanity check");
                    let _ = std::fs::remove_file(&tmp);
                    continue;
                }
                install_geo_file(&tmp, dest, kill_leftovers)?;
                append_core_log(
                    dest.parent().unwrap_or(std::path::Path::new(".")),
                    &format!(
                        "Downloaded {name} ({} bytes)",
                        dest.metadata().map(|m| m.len()).unwrap_or(0)
                    ),
                );
                return Ok(());
            }
            Err(e) => {
                let msg = match e {
                    crossbow_core::safe_http::FetchError::Policy(msg) => msg,
                    crossbow_core::safe_http::FetchError::HttpStatus(code) => {
                        format!("HTTP {code}")
                    }
                    crossbow_core::safe_http::FetchError::Transport(kind) => format!("{kind:?}"),
                };
                last_err = format!("{url}: {msg}");
            }
        }
    }
    Err(crate::trf!(
        "所有源均失败：{last_err}",
        "All sources failed: {last_err}"
    ))
}

/// 单个 Geo 数据文件的大小上限：两份数据实际各约 5–10MB。镜像返回异常大的
/// 响应（跳转到错误页、CDN 文件损坏）时不能无限写盘。
pub(super) const MAX_GEO_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// 把响应体写进 `file`，返回已读取的字节数；超过 `max_bytes` 时停在
/// `max_bytes + 1`，由调用方判定超限。
///
/// 返回前缓冲已全部落盘、句柄已关闭并 fsync：之后的校验与安装读的是同一个
/// 完整文件，末尾写盘出错也会在这里返回，而不是被 `Drop` 静默吞掉。
///
/// 以前是 `io::copy` 之后直接校验。当前 stable 的 `io::copy` 恰好绕过
/// `BufWriter` 的缓冲，所以尾部没有丢；但这是标准库的内部行为，换个写法或
/// 工具链，尾部就还留在内存里——metadb 的尾部标志不在盘上会被判为损坏，
/// geosite.dat 只查大小，则会带着缺口被装进去。
pub(super) fn write_download(
    reader: impl std::io::Read,
    file: std::fs::File,
    max_bytes: u64,
) -> std::io::Result<u64> {
    use std::io::Write;
    let mut writer = std::io::BufWriter::new(file);
    // 多读一个字节即可判断超限，不依赖 Content-Length。
    let copied = std::io::copy(&mut reader.take(max_bytes + 1), &mut writer)?;
    writer.flush()?;
    writer
        .into_inner()
        .map_err(|error| error.into_error())?
        .sync_all()?;
    Ok(copied)
}
