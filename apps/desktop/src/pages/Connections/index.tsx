import { IconAction } from "@/components/IconAction";
import { useClipboardFeedback } from "@/hooks/useClipboardFeedback";
import SegmentedControl from "@/components/SegmentedControl";
import {SearchField} from "@/components/Controls";
import Modal from "@/components/Modal";
import Select from "@/components/Select";
import { unsubscribe } from "@/lib/unlisten";
import { navigateTo, sortConnections, connectionDetails } from "@/lib/workflow";
import { ButtonBase, Button } from "@/components/Button";
import PopoverPanel from "@/components/PopoverPanel";
import NodeName from "@/components/NodeName";
import { nodeNameText } from "@/components/NodeName/nodeFlags";
import { notify } from "@/notifications/service";
import { useEffect, useMemo, useRef, useState } from "react";
import VirtualList from "@/components/VirtualList";
import { fmtBytes, fmtDuration } from "@/lib/format";
import { ipc, type ConnRow, type ConnSnapshot } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import "./Connections.css";

const ROW_H = 48;
// 末列「操作」：单轨放 ⋯ 触发下拉菜单（规则/断开收进菜单，行内不放两个
// 直露按钮）。grid 每子元素占一轨，轨道数必须与行内子元素数一致，
// 否则多出的子元素会落到隐式第二行掉出 48px 行高（#573/#588）。
const CONNECTION_COLUMNS =
  "minmax(190px,2fr) 100px minmax(160px,1.2fr) 120px 80px 80px 60px 44px";
const PROCESS_COLUMNS = "minmax(200px,1.6fr) 90px 100px 100px 90px";

