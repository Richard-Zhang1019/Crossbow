import { useCallback, useLayoutEffect, useRef } from "react";

/** Always points at the latest value committed for the current render. */
export function useLatest<T>(value: T): Readonly<{ current: T }> {
  const ref = useRef(value);
  useLayoutEffect(() => {
    ref.current = value;
  }, [value]);
  return ref;
}

/** Tracks whether the owning component is currently mounted. */
export function useAsyncGuard() {
  const aliveRef = useRef(false);
  useLayoutEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);
  const isAlive = useCallback(() => aliveRef.current, []);
  return { aliveRef, isAlive };
}
