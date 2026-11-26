// Small text helpers shared by several views.

import type { SyncState } from "../viewmodels/SyncController";

const DAY = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" });
const TIME = new Intl.DateTimeFormat(undefined, { timeStyle: "short" });
export const FULL = new Intl.DateTimeFormat(undefined, {
  dateStyle: "medium",
  timeStyle: "short",
});

/** The time for today, the date otherwise. */
export function when(ms: number): string {
  const date = new Date(ms);
  return date.toDateString() === new Date().toDateString() ? TIME.format(date) : DAY.format(date);
}

export function syncLabel(sync: SyncState): string {
  switch (sync.phase) {
    case "syncing":
      return "Syncing…";
    case "offline":
      return sync.pending > 0 ? `Offline · ${sync.pending} to send` : "Offline";
    case "error":
      return "Sync problem";
    case "revoked":
      return "Device removed";
    case "idle":
      return sync.pending > 0 ? `${sync.pending} to send` : "Synced";
  }
}

export function plural(count: number, one: string, many = `${one}s`): string {
  return `${count} ${count === 1 ? one : many}`;
}
