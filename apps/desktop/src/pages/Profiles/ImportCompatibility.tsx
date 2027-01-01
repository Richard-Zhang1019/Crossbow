import { useEffect, useState } from "react";
import { Button } from "@/components/Button";
import { ipc, type ConfigDiagnostic, type ImportInspection } from "@/services/ipc";
import { notify } from "@/notifications/service";
import { useDesktopState } from "@/state/DesktopStateProvider";
import { type TKey, useT } from "@/i18n/i18n";
import "./ImportCompatibility.css";

function diagLabelKey(code: string): TKey {
  switch (code) {
    case "remote.stripped_system_key":
      return "importCaps.diag.remote_stripped_system_key";
    case "remote.stripped_inbound_key":
      return "importCaps.diag.remote_stripped_inbound_key";
    case "singbox.proxy_skipped":
      return "importCaps.diag.singbox_proxy_skipped";
    case "singbox.group_pruned":
      return "importCaps.diag.singbox_group_pruned";
    case "singbox.group_emptied":
      return "importCaps.diag.singbox_group_emptied";
    case "singbox.benign_field_ignored":
      return "importCaps.diag.singbox_benign_field_ignored";
    default:
      return "importCaps.title";
  }
}

function diagnosticRowKey(d: ConfigDiagnostic): string {
  return `${d.severity}:${d.code}:${d.subject}`;
}

export default function ImportCompatibility({
  content,
  onReady,
}: {
  content: string;
  onReady: (ready: boolean) => void;
}) {
  const t = useT();
  const { subscribeEngineChanged } = useDesktopState();
  const [report, setReport] = useState<ImportInspection | null>(null);
  const [revision, setRevision] = useState(0);
  const [failed, setFailed] = useState(false);
  const [version, setVersion] = useState("—");
  useEffect(
    () =>
      subscribeEngineChanged(() => {
        onReady(false);
        setRevision((n) => n + 1);
      }),
    [onReady, subscribeEngineChanged],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: revision intentionally retriggers inspection when engine changes
  useEffect(() => {
    let current = true;
    onReady(false);
    setReport(null);
    setFailed(false);
    // Read-only, local IPC. HTTP URLs are classified without fetching them.
    const timer = setTimeout(
      () =>
        void ipc.inspectProfileImport(content).then(
          (value) => {
            if (!current) return;
            setReport(value);
            onReady(
              value.status === "compatible" ||
                value.status === "compatible_with_warnings" ||
                value.status === "remote",
            );
            void notify.resolve("import-inspection");
          },
          (error) => {
            if (current) {
              setFailed(true);
              notify.error(error, "import-inspection");
            }
          },
        ),
      content.trim() ? 300 : 0,
    );
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [content, revision, onReady]);
  const reportEngine = report?.engine;
  useEffect(() => {
    if (!reportEngine) return;
    let current = true;
    setVersion("—");
    void ipc.coreBinaryInfoFor(reportEngine).then(
      (info) => {
        if (current) {
          setVersion(info.version || "—");
          void notify.resolve("import-engine-info");
        }
      },
      (error) => {
        if (current) notify.error(error, "import-engine-info");
      },
    );
    return () => {
      current = false;
    };
  }, [reportEngine]);
  return (
    <section
      className="cb-import-compatibility"
      aria-label={t("importCaps.title")}
      aria-busy={!report && !failed}
    >
      <div className="cb-import-compatibility-heading">
        <strong>{t("importCaps.title")}</strong>
        {report && (
          <span>
            {version === "—" ? (report.engine === "mihomo" ? "mihomo" : "sing-box") : version}
          </span>
        )}
      </div>
      <p role="status" className="cb-control-note">
        {t(
          failed
            ? "importCaps.failed"
            : !report
              ? "importCaps.checking"
              : `importCaps.${report.status}`,
          {
            count: report?.node_count ?? 0,
            skipped: report?.skipped_node_count ?? 0,
            kept: Math.max(0, (report?.node_count ?? 0) - (report?.skipped_node_count ?? 0)),
          },
        )}
      </p>
      {failed && (
        <Button size="small" onClick={() => setRevision((n) => n + 1)}>
          {t("importCaps.retry")}
        </Button>
      )}
      {report && (
        <>
          {report.diagnostics && report.diagnostics.length > 0 && (
            <details className="cb-import-diagnostics">
              <summary>
                {t("importCaps.diagnosticsSummary", { count: report.diagnostics.length })}
              </summary>
              <ul className="cb-import-diagnostics-list">
                {report.diagnostics.map((item) => (
                  <li key={diagnosticRowKey(item)} data-severity={item.severity}>
                    <span className="cb-import-diagnostic-label">{t(diagLabelKey(item.code))}</span>
                    <span className="cb-mono cb-import-diagnostic-subject">
                      {item.subject}
                      {item.count > 1 ? ` ×${item.count}` : ""}
                    </span>
                  </li>
                ))}
              </ul>
            </details>
          )}
          <details>
            <summary>{t("importCaps.matrix")}</summary>
            <table>
              <caption>{t("importCaps.baseline", { version: report.tested_version })}</caption>
              <thead>
                <tr>
                  <th>{t("importCaps.protocol")}</th>
                  <th>mihomo</th>
                  <th>sing-box</th>
                </tr>
              </thead>
              <tbody>
                {report.capabilities.map((row) => (
                  <tr key={row.protocol}>
                    <th scope="row">
                      {row.protocol === "hy2"
                        ? "Hy2"
                        : row.protocol === "tuic"
                          ? "TUIC"
                          : "REALITY / vision"}
                    </th>
                    <td>
                      {t(
                        `importCaps.${row.mihomo === "unsupported" ? "unsupportedTable" : row.mihomo}`,
                      )}
                    </td>
                    <td>
                      {t(
                        `importCaps.${row.singbox === "unsupported" ? "unsupportedTable" : row.singbox}`,
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            <p className="cb-control-note">{t("importCaps.limits")}</p>
          </details>
        </>
      )}
    </section>
  );
}
