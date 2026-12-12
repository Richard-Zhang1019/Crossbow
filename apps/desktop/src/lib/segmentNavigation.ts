/**
 * 单选分段控件（radiogroup）的键盘落点。`current` 是当前值在可选项里的序号，
 * 值尚未初始化或不在可选项里时为 -1：此时键盘焦点停在第一项上，所以按「停在第 0 项」
 * 起算——向左/上到最后一项，向右/下到第二项。不能直接拿 -1 取模：三条以上时
 * 向左会落到倒数第二项，与环绕顺序不符（#753）。
 */
export function nextSegmentIndex(current: number, length: number, key: string): number {
  if (length <= 0) return -1;
  if (key === "Home") return 0;
  if (key === "End") return length - 1;
  const step = key === "ArrowLeft" || key === "ArrowUp" ? -1 : 1;
  return (Math.max(0, current) + step + length) % length;
}
