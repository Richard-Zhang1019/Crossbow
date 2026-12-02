import assert from "node:assert/strict";
import test from "node:test";
import {
  defaultTerminalShell,
  formatTerminalProxyCommand,
  TERMINAL_SHELLS,
} from "./terminalProxy.ts";

test("defaultTerminalShell picks powershell on Windows and posix elsewhere", () => {
  assert.equal(defaultTerminalShell("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"), "powershell");
  assert.equal(defaultTerminalShell("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"), "posix");
  assert.equal(defaultTerminalShell("Mozilla/5.0 (X11; Linux x86_64)"), "posix");
});

test("formatTerminalProxyCommand formats all supported shells consistently", () => {
  assert.equal(
    formatTerminalProxyCommand(7897, "posix"),
    "export https_proxy=http://127.0.0.1:7897 http_proxy=http://127.0.0.1:7897 all_proxy=socks5://127.0.0.1:7897",
  );
  assert.equal(
    formatTerminalProxyCommand(7898, "fish"),
    "set -gx https_proxy http://127.0.0.1:7898; set -gx http_proxy http://127.0.0.1:7898; set -gx all_proxy socks5://127.0.0.1:7898",
  );
  assert.equal(
    formatTerminalProxyCommand(7897, "powershell"),
    '$env:HTTPS_PROXY="http://127.0.0.1:7897"; $env:HTTP_PROXY="http://127.0.0.1:7897"; $env:ALL_PROXY="socks5://127.0.0.1:7897"',
  );
  assert.equal(
    formatTerminalProxyCommand(7897, "cmd"),
    "set https_proxy=http://127.0.0.1:7897 && set http_proxy=http://127.0.0.1:7897 && set all_proxy=socks5://127.0.0.1:7897",
  );
  assert.equal(TERMINAL_SHELLS.length, 4);
});
