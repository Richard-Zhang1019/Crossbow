import { useEffect, useState } from "react";
import { createI18n, type Lang } from "../i18n";
import { LATEST, LATEST_API } from "../site-meta";
import {
  detectDesktopOs,
  fetchLatestRelease,
  readReleaseCache,
  versionNewer,
  type ReleaseInfo,
} from "../lib/release.mjs";

export type { ReleaseInfo };

/** 下载卡片岛：静态首屏不硬编码版本号（以 releases/latest 与 SHA256SUMS 兜底），
 *  挂载后在 useEffect 中探测桌面系统并优先使用 10 分钟本地缓存 / GitHub latest release。 */
export default function DownloadCards({ lang, initial }: { lang: Lang; initial: ReleaseInfo }) {
  const i18n = createI18n(lang);
  const [release, setRelease] = useState<ReleaseInfo>(initial);
  const [detected, setDetected] = useState<string | null>(null);

  useEffect(() => {
    const key = detectDesktopOs(navigator.userAgent, navigator.maxTouchPoints);
    setDetected(
      key === "mac" ? "macOS" : key === "win" ? "Windows" : key === "linux" ? "Linux" : null,
    );
  }, []);

  useEffect(() => {
    let dead = false;
    const controller = new AbortController();
    const cached = readReleaseCache();
    let baseline = initial.version;
    if (cached && (!baseline || versionNewer(cached.info.version, baseline))) {
      setRelease(cached.info);
      baseline = cached.info.version;
    }
    if (cached?.fresh) {
      return () => {
        dead = true;
        controller.abort();
      };
    }
    const run = async () => {
      const info = await fetchLatestRelease(LATEST_API, {
        timeoutMs: 8000,
        signal: controller.signal,
      });
      if (
        !dead &&
        info &&
        (!baseline || info.version === baseline || versionNewer(info.version, baseline))
      ) {
        setRelease(info);
      }
    };
    void run();
    return () => {
      dead = true;
      controller.abort();
    };
  }, [initial.version]);

  const platforms = [
    {
      name: "macOS",
      detail: i18n("card.1"),
      url: release.dmgUrl,
      label: i18n("card.2"),
      note: i18n("card.3"),
    },
    {
      name: "Windows",
      detail: "x64 (Windows 10 / 11)",
      url: release.windowsUrl,
      label: i18n("card.4"),
      note: i18n("card.5"),
    },
    {
      name: "Linux",
      detail: i18n("card.6"),
      url: release.linuxUrl,
      label: i18n("card.7"),
      note: i18n("card.8"),
    },
  ];
  const headline = release.version
    ? (release.date
        ? i18n("card.headlineWithDate").replace("{date}", release.date)
        : i18n("card.headlineVersionOnly")
      )
        .replace("{version}", release.version)
        .replace("{note}", i18n("card.9"))
    : i18n("card.9");

  return (
    <>
      <div className="section-heading" style={{ marginTop: 12 }}>
        <p style={{ margin: 0 }}>{headline}</p>
      </div>
      <div className="download-platforms">
        {platforms.map((p) => (
          <article
            key={p.name}
            className={"download-platform" + (detected === p.name ? " recommended" : "")}
          >
            <span className="platform-detail">{p.detail}</span>
            {detected === p.name && <span className="platform-badge">{i18n("card.15")}</span>}
            <h3>Crossbow for {p.name}</h3>
            <p>{p.note}</p>
            <div className="platform-actions">
              <a
                className="primary-button"
                href={p.url ?? LATEST}
                target="_blank"
                rel="noopener noreferrer"
              >
                {p.label}
              </a>
            </div>
          </article>
        ))}
      </div>
      <div className="download-links">
        <a href={LATEST} target="_blank" rel="noopener noreferrer">
          {i18n("card.16")}
        </a>
        {release.checksumsUrl && (
          <a href={release.checksumsUrl} target="_blank" rel="noopener noreferrer">
            SHA256SUMS ↗
          </a>
        )}
      </div>
    </>
  );
}
