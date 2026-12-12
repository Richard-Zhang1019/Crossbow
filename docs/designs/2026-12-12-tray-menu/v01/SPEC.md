# 托盘菜单重设计：去掉灰色总览行，状态归各自那一行

- **日期**：2026-12-12
- **关联**：#789
- **状态**：已确认方案 A 并实现（2026-12-12）；本地检查通过，原生环境、CI、Linux 冒烟待验。决定：端口不进一级菜单；退出行保持简洁；Windows 托盘的 TUN 开关不在本次范围。
- **基线**：`7afa97c`（托盘菜单的构造自 `v0.15.7` 起没有变化）
- **正式实现位置**：
  - `apps/desktop/src-tauri/src/tray/wiring.rs`（`build_menu_entries`：行结构的纯函数；`tray_menu_spec`：从应用状态取快照）
  - `apps/desktop/src-tauri/src/tray/speed.rs`（`build_native_menu`：变体项按 ⌥ alternate 构造）
  - `apps/desktop/src-tauri/src/tray/menu.rs`（行模型增加 `Alternate`；`clip_columns`；Windows / Linux 上变体项退化为独立一行）
  - `apps/desktop/src-tauri/src/update_check.rs`（更新提示那一行的文案）
  - `apps/desktop/src-tauri/src/lifecycle/exit_flow.rs`（退出后的系统通知摘要与新的说法对齐）
  - `scripts/linux/smoke_daily.py`、`docs/WIREFRAMES.md`（跟随「打开 Crossbow」这个新文案）

## 1. 为什么有一行是灰的

实机第 2 行「规则 · 系统代理 :7898」不是功能，是 11-28 的提交 `7076a50` 加的「总览行」，用来在同一行显示分流模式和接管通道。它被做成一个禁用的菜单项：

```rust
entries.push(Entry::action("tray-status", format!("{} · {}", mode_text, takeover_text), false));
```

macOS 的约定里灰色表示「此命令当前不可用」，所以会被读成一个坏掉的功能。

截图里只有这一行是灰的：逐行量文字亮度，「规则 · 系统代理 :7898」是 180，其余各行在 21–37 之间；「配置」是正常的（本机配置库里有 4 份配置）。

## 2. 当前菜单的问题

| # | 问题 | 位置（`tray_menu_entries`） |
| --- | --- | --- |
| 1 | 禁用项当标签用，看起来像坏掉的功能 | `tray-status` |
| 2 | 端口在前两行各出现一次，「规则」在第 2 行和「模式：规则」各一次；前 5 行只有 2 个事实 | `toggle-proxy`、`tray-status`、`mode_menu` |
| 3 | 「已开启 / 已关闭」读起来是只读状态，实际点一下就切换；没有勾选标记 | `toggle-proxy`、`toggle-tun` |
| 4 | `已开启 :7898` 冒号前有空格后面没有；同菜单又用全角「：」；还用了中间点 | 同上、`tray-status` |
| 5 | 12 行 4 条分隔线；两个开关被拆开，三个子菜单连在一起 | 整体 |
| 6 | 「配置」不带当前配置名；没有配置时是空子菜单 | `profile_menu` |
| 7 | 两个「退出」并列：括号写死；「轻量退出」「内核」是内部说法；误点后托盘图标消失但代理还在跑 | `quit`、`quit-light` |
| 8 | Windows / Linux 没有 TUN 开关和节点子菜单；不支持的平台上多一行灰色「系统代理：当前平台暂不支持」 | `tun_item` 只在 macOS 压入 |

## 3. 三套方案

| | 方案 A · 原生惯例（推荐） | 方案 B · 总览标题 | 方案 C · 延续修正 |
| --- | --- | --- | --- |
| 总览行 | 删除；状态由两个勾选和「模式：规则」承担 | 改用系统原生分区标题（`NSMenuItem sectionHeaderWithTitle:`，macOS 14 起） | 删除 |
| 开关 | 勾选标记 + 固定名词 | 勾选标记 + 固定名词 | 保留「已开启 / 已关闭」写法，修排版 |
| 端口 | 不进一级菜单 | 不进一级菜单 | 留在第一行「（:7898）」 |
| 子菜单标题 | 带当前值，「配置」也带 | 不带（值都在总览里） | 带当前值，「配置」也带 |
| 退出 | 一行；按住 ⌥ 变为「保留代理运行」 | 同 A | 两行，同一动词，只靠括号区分 |
| 自绘行 | 无 | 无（系统原生标题） | 无 |
| 代价 | 「一行看清全部状态」变成看前三行 | 多占一行；总览里的「系统代理」与开关行重复 | 开关仍然看不出能点 |

