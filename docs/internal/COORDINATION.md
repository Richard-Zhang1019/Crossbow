# Agent 协作

临时认领/完成流水保存在 `git rev-parse --git-common-dir` 下的 `agent-coordination/`，不提交、不推送。长期记录用 Issue/PR。

使用脚本（在任意 worktree 根目录）：

```sh
python3 scripts/coordination.py status
python3 scripts/coordination.py claim --session <name> --issue N --file <path> --summary <text>
python3 scripts/coordination.py finish --session <name> --pr N --summary <text>
python3 scripts/coordination.py path
python3 scripts/coordination.py history --session <name>
```

- 文件范围按仓库根相对路径；目录覆盖子树；重叠文件/分支/worktree 会被拒绝。
- 完成操作必须来自原 worktree/分支；脚本不自动释放长期认领。
- 锁等待、损坏流水和并发语义由脚本实现；故障时先核实 owner 进程，不要手工释放他人认领。
- 旧 `coordination/` 流水已归档到 `docs/internal/coordination-history/`，只供追溯。
