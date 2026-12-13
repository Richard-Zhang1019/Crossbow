/** 把模板里的 `{name}` 占位替换成参数值；未给出的占位原样保留。 */
export function interpolate(
  template: string,
  params?: Record<string, string | number>,
): string {
  if (!params) return template;
  // Single-pass replacement avoids re-expanding `{other}` present inside an earlier param value.
  return template.replace(/\{([^{}]+)\}/g, (match, key: string) =>
    Object.hasOwn(params, key) ? String(params[key]) : match,
  );
}
