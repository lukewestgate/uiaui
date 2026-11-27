import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type WatchEvent, type WatchUpdate, type WatchValues } from "./model";

type Selection = { session: number; id: number };
type RunningWatch = Selection & { request: number };
type Details = Selection & { values?: WatchValues; updates: WatchUpdate[]; loading: boolean; error: string };
const sameElement = (a: Selection | null, b: Selection | null) => a?.session === b?.session && a?.id === b?.id;

export function useLiveDetails(session: number | undefined, id: number | null, enabled: boolean,
  reportState: (id: number, available?: boolean, visible?: boolean) => void, report: (error: unknown) => void) {
  const [details, setDetails] = useState<Details | null>(null);
  const [revision, refresh] = useState(0);
  const desired = useRef<Selection | null>(null);
  const active = useRef<RunningWatch | null>(null);
  const completed = useRef<Selection | null>(null);
  const processing = useRef(false);
  const serial = useRef(0);
  const currentSession = useRef(session);
  currentSession.current = session;

  const sync = useCallback(async () => {
    if (processing.current) return;
    processing.current = true;
    try {
      for (;;) {
        const target = desired.current;
        const running = active.current;
        if (running && !sameElement(running, target)) {
          active.current = null;
          if (running.session === currentSession.current) {
            try { await api.act(running.session, { kind: "unwatch", id: running.id }); }
            catch (error) { if (currentSession.current === running.session && desired.current) report(error); }
          }
          continue;
        }
        if (!target || target === completed.current) return;
        completed.current = target;
        try {
          const reply = await api.act(target.session, { kind: "watch", id: target.id, fields: [], interval: 400 });
          if (currentSession.current !== target.session) continue;
          if (reply.result?.kind !== "watching") throw new Error("Live properties could not be read.");
          active.current = { ...target, request: reply.request };
          if (desired.current !== target) continue;
          const { available, values } = reply.result.data;
          const visible = values.Visible ?? (values.IsOffscreen === undefined ? undefined : String(values.IsOffscreen === "false"));
          reportState(target.id, available, visible === undefined ? undefined : visible === "true");
          const at = Date.now(), change = ++serial.current;
          setDetails(previous => {
            if (!sameElement(previous, target) || !previous) return previous;
            if (!available) return { ...previous, loading: false };
            const fields = new Map(previous.values);
            for (const [name, value] of Object.entries(values)) {
              const key = name.toLowerCase();
              const old = fields.get(key);
              if (!old || old.value !== value) fields.set(key, { name, value, ...(old && { previous: old.value, change, at }) });
            }
            for (const [key, old] of previous.values ?? []) {
              if (old.name !== "Availability" && !Object.hasOwn(values, old.name) && old.value !== null) {
                fields.set(key, { ...old, value: null, previous: old.value, change, at });
              }
            }
            return { ...previous, values: fields, loading: false };
          });
        } catch (error) {
          if (desired.current !== target) continue;
          reportState(target.id, false);
          setDetails(previous => sameElement(previous, target) && previous ? { ...previous, loading: false, error: String(error) } : previous);
        }
      }
    } finally { processing.current = false; }
  }, [reportState, report]);

  useEffect(() => {
    const target = enabled && session !== undefined && id !== null ? { session, id } : null;
    desired.current = target;
    if (target) setDetails(previous => sameElement(previous, target) && previous
      ? { ...previous, error: "", loading: true }
      : { ...target, loading: true, error: "", updates: [] });
    void sync();
  }, [enabled, id, revision, session, sync]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    let mounted = true;
    void listen<WatchEvent>("watch-change", event => {
      const { session: owner, update, watcher } = event.payload;
      const target = desired.current;
      if (!target || owner !== target.session || update.element !== target.id || active.current?.request !== watcher) return;
      const at = Date.now(), change = ++serial.current;
      for (const item of update.changes) {
        if (item.field === "Availability") reportState(target.id, item.current === "available");
        if ((item.field === "Visible" || item.field === "IsOffscreen") && item.current !== null) {
          reportState(target.id, undefined, item.current === (item.field === "Visible" ? "true" : "false"));
        }
      }
      setDetails(previous => {
        if (!sameElement(previous, target) || !previous) return previous;
        const values = new Map(previous.values);
        for (const item of update.changes) {
          values.set(item.field.toLowerCase(), { name: item.field, value: item.current, previous: item.previous, at, change });
        }
        return { ...previous, values, error: "", updates: [...previous.updates.slice(-29), update] };
      });
    }).then(unlisten => { if (mounted) stop = unlisten; else unlisten(); }).catch(report);
    return () => { mounted = false; stop?.(); };
  }, [report, reportState]);

  return { details: details?.session === session && details?.id === id ? details : null, refresh: () => refresh(previous => previous + 1) };
}
