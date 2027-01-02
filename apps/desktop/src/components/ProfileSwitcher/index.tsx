import { useRef, useState } from "react";
import PopoverPanel from "@/components/PopoverPanel";
import { Button, ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import { ipc } from "@/services/ipc";
import { useT } from "@/i18n/i18n";
import { notify } from "@/notifications/service";
import { useDesktopState } from "@/state/DesktopStateProvider";
import "./ProfileSwitcher.css";

export default function ProfileSwitcher({
  currentName,
  onManage,
}: {
  currentName: string;
  onManage: () => void;
}) {
  const t = useT();
  const {
    profiles,
    activeProfileId: active,
    profilesLoaded,
    profilesError,
    refreshProfiles,
  } = useDesktopState();
  const [busy, setBusy] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const flight = useRef(false);

  const load = async () => {
    setLoading(true);
    try {
      await refreshProfiles();
    } finally {
      setLoading(false);
    }
  };

  const choose = async (id: string, close: () => void) => {
    if (flight.current || id === active) return;
    flight.current = true;
    setBusy(id);
    const result = await notify.run(
      `profile-activate-${id}`,
      t("profiles.setActive"),
      () => ipc.setActiveProfile(id),
      undefined,
      { feedback: "error-only", titleKey: "profiles.setActive" },
    );
    if (result.ok) {
      await refreshProfiles();
      close();
    } else {
      await load();
    }
    flight.current = false;
    setBusy(null);
  };

  const selected = profiles.find((p) => p.id === active);
  const failed = Boolean(profilesError);
  const initialLoading = !profilesLoaded || (loading && profiles.length === 0);

  return (
    <PopoverPanel
      label={t("layout.quickProfiles")}
      onOpen={() => void load()}
      className="cb-profile-switcher"
      trigger={
        <Button
          context="toolbar"
          className="cb-source-pick"
          title={selected?.name || currentName || t("studio.sources")}
        >
          <span>{selected?.name || currentName || t("studio.sources")}</span>
          <Icon name="chevron" size={12} />
        </Button>
      }
    >
      {(close) => (
        <>
          <header>
            <b>{t("layout.quickProfiles")}</b>
            <span>{profiles.length}</span>
          </header>
          <div className="cb-profile-switch-list">
            {initialLoading ? (
              <p role="status">{t("workflow.loading")}</p>
            ) : failed ? (
              <Button onClick={() => void load()}>{t("home.retryState")}</Button>
            ) : profiles.length === 0 ? (
              <p>{t("profiles.empty")}</p>
            ) : (
              profiles.map((p) => (
                <ButtonBase
                  key={p.id}
                  className="cb-profile-switch-option"
                  aria-pressed={p.id === active}
                  disabled={!!busy || loading}
                  aria-busy={p.id === busy || undefined}
                  title={p.name}
                  onKeyDown={(e) => {
                    if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) return;
                    const list = e.currentTarget.closest(".cb-profile-switch-list");
                    if (!list) return;
                    const items = [
                      ...list.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"),
                    ];
                    if (!items.length) return;
                    const index = items.indexOf(e.currentTarget);
                    const next =
                      e.key === "Home"
                        ? 0
                        : e.key === "End"
                          ? items.length - 1
                          : e.key === "ArrowDown"
                            ? (index + 1) % items.length
                            : (index - 1 + items.length) % items.length;
                    e.preventDefault();
                    items[next]?.focus();
                  }}
                  onClick={() => void choose(p.id, close)}
                >
                  <Icon name="document" size={16} />
                  <span>
                    <b>{p.name}</b>
                    <small>{t(p.kind === "remote" ? "profiles.remote" : "profiles.local")}</small>
                  </span>
                  {p.id === busy ? "…" : p.id === active ? <Icon name="check" /> : null}
                </ButtonBase>
              ))
            )}
          </div>
          <footer>
            <Button
              onClick={() => {
                close();
                onManage();
              }}
            >
              {t("layout.manageProfiles")}
              <Icon name="arrow-right" size={13} />
            </Button>
          </footer>
        </>
      )}
    </PopoverPanel>
  );
}
