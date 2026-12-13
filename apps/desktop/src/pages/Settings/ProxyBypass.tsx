import { useEffect, useId, useMemo, useRef, useState } from "react";
import { Button } from "@/components/Button";
import { ControlRow } from "@/components/Controls";
import { useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import { ipc } from "@/services/ipc";
import {
  equalBypassLists,
  parseBypassDraft,
  validateBypassEntries,
  type BypassValidationIssue,
} from "./proxyBypassValidation";
import "./ProxyBypass.css";

const formatLines = (items: string[]) => items.join("\n");

export function ProxyBypass({
  entries,
  onSaved,
  onBusyChange,
}: {
  entries: string[];
  onSaved: () => Promise<void> | void;
  onBusyChange?: (busy: boolean) => void;
}) {
  const t = useT();
  const inputId = useId();
  const errorId = useId();
  const [draft, setDraft] = useState(() => formatLines(entries));
  const [saving, setSaving] = useState(false);
  const [validation, setValidation] = useState<BypassValidationIssue | null>(null);
  const busy = useRef(false);
  const mounted = useRef(true);
  const draftRef = useRef(draft);
  const lastSyncedRef = useRef(entries);

  draftRef.current = draft;

  const parsed = useMemo(() => parseBypassDraft(draft), [draft]);
  const dirty = !equalBypassLists(parsed, entries);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      onBusyChange?.(false);
    };
  }, [onBusyChange]);

  // Sync fresh backend state when there are no unsaved user edits relative to the last synced list.
  const entriesKey = formatLines(entries);
  useEffect(() => {
    const wasDirty = !equalBypassLists(
      parseBypassDraft(draftRef.current),
      lastSyncedRef.current,
    );
    lastSyncedRef.current = entries;
    if (!wasDirty) {
      setDraft(entriesKey);
      setValidation(null);
    }
  }, [entriesKey]);

  const commit = async (nextEntries: string[], clearing = false) => {
    if (busy.current) return;
    const issue = validateBypassEntries(nextEntries);
    if (issue) {
      setValidation(issue);
      return;
    }
    setValidation(null);
    busy.current = true;
    setSaving(true);
    onBusyChange?.(true);
    try {
      const saved = await ipc.setProxyBypass(nextEntries);
      if (mounted.current) {
        lastSyncedRef.current = saved;
        setDraft(formatLines(saved));
      }
      void notify.resolve("proxy-bypass");
      notify.success(clearing ? "settings.bypass.cleared" : "settings.bypass.saved", "proxy-bypass");
      if (mounted.current) {
        await onSaved();
      }
    } catch (error) {
      notify.error(error, "proxy-bypass", "settings.bypass.title");
    } finally {
      busy.current = false;
      onBusyChange?.(false);
      if (mounted.current) setSaving(false);
    }
  };

  const reset = () => {
    setDraft(formatLines(entries));
    setValidation(null);
  };

  return (
    <div className="cb-proxy-bypass">
      <ControlRow label={t("settings.bypass.title")} hint={t("settings.bypass.hint")} />
      <div className="cb-proxy-bypass-body">
        <textarea
          id={inputId}
          className="cb-input cb-proxy-bypass-input cb-selectable"
          rows={3}
          spellCheck={false}
          aria-label={t("settings.bypass.title")}
          aria-invalid={validation !== null || undefined}
          aria-describedby={validation ? errorId : undefined}
          placeholder={t("settings.bypass.placeholder")}
          value={draft}
          disabled={saving}
          onChange={(event) => {
            setDraft(event.target.value);
            if (validation) setValidation(null);
          }}
        />
        {validation && (
          <p id={errorId} className="cb-field-error" role="alert">
            {t(validation.key, validation.params)}
          </p>
        )}
        <div className="cb-proxy-bypass-foot">
          <span className="cb-proxy-bypass-meta">
            {t("settings.bypass.count", { n: parsed.length })}
          </span>
          <div className="cb-proxy-bypass-actions">
            {dirty && (
              <Button size="small" disabled={saving} onClick={reset}>
                {t("settings.bypass.reset")}
              </Button>
            )}
            {entries.length > 0 && (
              <Button
                size="small"
                disabled={saving}
                onClick={() => void commit([], true)}
              >
                {t("settings.bypass.clear")}
              </Button>
            )}
            <Button
              size="small"
              variant="primary"
              loading={saving}
              disabled={!dirty}
              onClick={() => void commit(parsed)}
            >
              {t("settings.bypass.save")}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
