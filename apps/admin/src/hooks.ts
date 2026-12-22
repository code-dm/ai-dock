import { App } from "antd";
import { useCallback, useEffect, useRef, useState } from "react";

const text = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** 加载数据；`key` 变化时重新加载。只采用最后一次请求的结果。 */
export function useLoad<T>(load: () => Promise<T>, key = "") {
  const [data, setData] = useState<T>();
  const [error, setError] = useState<string>();
  const [loading, setLoading] = useState(true);
  const latest = useRef(load);
  latest.current = load;
  const seq = useRef(0);

  const reload = useCallback(async () => {
    const id = ++seq.current;
    setLoading(true);
    try {
      const value = await latest.current();
      if (id !== seq.current) return;
      setData(value);
      setError(undefined);
    } catch (e) {
      if (id === seq.current) setError(text(e));
    } finally {
      if (id === seq.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    void reload();
    return () => {
      seq.current++;
    };
  }, [reload, key]);

  return { data, setData, error, loading, reload };
}

/** 执行一个操作：成功或失败都提示。返回是否成功。 */
export function useAction() {
  const { message } = App.useApp();
  const [busy, setBusy] = useState(false);
  const run = async (action: () => Promise<unknown>, success: string): Promise<boolean> => {
    setBusy(true);
    try {
      await action();
      message.success(success);
      return true;
    } catch (e) {
      message.error(text(e));
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { busy, run };
}