/** 连接页：列表 / 按进程聚合双视图（内核 connections WS → Rust 节流聚合）。 */
export default function ConnectionsPage() {
  const t = useT();
  const [snapshot, setSnapshot] = useState<ConnSnapshot>({
    rows: [],
    upload_total: null,
    download_total: null,
    memory: null,
  });
  const [inspected, setInspected] = useState<ConnRow | null>(null);
  const [sort, setSort] = useState("default");
  const { copied, copy, clear: clearCopyFeedback } = useClipboardFeedback<string>("connection-copy");
  const [filter, setFilter] = useState("");
  const [paused, setPaused] = useState(false);
  const [view, setView] = useState<"list" | "apps">("list");
  const latest = useRef<ConnSnapshot>(snapshot);
  // 暂停是纯本地 UI 态：订阅回调经 ref 读取，避免把它挂进订阅 effect——
  // 那会让每次暂停/恢复整套拆除重建后端 connections 通道（churn，#565）。
  const pausedRef = useRef(paused);

  useEffect(() => {
    let active = true;
    const subscriber = `connections:${crypto.randomUUID()}`;
    // 先注册事件再启动流；迟到的 subscribe 完成后也必须释放本实例身份。
    const un = ipc.onConnections((s) => {
      if (!active) return;
      latest.current = s;
      if (!pausedRef.current) setSnapshot(s);
    });
    const subscribed = un.then(() => {
      if (active) return ipc.subscribeConnections(subscriber, true);
    }).catch(error => {
      if (active) notify.error(error, "connections-stream");
    });
    return () => {
      active = false;
      unsubscribe(un);
      void subscribed.then(() => ipc.unsubscribeConnections(subscriber)).catch(() => {});
    };
  }, []);

  const closeOne = async (id: string) => {
    try {
      await ipc.closeConnection(id);
      // 乐观移除，等待下个快照校正。暂停期间快照不更新，同步过滤
      // latest：恢复时 setSnapshot(latest) 不会把已断开的行闪回来；
      // 若断开实际未生效，内核后续帧会重新带上该行（#565）。
      const prune = (s: ConnSnapshot) => ({ ...s, rows: s.rows.filter((r) => r.id !== id) });
      setSnapshot(prune);
      latest.current = prune(latest.current);
    } catch (e) {
      notify.error(e, "connections-operation");
    }
  };

  const togglePause = () => {
    const next = !pausedRef.current;
    pausedRef.current = next;
    if (!next) setSnapshot(latest.current);
    setPaused(next);
  };

  const rows = useMemo(() => {
    const q = filter.trim().toLowerCase();
    const matching = !q ? snapshot.rows : snapshot.rows.filter((r) =>
      [r.host, r.rule, r.chains, r.process].some((f) =>
        f.toLowerCase().includes(q),
      ),
    );
    return sortConnections(matching, sort);
  }, [snapshot, filter, sort]);

  const apps = useMemo(() => aggregateByProcess(rows), [rows]);
  const selected = snapshot.rows.find(r => r.id === inspected?.id) ?? inspected;
  const copyDetails = (value: string, key = "all") => copy(key, () => value);

  return (
    <div className="cb-connections-page">
      <div className="cb-connection-toolbar">
        <SegmentedControl label={t("conn.title")} value={view} onChange={setView} options={[{value:"list",label:t("conn.viewList")},{value:"apps",label:t("conn.viewApps")}]} />
        <SearchField label={t("conn.filter")}
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder={t("conn.filter")}
          className="cb-connection-search"
        />
        <span className="cb-connections-meta">
          {`${snapshot.truncated ? t("conn.rowCountTruncated", {n: snapshot.truncated, shown: rows.length}) : t("conn.rowCount", {n: rows.length})} · ↑${fmtBytes(snapshot.upload_total)} ↓${fmtBytes(snapshot.download_total)} · ${t("conn.mem")} ${fmtBytes(snapshot.memory)}`}
        </span>
        <Select label={t("conn.sort")} value={sort} onChange={setSort} options={["default","down","up","age"].map(value=>({value,label:t(`conn.sort.${value}`)}))} />
        <Button aria-pressed={paused} onClick={togglePause}>
          {paused ? t("conn.paused") : t("conn.pause")}
        </Button>
      </div>

      <div className="cb-card cb-connection-table">
        {view === "list" ? (
          <VirtualList
            items={rows}
            rowHeight={ROW_H}
            minWidth={1010}
            header={
              <div
                className="cb-th cb-table-row"
                style={{ gridTemplateColumns: CONNECTION_COLUMNS }}
              >
                <span>{t("col.target")}</span>
                <span>{t("col.rule")}</span>
                <span>{t("col.chains")}</span>
                <span>{t("col.process")}</span>
                <span className="text-right">{t("col.up")}</span>
                <span className="text-right">{t("col.down")}</span>
                <span className="text-right">{t("col.elapsed")}</span>
                <span>{t("col.actions")}</span>
              </div>
            }
            empty={
              <Empty
                text={
                  snapshot.rows.length === 0
                    ? t("conn.empty")
                    : t("conn.noMatch")
                }
              />
            }
            render={(row: ConnRow) => (
              <Row key={row.id} row={row} onInspect={() => {clearCopyFeedback(); setInspected(row);}} onClose={() => closeOne(row.id)} onRule={(process) => navigateTo({ page: "profiles", control: "cb-process-rule", source: process })} />
            )}
          />
        ) : (
          <VirtualList
            items={apps}
            rowHeight={44}
            minWidth={650}
            header={
              <div
                className="cb-th cb-table-row"
                style={{ gridTemplateColumns: PROCESS_COLUMNS }}
              >
                <span>{t("col.process")}</span>
                <span className="text-right">{t("conn.connCount")}</span>
                <span className="text-right">{t("col.up")}</span>
                <span className="text-right">{t("col.down")}</span>
                <span className="text-right">{t("col.elapsed")}</span>
              </div>
            }
            empty={
              <Empty
                text={
                  snapshot.rows.length === 0
                    ? t("conn.empty")
                    : t("conn.noMatch")
                }
              />
            }
            render={(app: ProcessAgg) => (
              <AppRow
                key={app.process}
                agg={app}
                onInspect={() => {
                  setFilter(app.process);
                  setView("list");
                }}
              />
            )}
          />
        )}
      </div>
      {selected && <Modal width={520} open footer={<div className="actions">
        <Button onClick={()=>navigateTo({page:"profiles",control:"cb-user-rule",source:selected.host})}>{t("ur.fromConnection")}</Button>
        {selected.process && <Button onClick={()=>navigateTo({page:"profiles",control:"cb-process-rule",source:selected.process})}>{t("pr.fromConnection")}</Button>}
        <span role="status" style={{marginInlineStart:"auto"}}>{copied?t("workflow.copied"):""}</span><Button variant="primary" onClick={()=>void copyDetails(JSON.stringify({...connectionDetails(selected),upload:selected.up,download:selected.down,elapsed_ms:selected.elapsed_ms},null,2))}>{t("workflow.copyAll")}</Button></div>} title={t("conn.details")} onCancel={() => { clearCopyFeedback(); setInspected(null); }}>
        {!snapshot.rows.some(r=>r.id===selected.id) && <p className="cb-control-note">{t("conn.closedDetail")}</p>}
        <dl className="cb-connection-details">{Object.entries(connectionDetails(selected)).map(([key,value])=><div key={key} style={{gridTemplateColumns:"84px minmax(0,1fr)"}}><dt>{t(({Target:"col.target",Network:"workflow.network",Type:"workflow.type",Rule:"col.rule",Chain:"col.chains",Process:"col.process",ID:"workflow.id"} as Record<string,string>)[key])}</dt><dd className="cb-selectable">{value||"—"}<IconAction style={{marginInlineStart:"var(--cb-space-4)"}} icon="copy" success={copied===key} disabled={!value} onClick={()=>void copyDetails(value,key)} label={copied===key ? t("workflow.copied") : `${t("workflow.copy")} ${t(({Target:"col.target",Network:"workflow.network",Type:"workflow.type",Rule:"col.rule",Chain:"col.chains",Process:"col.process",ID:"workflow.id"} as Record<string,string>)[key])}`} /></dd></div>)}</dl>
        <p className="cb-control-note">{t("ur.priority")}</p>

      </Modal>}

    </div>
  );
}

