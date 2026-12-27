export const CONN_DEFAULT_LIMIT = 1000;
export const CONN_LOAD_STEP = 1000;

export interface ConnectionWindowInput {
  total: number;
  matched: number;
  shown: number;
  limit: number;
  filtered: boolean;
}

export interface ConnectionWindowSummary {
  total: number;
  matched: number;
  shown: number;
  hasMore: boolean;
  remaining: number;
  nextStep: number;
  isExpanded: boolean;
  showBar: boolean;
}

export function summarizeConnectionWindow({
  total,
  matched,
  shown,
  limit,
  filtered,
}: ConnectionWindowInput): ConnectionWindowSummary {
  const safeTotal = Math.max(0, total);
  const safeMatched = Math.max(0, matched);
  const safeShown = Math.max(0, shown);
  const remaining = Math.max(0, safeMatched - safeShown);
  const hasMore = remaining > 0;
  const nextStep = Math.min(remaining, CONN_LOAD_STEP);
  const isExpanded = limit > CONN_DEFAULT_LIMIT && safeMatched > CONN_DEFAULT_LIMIT;
  return {
    total: safeTotal,
    matched: safeMatched,
    shown: safeShown,
    hasMore,
    remaining,
    nextStep,
    isExpanded,
    showBar: hasMore || isExpanded || (filtered && safeShown > CONN_DEFAULT_LIMIT),
  };
}