推荐 A 的理由：每一行只有三种身份（开关、带当前值的选择、命令），没有第四种；每个事实只出现一次；全部是系统原生行。原总览行想要的「分流模式 · 接管通道」，在 A 里由第 1 行的勾选和第 3 行的「模式：规则」直接给出，仍然不用展开任何子菜单。

## 4. 推荐方案 A 的关键规格

### 行结构

1. **接管**：`系统代理`、`TUN 模式`（勾选 = 开启）
2. 分隔线
3. **选择**：`模式：<规则 | 全局 | 直连>`、`节点：<当前节点>`、`配置：<当前配置名>`
4. 分隔线
5. **操作**：`发现新版本 vX`（仅在有更新时）、`复制终端代理命令`、`打开 Crossbow`
6. 分隔线
7. `退出 Crossbow`；按住 ⌥ 时这一行变为 `退出 Crossbow（保留代理运行）`

### 状态规则

- **系统代理**：勾 = 系统代理已由 Crossbow 设置。内核未运行时勾选状态不变（内核持续死亡时现有看门狗会自动关掉系统代理并发通知，菜单不重复提示）。
- **TUN 模式**：勾 = TUN 已开启。TUN 开启而内核未运行时标题为 `TUN 模式（内核未运行）`，与主窗口的「TUN 已开启 · 内核未运行」同义。
- **节点**：没有节点可列时整行不出现（与现状一致）。
- **配置**：没有配置时整行不出现，不再是空子菜单。
- **系统代理不支持的平台**：不出现「系统代理」行，不再是灰色占位。
- **端口**：不进一级菜单。复制出的终端命令里带端口，主窗口的连接路径里有完整地址。

### 退出

- 默认 `退出 Crossbow`：即现在的「退出（还原系统代理）」，停止内核、还原系统代理、关闭 TUN。
- ⌥ 变体 `退出 Crossbow（保留代理运行）`：即现在的「轻量退出」（#572），用 `NSMenuItem` 的 alternate（`isAlternate` + `keyEquivalentModifierMask = option`）实现，与默认项同动作、同快捷键。
- Windows / Linux 没有这种惯例：保留两行，`退出 Crossbow` 与 `退出 Crossbow（保留代理运行）`。

### 文案

| 现状 | 方案 A · 中文 | 方案 A · English |
| --- | --- | --- |
| 系统代理：已开启 :7898 | 系统代理（勾选 = 开启） | System Proxy |
| 规则 · 系统代理 :7898 | （删除） | （删除） |
| TUN 模式：已关闭 | TUN 模式（勾选 = 开启） | TUN Mode |
| TUN 已开启 · 内核未运行 | TUN 模式（内核未运行） | TUN Mode (Core Stopped) |
| 模式：规则 | 不变 | Mode: Rule |
| 节点选择：… | 节点：… | Node: … |
| 配置 | 配置：当前配置名 | Profile: <name> |
| 发现新版本 · 点击前往更新 vX | 发现新版本 vX | New Version vX |
| 复制终端代理命令 | 不变 | Copy Terminal Proxy Command |
| 打开主窗口 | 打开 Crossbow | Open Crossbow |
| 退出（还原系统代理） | 退出 Crossbow | Quit Crossbow |
| 轻量退出（保留内核与代理） | 按住 ⌥：退出 Crossbow（保留代理运行） | ⌥: Quit Crossbow (Keep Proxy Running) |

英文按 macOS 菜单惯例用标题式大小写。「退出 Crossbow」与应用菜单栏的退出项同名。

### 不变的部分

子菜单内容（模式、节点、配置），以及节点子菜单的自绘行与测速徽标。

## 5. 预览

均为矢量重绘（系统字体；行高、留白、边距按实机截图校准），最终观感以实现后的真实菜单为准。

