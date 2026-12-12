/** 把模板里的 `{name}` 占位替换成参数值；未给出的占位原样保留。 */
export function interpolate(
  template: string,
  params?: Record<string, string | number>,
): string {
  if (!params) return template;
  let value = template;
  for (const [key, replacement] of Object.entries(params)) {
    // 用函数替换：字符串替换会把参数值里的 `$&`、`$1` 当成特殊模式展开，
    // 而 replace 只换第一个占位，同一参数出现两次时第二次会留在文案里。
    value = value.replaceAll(`{${key}}`, () => String(replacement));
  }
  return value;
}
