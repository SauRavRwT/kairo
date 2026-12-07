import { useCallback, useEffect, useRef } from "react";

export function useWheelSteps(threshold = 80, idleResetMs = 220) {
  const accumulatedDelta = useRef(0);
  const resetTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);

  const getSteps = useCallback((delta: number, deltaMode: number) => {
    if (!Number.isFinite(delta) || delta === 0) return 0;

    if (deltaMode !== 0 || Math.abs(delta) >= threshold) {
      accumulatedDelta.current = 0;
      if (resetTimeout.current) clearTimeout(resetTimeout.current);
      resetTimeout.current = null;
      return Math.sign(delta);
    }

    accumulatedDelta.current += delta;
    if (resetTimeout.current) clearTimeout(resetTimeout.current);
    resetTimeout.current = setTimeout(() => {
      accumulatedDelta.current = 0;
      resetTimeout.current = null;
    }, idleResetMs);

    if (Math.abs(accumulatedDelta.current) < threshold) return 0;

    const direction = Math.sign(accumulatedDelta.current);
    accumulatedDelta.current -= direction * threshold;
    return direction;
  }, [idleResetMs, threshold]);

  useEffect(() => () => {
    if (resetTimeout.current) clearTimeout(resetTimeout.current);
  }, []);

  return getSteps;
}
