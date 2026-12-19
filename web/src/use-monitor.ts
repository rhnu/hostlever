import { useEffect, useState } from "react";
import { isUnauthorized } from "./api";

// Schedule from completion so a slow VPS never accumulates pending polls.
export function useMonitor<T>(
  load: (signal: AbortSignal) => Promise<T>,
  onUnauthorized: () => void,
  pollSeconds?: (value?: T) => number | undefined,
) {
  const [data, setData] = useState<T>();
  const [failed, setFailed] = useState(false);
  const [retryCount, setRetryCount] = useState(0);
  useEffect(() => {
    let controller: AbortController;
    let timer: number | undefined;
    async function refresh() {
      controller = new AbortController();
      const { signal } = controller;
      let result: T | undefined;
      try {
        result = await load(signal);
        if (signal.aborted) return;
        setData(result);
        setFailed(false);
      } catch (error) {
        if (signal.aborted) return;
        if (isUnauthorized(error)) return onUnauthorized();
        setFailed(true);
      }
      const delay = pollSeconds?.(result);
      if (delay !== undefined) timer = window.setTimeout(refresh, delay * 1000);
    }
    function stop() {
      controller?.abort();
      clearTimeout(timer);
    }
    function onVisibility() {
      stop();
      if (!document.hidden) void refresh();
    }
    if (pollSeconds) document.addEventListener("visibilitychange", onVisibility);
    if (!pollSeconds || !document.hidden) void refresh();
    return () => {
      stop();
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [load, onUnauthorized, pollSeconds, retryCount]);
  function retry() {
    setFailed(false);
    setRetryCount((count) => count + 1);
  }
  return { data, failed, retry };
}
