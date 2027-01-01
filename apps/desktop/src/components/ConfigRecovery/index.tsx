import { useCallback, useEffect, useRef, useState } from "react";
import { useAsyncGuard } from "@/hooks/useAsyncGuard";
import { Button } from "@/components/Button";
import Modal from "@/components/Modal";
import { ipc, type ConfigSnapshot } from "@/services/ipc";
import { notify } from "@/notifications/service";
import { useT } from "@/i18n/i18n";
export default function ConfigRecovery({
  onClose,
  onRestored,
}: {
  onClose: () => void;
  onRestored: () => void;
}) {
  const t = useT();
  const { isAlive } = useAsyncGuard();
  const requestSeq = useRef(0);
  const [rows, setRows] = useState<ConfigSnapshot[]>([]),
    [phase, setPhase] = useState("loading"),
    [busyId, setBusyId] = useState<string | null>(null);
  const load = useCallback(async () => {
    const seq = ++requestSeq.current;
    setPhase("loading");
    try {
      const nextRows = await ipc.configSnapshots();
      if (isAlive() && requestSeq.current === seq) {
        setRows(nextRows);
        setPhase("ready");
        void notify.resolve("snapshot-list");
      }
    } catch (e) {
      if (isAlive() && requestSeq.current === seq) {
        setPhase("error");
        notify.error(e, "snapshot-list");
      }
    }
  }, [isAlive]);
  useEffect(() => {
    void load();
    return () => {
      requestSeq.current++;
    };
  }, [load]);
  // 条 5（Ref #369）：恢复可逆（恢复前自动保留当前版本），不再二次确认——
  // 点「恢复」直接执行，进度与结果经通知反馈。
  const restore = async (row: ConfigSnapshot) => {
    if (busyId) return;
    setBusyId(row.id);
    const r = await notify.run(
      `snapshot-restore-${row.id}`,
      "",
      () => ipc.restoreConfigSnapshot(row.id),
      undefined,
      { titleKey: "backup.title", successCode: "backup.done" },
    );
    // 成功/失败都要释放 busy：漏掉成功分支会让对话框首次恢复成功即卡死（#556）。
    if (isAlive()) {
      if (r.ok) {
        onRestored(); // 恢复触发内核重载，父级状态刷新
        void load(); // 恢复前会自动生成新快照，列表就地刷新
      }
      setBusyId(null);
    }
  };
  return (
    <Modal
      open
      footer={null}
      closeDisabled={busyId !== null}
      title={t("backup.title")}
      onCancel={onClose}
    >
      <p className="cb-control-note">{t("backup.impact")}</p>
      {phase === "loading" ? (
        <p role="status">{t("workflow.loading")}</p>
      ) : phase === "error" ? (
        <Button onClick={() => void load()}>{t("home.retryState")}</Button>
      ) : rows.length === 0 ? (
        <p>{t("backup.empty")}</p>
      ) : (
        <div className="cb-recovery-list">
          {rows.map((row) => (
            <section key={row.id}>
              <div>
                <h3>{new Date(row.at * 1000).toLocaleString()}</h3>
                <p>{t("backup.counts", { profiles: row.profiles, overrides: row.overrides })}</p>
                <p className="cb-selectable">{row.active ?? "—"}</p>
              </div>
              <Button
                size="small"
                loading={busyId === row.id}
                disabled={busyId !== null}
                onClick={() => void restore(row)}
              >
                {t("backup.restore")}
              </Button>
            </section>
          ))}
        </div>
      )}
    </Modal>
  );
}