function Empty({ text }: { text: string }) {
  return (
    <div
      className="flex items-center justify-center cb-legacy-text-xs"
      style={{ minHeight: 160, color: "var(--cb-text-dim)" }}
    >
      {text}
    </div>
  );
}

function Row({ row, onClose, onInspect, onRule }: { row: ConnRow; onClose: () => void; onInspect:()=>void; onRule: (process: string) => void }) {
  const t = useT();
  return (
    <div
      className="cb-table-row cb-selectable cb-mono cb-connection-row"
      role="button" tabIndex={0} aria-label={`${t("conn.details")} ${row.host}`}
      onClick={e=>{if(!(e.target as Element).closest("button")&&!window.getSelection()?.toString())onInspect();}}
      onKeyDown={e=>{if(e.target===e.currentTarget&&(e.key==="Enter"||e.key===" ")){e.preventDefault();onInspect();}}}
      style={{
        height: ROW_H,
        gridTemplateColumns: CONNECTION_COLUMNS,
        borderBottom: "1px solid var(--cb-line)",
        fontSize: "var(--cb-type-body)",
        color: "var(--cb-text-dim)",
      }}
    >
      <span
        className="truncate"
        title={row.host}
        style={{ color: "var(--cb-text)" }}
      >
        {row.network && (
          <span style={{ color: "var(--cb-faint)", marginRight: "var(--cb-space-6)" }}>
            {row.network.toUpperCase()}
          </span>
        )}
        {row.host}
      </span>
      <span className="truncate" title={row.rule}>
        {row.rule}
      </span>
      <span className="truncate" title={nodeNameText(row.chains)}>
        <span className="cb-conn-chain-pill" data-direct={row.chains === "DIRECT" || undefined}>
          <NodeName name={row.chains} />
        </span>
      </span>
      <span className="flex items-center gap-1.5 truncate">
        <ProcessAvatar name={row.process} size={14} />
        {row.process}
      </span>
      <span className="text-right">{fmtBytes(row.up)}</span>
      <span className="text-right">{fmtBytes(row.down)}</span>
      <span className="text-right">{fmtDuration(row.elapsed_ms)}</span>
      <PopoverPanel
        label={t("col.actions")}
        className="cb-row-menu-panel"
        trigger={
          <ButtonBase className="cb-row-actions-trigger" aria-label={t("col.actions")}>
            ⋯
          </ButtonBase>
        }
      >
        {(close) => (
          <div className="cb-row-menu">
            <ButtonBase
              className="cb-row-menu-item"
              onClick={() => {
                close();
                onRule(row.process);
              }}
            >
              {t("conn.rule")}
            </ButtonBase>
            <ButtonBase
              className="cb-row-menu-item cb-row-menu-item-danger"
              onClick={() => {
                close();
                onClose();
              }}
            >
              {t("conn.close")}
            </ButtonBase>
          </div>
        )}
      </PopoverPanel>
    </div>
  );
}