| 内容 | 文件 |
| --- | --- |
| 对比 PDF（现状与问题 / 三套方案 / 方案 A 的状态 / 文案对照） | [previews/compare.pdf](previews/compare.pdf) |
| 现状与问题 | [previews/p1-before-problems.png](previews/p1-before-problems.png) |
| 三套方案 | [previews/p2-options.png](previews/p2-options.png) |
| 方案 A 的八种状态 | [previews/p3-option-a-states.png](previews/p3-option-a-states.png) |
| 文案对照 | [previews/p4-copy.png](previews/p4-copy.png) |
| 现状（带标注 / 不带标注） | [previews/before-annotated.png](previews/before-annotated.png) · [previews/before-replica.png](previews/before-replica.png) |
| 方案 A | [previews/option-a-native.png](previews/option-a-native.png) |
| 方案 B | [previews/option-b-header.png](previews/option-b-header.png) |
| 方案 C | [previews/option-c-minimal.png](previews/option-c-minimal.png) |
| 方案 A：系统代理与 TUN 都开 | [previews/option-a-both-on.png](previews/option-a-both-on.png) |
| 方案 A：TUN 开启但内核未运行 | [previews/option-a-tun-core-stopped.png](previews/option-a-tun-core-stopped.png) |
| 方案 A：按住 ⌥ | [previews/option-a-alt-quit.png](previews/option-a-alt-quit.png) |
| 方案 A：有新版本 | [previews/option-a-update.png](previews/option-a-update.png) |
| 方案 A：深色 / English | [previews/option-a-dark.png](previews/option-a-dark.png) · [previews/option-a-en.png](previews/option-a-en.png) |
| 方案 A 的可选项：地址跟在系统代理后面 | [previews/option-a-address-optional.png](previews/option-a-address-optional.png) |

## 6. 决定记录（2026-12-12，用户确认方案 A）

1. **端口**：不留在一级菜单。「地址跟在系统代理后面」需要自绘行，不做。
2. **退出行**：始终是「退出 Crossbow」，不随状态附注。
3. **「保留代理运行」藏进 ⌥ 之后不易发现**：本次不在主窗口另加入口；用户反馈找不到时再议。
4. **Windows 端的 TUN 开关**：不在本次范围。
5. **实现时的补充**（设计稿未画到）：
   - 「配置」行的配置名来自订阅方，可能很长；一级菜单超过 22 个显示列时截断加省略号，子菜单里仍是完整名称。「节点」行沿用现状，不截断。
   - 退出后的系统通知摘要从「Crossbow 已轻量退出」改为「Crossbow 已退出（保留代理运行）」，与托盘里的说法一致。
   - Linux 每日冒烟脚本与线框图文档跟随「打开 Crossbow」这个新文案。

## 7. 实现与验证记录（2026-12-12）

### 实现

- 行结构收成一个纯函数 `build_menu_entries(spec, nodes)`：输入是状态快照 `TrayMenuSpec`，输出是行列表，不依赖应用，可以直接测。`tray_menu_spec` 只负责从 `AppState` 取快照，各把锁都是单独持有、用完即放。
- 「保留代理运行」是行模型里新的一种行 `Entry::Alternate`：macOS 上与上一行同动作、同快捷键，只差 ⌥ 修饰键；其他平台退化为独立的一行。
- 各行的 `id` 没有变，`handle_menu` 里的处理原样保留。

### 本地检查（通过）

```sh
cargo fmt --manifest-path apps/desktop/src-tauri/Cargo.toml -- --check
cargo clippy --all-targets --manifest-path apps/desktop/src-tauri/Cargo.toml -- -D warnings
cargo test --lib --manifest-path apps/desktop/src-tauri/Cargo.toml
python3 scripts/ci/check_unwraps.py
```

- `cargo test --lib`：486 通过、0 失败、8 忽略。本次新增 10 项，覆盖的是这些场景：四种身份行的顺序与标题、任何状态下没有禁用行、TUN 的三种状态、不适用的行整行不出现（不支持系统代理的平台、没有 TUN 开关的平台、没有配置、没有节点）、模式子菜单只勾当前项、更新行只在有新版本时出现并排在操作组最前、英文用半角冒号和标题式大小写、长配置名只在一级行截断、行结构经 JSON 往返不变。
- 非 macOS 的菜单构造在本机编译不到：临时放开它的编译条件做了一次类型检查，通过后恢复。
- 截断测试报过 3 项失败：显示宽度函数下沉时误写成布尔转整数（汉字记 1 列、西文记 0 列）。修正后通过；这个函数 macOS 节点子菜单也在用。

### 待验

- **macOS 原生**：没有运行新构建（本机正式版正在接管流量，不并行运行开发构建）。需要在安装新构建后逐状态核对：系统代理单开、双开、TUN 开启但内核未运行、没有配置、有新版本、中英文、浅色深色，并确认点击各行的行为与改动前一致。
- **按住 ⌥ 的变体**：依据的是 AppKit 的 alternate 机制（同动作、同快捷键、只差修饰键），还没有在真实菜单里看到效果。
- **Windows / Linux**：构建走 GitHub Actions；Linux 每日冒烟已同步新文案但没有运行；两个平台的托盘实机待验。
