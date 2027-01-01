import { useState } from "react";
import { Button, ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import PopoverPanel from "@/components/PopoverPanel";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import { useT } from "@/i18n/i18n";
import {
  formatTerminalProxyCommand,
  readPreferredShell,
  TERMINAL_SHELLS,
  writePreferredShell,
  type TerminalShell,
} from "@/lib/terminalProxy";

/** 一键复制当前混合端口的终端代理环境变量命令，并提供 Shell 格式选择菜单。 */
export function TerminalProxyCopy({ mixedPort }: { mixedPort: number | undefined }) {
  const t = useT();
  const [shell, setShell] = useState<TerminalShell>(() => readPreferredShell());
  const { copied: copiedTerminal, copy: copyTerminal } =
    useClipboardFeedback<string>("terminal-proxy-copy");

  return (
    <div className="cb-terminal-copy-group">
      <Button
        className="cb-terminal-copy-btn"
        disabled={mixedPort === undefined}
        title={mixedPort !== undefined ? formatTerminalProxyCommand(mixedPort, shell) : undefined}
        onClick={() => {
          if (mixedPort === undefined) return;
          void copyTerminal("cmd", () => formatTerminalProxyCommand(mixedPort, shell));
        }}
      >
        <Icon name={copiedTerminal === "cmd" ? "check" : "terminal"} />
        {t(copiedTerminal === "cmd" ? "home.terminalProxyCopied" : "home.copyTerminalProxy")}
      </Button>
      <PopoverPanel
        label={t("home.terminalShellMenu")}
        className="cb-terminal-shell-panel"
        trigger={
          <Button
            iconOnly
            className="cb-terminal-shell-trigger"
            disabled={mixedPort === undefined}
            title={t("home.terminalShellMenu")}
            aria-label={t("home.terminalShellMenu")}
          >
            <Icon name="chevron" size={12} />
          </Button>
        }
      >
        {(close) => (
          <div className="cb-terminal-shell-menu">
            <p className="cb-terminal-shell-hint">{t("home.terminalProxyHint")}</p>
            {TERMINAL_SHELLS.map((option) => {
              const cmd =
                mixedPort !== undefined ? formatTerminalProxyCommand(mixedPort, option.id) : "";
              return (
                <ButtonBase
                  key={option.id}
                  className={`cb-terminal-shell-item${shell === option.id ? " active" : ""}`}
                  onClick={() => {
                    setShell(option.id);
                    writePreferredShell(option.id);
                    if (mixedPort !== undefined) {
                      void copyTerminal("cmd", () =>
                        formatTerminalProxyCommand(mixedPort, option.id),
                      );
                    }
                    close();
                  }}
                >
                  <span className="cb-terminal-shell-head">
                    <b>{option.label}</b>
                    {shell === option.id && <Icon name="check" size={12} />}
                  </span>
                  {cmd && <code className="cb-terminal-shell-code">{cmd}</code>}
                </ButtonBase>
              );
            })}
          </div>
        )}
      </PopoverPanel>
    </div>
  );
}