// ---------- 按进程聚合 ----------

interface ProcessAgg {
  process: string;
  count: number;
  up: number;
  down: number;
  maxElapsed: number | null;
}

function aggregateByProcess(rows: ConnRow[]): ProcessAgg[] {
  const map = new Map<string, ProcessAgg>();
  for (const r of rows) {
    const key = r.process || " ";
    const cur = map.get(key) ?? {
      process: key,
      count: 0,
      up: 0,
      down: 0,
      maxElapsed: null,
    };
    cur.count += 1;
    cur.up += r.up;
    cur.down += r.down;
    if (r.elapsed_ms !== null) cur.maxElapsed = Math.max(cur.maxElapsed ?? 0, r.elapsed_ms);
    map.set(key, cur);
  }
  return Array.from(map.values()).sort(
    (a, b) => b.down + b.up - (a.down + a.up),
  );
}

function AppRow({
  agg,
  onInspect,
}: {
  agg: ProcessAgg;
  onInspect: () => void;
}) {
  const t = useT();
  return (
    <ButtonBase
      onClick={onInspect}
      title={t("conn.inspectHint")}
      className="cb-table-row w-full text-left"
      style={{
        height: 44,
        gridTemplateColumns: PROCESS_COLUMNS,
        borderBottom: "1px solid var(--cb-line)",
      }}
    >
      <span className="flex items-center gap-2 truncate">
        <ProcessAvatar name={agg.process} size={22} />
        <span
          className="cb-selectable truncate text-[var(--cb-type-secondary)]"
          style={{ color: "var(--cb-text)" }}
        >
          {agg.process.trim() ? agg.process : t("conn.unknownProcess")}
        </span>
      </span>
      <span
        className="cb-mono text-right text-[var(--cb-type-compat-11_5)]"
        style={{ color: "var(--cb-text-dim)" }}
      >
        {agg.count}
      </span>
      <span className="cb-mono text-right text-[var(--cb-type-compat-11_5)]">
        {fmtBytes(agg.up)}
      </span>
      <span className="cb-mono text-right text-[var(--cb-type-compat-11_5)]">
        {fmtBytes(agg.down)}
      </span>
      <span
        className="cb-mono text-right text-[var(--cb-type-compat-11_5)]"
        style={{ color: "var(--cb-faint)" }}
      >
        {fmtDuration(agg.maxElapsed)}
      </span>
    </ButtonBase>
  );
}

// ---------- 进程图标（首字母圆形 badge，色板哈希） ----------

const AVATAR_COLORS: [string, string][] = [
  ["var(--cb-avatar-0-bg)", "var(--cb-avatar-0-fg)"],
  ["var(--cb-avatar-1-bg)", "var(--cb-avatar-1-fg)"],
  ["var(--cb-avatar-2-bg)", "var(--cb-avatar-2-fg)"],
  ["var(--cb-avatar-3-bg)", "var(--cb-avatar-3-fg)"],
  ["var(--cb-avatar-4-bg)", "var(--cb-avatar-4-fg)"],
  ["var(--cb-avatar-5-bg)", "var(--cb-avatar-5-fg)"],
];

export function ProcessAvatar({
  name,
  size = 14,
}: {
  name: string;
  size?: number;
}) {
  const trimmed = name.trim();
  const letter = (trimmed[0] ?? "?").toUpperCase();
  let hash = 0;
  for (let i = 0; i < trimmed.length; i++) {
    hash = (hash * 31 + trimmed.charCodeAt(i)) >>> 0;
  }
  const [bg, fg] = AVATAR_COLORS[hash % AVATAR_COLORS.length];
  return (
    <span
      className="grid flex-none place-items-center rounded-full font-[var(--cb-weight-semibold)]"
      style={{
        width: size,
        height: size,
        background: bg,
        color: fg,
        fontSize: `calc(${size}px * var(--cb-avatar-label-scale))`,
        lineHeight: "var(--cb-leading-1)",
      }}
    >
      {letter}
    </span>
  );
}
