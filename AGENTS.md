# Crossbow Agent 规则

## 不可自动检查的边界

- 只在自有 worktree/分支工作；不直推 `main`、不 force-push、不修改其他会话的 worktree。
- 先建 issue，再在分支上运行 `python3 scripts/coordination.py claim` 登记范围；PR base 为 `main`，未经用户确认不合并；完成后运行 `finish`。
- 逐文件 `git add <path>`；提交信息用约定式格式并关联 issue（`Closes #NN` / `Refs #NN`）。
- PR 或发版流程触发后停止；不轮询 CI、不启动 watch。

## 工程约定

- 桌面是 React/TS + Tauri 2/Rust；后端测试用 `cargo test --lib --manifest-path apps/desktop/src-tauri/Cargo.toml`。
- UI 改动必须真实渲染检查：运行 `pnpm verify:desktop` 及相关的 `scripts/dev/verify-*.mjs`；设计稿与预览图不提交入库（#861）。
- 通知统一走现有 service；禁止新增私有 toast/flash；失败保留后端真实状态，详见 [通知约定](docs/NOTIFICATIONS.md)。
- 配置、内核、TUN 改动要验证成功、失败与回滚路径，详见 [质量交付](docs/QUALITY.md)。
- 发版与版本号修改只用仓库脚本，详见 [发版流程](docs/RELEASE.md)。
