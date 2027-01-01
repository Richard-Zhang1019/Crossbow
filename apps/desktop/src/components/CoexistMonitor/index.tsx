import { useEffect } from "react";
import { notify } from "@/notifications/service";
import { ipc } from "@/services/ipc";

/** 后台轮询共存与系统代理丢失检测；冲突状态变化时通过统一通知队列去重提示。 */
export function CoexistMonitor(): null {
  useEffect(() => {
    let active = true;
    let hadConflict = false;
    let hadSysproxyLost = false;
    let checkedSysproxyLost = false;
    let readReported = false;
    let checkedRead = false;
    const check = async () => {
      try {
        const findings = await ipc.coexistDetect();
        if (!active) return;
        // 通知降噪（用户反馈）：只在其他 TUN 实际接管默认路由时弹——
        // 常驻服务/闲置内核进程属正常状态（退出 Verge 后其服务仍在），
        // 每次启动都提示是狼来了
        const tunnel = findings.find((finding) => finding.kind === "tunnel");
        if (tunnel) {
          hadConflict = true;
          // 标题与提示语由文案码在展示时解析（#753），技术细节进 details。
          notify.publish({
            kind: "warning",
            code: "coexist.conflict",
            details: findings.map((finding) => finding.detail).join("\n"),
            source: "coexist",
            operationId: "coexist",
            duration: 0,
            actions: ["diagnostics"],
          });
        } else if (hadConflict) {
          hadConflict = false;
          void notify.publish({
            kind: "success",
            code: "coexist.resolved",
            source: "coexist",
            operationId: "coexist",
          });
        }
        // #547 决策（选项 1）：系统代理设置被外部清除时**不自动恢复**，
        // 改为状态翻转时引导用户手动重新开启（每轮去重，状态正确即静默）
        const sysproxyLost = findings.find((finding) => finding.kind === "sysproxy-lost");
        if (sysproxyLost) {
          if (!hadSysproxyLost) {
            notify.publish({
              kind: "warning",
              code: "coexist.sysproxyLost",
              description: sysproxyLost.detail,
              source: "coexist-sysproxy-lost",
              operationId: "coexist-sysproxy-lost",
              duration: 0,
              actions: ["diagnostics"],
            });
          }
          hadSysproxyLost = true;
        } else if (hadSysproxyLost || !checkedSysproxyLost) {
          hadSysproxyLost = false;
          void notify.resolve("coexist-sysproxy-lost");
        }
        checkedSysproxyLost = true;
        if (readReported || !checkedRead) {
          readReported = false;
          void notify.resolve("coexist-read");
        }
        checkedRead = true;
      } catch (error) {
        if (active) {
          readReported = true;
          notify.error(error, "coexist-read");
        }
      }
    };
    void check();
    const timer = window.setInterval(() => {
      if (!document.hidden) void check();
    }, 60_000);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, []);

  return null;
}
