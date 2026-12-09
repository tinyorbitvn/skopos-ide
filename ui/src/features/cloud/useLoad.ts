import { useCallback, useEffect, useRef, useState } from "react";
import { failureMessage } from "../../ipc/client";

export type Load<T> =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; value: T };

/**
 * Calls `fetch` when the component mounts, whenever `key` changes, and on `reload` (Retry).
 * A reply to an older call is dropped. `replace` sets the value without a call.
 */
export function useLoad<T>(fetch: () => Promise<T>, key: string) {
  const [load, setLoad] = useState<Load<T>>({ state: "loading" });
  const latest = useRef(fetch);
  latest.current = fetch;
  const seq = useRef(0);

  const reload = useCallback(() => {
    seq.current += 1;
    const mine = seq.current;
    setLoad({ state: "loading" });
    latest.current().then(
      (value) => {
        if (seq.current === mine) setLoad({ state: "ready", value });
      },
      (error: unknown) => {
        if (seq.current === mine) {
          setLoad({ state: "error", message: failureMessage(error) });
        }
      },
    );
  }, []);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new `key` loads again.
  useEffect(() => {
    reload();
    return () => {
      seq.current += 1;
    };
  }, [reload, key]);

  const replace = useCallback((value: T) => {
    seq.current += 1;
    setLoad({ state: "ready", value });
  }, []);

  return { load, reload, replace };
}
