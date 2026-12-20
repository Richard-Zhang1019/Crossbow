export function SettingsGroup({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    // 不能加 overflow-hidden：会把组内 Select 的绝对定位弹层在卡片边界裁掉
    <section className="cb-settings-group">
      <h2 className="cb-settings-group-title">{title}</h2>
      <div className="cb-rows">{children}</div>
    </section>
  );
}
