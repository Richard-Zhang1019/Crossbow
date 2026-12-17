export type TerminalShell = "posix" | "fish" | "powershell" | "cmd";

export const TERMINAL_SHELLS: { id: TerminalShell; label: string }[] = [
  { id: "posix", label: "bash / zsh" },
  { id: "fish", label: "fish" },
  { id: "powershell", label: "PowerShell" },
  { id: "cmd", label: "CMD" },
];

const SHELL_STORAGE_KEY = "cb-terminal-shell";

const isShell = (value: string | null): value is TerminalShell =>
  value === "posix" || value === "fish" || value === "powershell" || value === "cmd";

export function defaultTerminalShell(
  userAgent = typeof navigator !== "undefined" ? navigator.userAgent : "",
): TerminalShell {
  return userAgent.includes("Windows") ? "powershell" : "posix";
}

export function readPreferredShell(
  userAgent = typeof navigator !== "undefined" ? navigator.userAgent : "",
): TerminalShell {
  try {
    const stored =
      typeof localStorage !== "undefined" ? localStorage.getItem(SHELL_STORAGE_KEY) : null;
    if (isShell(stored)) return stored;
  } catch {
    // 禁用存储时回退到系统默认 shell
  }
  return defaultTerminalShell(userAgent);
}

export function writePreferredShell(shell: TerminalShell) {
  try {
    if (typeof localStorage !== "undefined") {
      localStorage.setItem(SHELL_STORAGE_KEY, shell);
    }
  } catch {
    // 忽略受限环境写入失败
  }
}

export function formatTerminalProxyCommand(port: number, shell: TerminalShell): string {
  switch (shell) {
    case "posix":
      return `export https_proxy=http://127.0.0.1:${port} http_proxy=http://127.0.0.1:${port} all_proxy=socks5://127.0.0.1:${port}`;
    case "fish":
      return `set -gx https_proxy http://127.0.0.1:${port}; set -gx http_proxy http://127.0.0.1:${port}; set -gx all_proxy socks5://127.0.0.1:${port}`;
    case "powershell":
      return `$env:HTTPS_PROXY="http://127.0.0.1:${port}"; $env:HTTP_PROXY="http://127.0.0.1:${port}"; $env:ALL_PROXY="socks5://127.0.0.1:${port}"`;
    case "cmd":
      return `set https_proxy=http://127.0.0.1:${port} && set http_proxy=http://127.0.0.1:${port} && set all_proxy=socks5://127.0.0.1:${port}`;
  }
}
