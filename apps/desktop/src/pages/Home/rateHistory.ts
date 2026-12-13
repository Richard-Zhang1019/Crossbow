/** 折线图最多保留的采样点数（约两分钟，每秒一点）。 */
export const RATE_POINTS = 120;

export type RateSample = { up: number; down: number };

/**
 * 历史预填与实时帧合并。历史回包到达前可能已经收到了实时帧，不能让回包
 * 把它们覆盖掉（否则图表会先回退到旧数据、再重新长出来，#753）：
 * 实时帧接在历史后面，总长仍不超过 points。
 */
export function mergeRateHistory(
  history: RateSample[],
  live: RateSample[],
  points = RATE_POINTS,
): RateSample[] {
  if (points <= 0) return [];
  const room = Math.max(0, points - live.length);
  // slice(-0) 会取整个数组，room 为 0 时必须单独处理。
  const earlier = room === 0 ? [] : history.slice(-room);
  return [...earlier, ...live].slice(-points);
}
