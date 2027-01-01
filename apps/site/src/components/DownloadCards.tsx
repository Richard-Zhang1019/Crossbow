import { useEffect, useState } from "react";
import { createI18n, type Lang } from "../i18n";
import { LATEST, LATEST_API, LINUX_KNOWN_LIMITATIONS_URL } from "../site-meta";
import {
  detectDesktopOs,
  fetchLatestRelease,
  mergeRelease,
  readReleaseCache,
  versionNewer,
  type ReleaseInfo,
} from "../lib/release.mjs";

export type { ReleaseInfo };

/** 下载卡片岛：静态首屏直接渲染构建期嵌入的版本号与安装包直链，
 *  挂载后探测桌面系统并按需做增量刷新；API 限流或失败时保留构建期数据。 */
export default function DownloadCards({
  lang,
  initial,
  linuxGuideHref,
}: {
  lang: Lang;
  initial: ReleaseInfo;
  linuxGuideHref?: string;
}) {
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
      setRelease((prev) => mergeRelease(prev, cached.info));
      baseline = cached.info.version;
    }
    if (
      cached?.fresh &&
      (!initial.version ||
        cached.info.version === initial.version ||
        versionNewer(cached.info.version, initial.version))
    ) {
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
      if (!dead && info) {
        setRelease((prev) => mergeRelease(prev, info));
      }
    };
    void run();
    return () => {
      dead = true;
      controller.abort();
    };
  }, [initial.version]);

  const stablePlatforms = [
    {
      key: "mac",
      name: "macOS",
      detail: i18n("card.1"),
      url: release.dmgUrl,
      label: i18n("card.2"),
      note: i18n("card.3"),
    },
    {
      key: "win",
      name: "Windows",
      detail: "x64 (Windows 10 / 11)",
      url: release.windowsUrl,
      label: i18n("card.4"),
      note: i18n("card.5"),
    },
  ];
  const linuxPlatform = {
    key: "linux",
    name: "Linux",
    detail: i18n("card.6"),
    url: release.linuxUrl,
    label: i18n("card.7"),
    note: i18n("card.8"),
  };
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
        {stablePlatforms.map((p) => (
          <article
            key={p.name}
            className={"download-platform" + (detected === p.name ? " recommended" : "")}
          >
            <div className="platform-badges">
              <span className="tier-badge tier-badge--stable">{i18n("tier.stable")}</span>
              {detected === p.name && <span className="platform-badge">{i18n("card.15")}</span>}
            </div>
            <span className="platform-detail">{p.detail}</span>
            <h3>Crossbow for {p.name}</h3>
            <p>{p.note}</p>
            <div className="platform-actions">
              <a
                className="primary-button"
                data-download-action={p.key}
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
      <section className="download-experimental" aria-labelledby="download-experimental-heading">
        <div className="download-experimental-head">
          <h2 id="download-experimental-heading">{i18n("card.experimentalHeading")}</h2>
          <p>{i18n("card.experimentalLead")}</p>
        </div>
        <article
          className={
            "download-platform download-platform--experimental" +
            (detected === linuxPlatform.name ? " recommended" : "")
          }
        >
          <div className="download-experimental-body">
            <div className="platform-badges">
              <span className="tier-badge tier-badge--experimental">
                {i18n("tier.experimental")}
              </span>
              {detected === linuxPlatform.name && (
                <span className="platform-badge">{i18n("card.15")}</span>
              )}
            </div>
            <span className="platform-detail">{linuxPlatform.detail}</span>
            <h3>Crossbow for {linuxPlatform.name}</h3>
            <p>{linuxPlatform.note}</p>
          </div>
          <div className="platform-actions">
            <a
              className="secondary-button"
              data-download-action={linuxPlatform.key}
              href={linuxPlatform.url ?? LATEST}
              target="_blank"
              rel="noopener noreferrer"
            >
              {linuxPlatform.label}
            </a>
            <div className="platform-links">
              <a
                className="text-link"
                href={LINUX_KNOWN_LIMITATIONS_URL}
                target="_blank"
                rel="noopener noreferrer"
              >
                {i18n("card.knownLimits")}
              </a>
              {linuxGuideHref && (
                <a className="text-link" href={linuxGuideHref}>
                  {i18n("card.linuxGuide")}
                </a>
              )}
            </div>
          </div>
        </article>
      </section>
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
