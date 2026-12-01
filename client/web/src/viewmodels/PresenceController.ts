// Where the account's other devices are editing, and telling them where we are.
//
// The core's `presence()` does the work and decides whether the place goes
// out again (only when it changed or is about to expire) or the call only
// asks where the others are. This class only chooses the moments: when the
// caret moves (at most every THROTTLE_MS), when the server says another
// device moved, and on a heartbeat. Presence is a nicety: a failed call is
// never shown, the last answer stays until it is too old.

import type { Here, Peer } from "../core";
import { ViewModel } from "./ViewModel";

export interface PresenceState {
  /** Other devices of the account with a note open, at most one entry per device. */
  peers: Peer[];
}

/** The part of the core this class needs; a fake in the tests. */
export interface PresenceCore {
  presence(here: Here | null): Promise<Peer[]>;
}

/** Timers, the clock and the tab's visibility; replaceable in the tests. */
export interface PresenceEnvironment {
  now(): number;
  setTimeout(callback: () => void, ms: number): number;
  clearTimeout(id: number | undefined): void;
  setInterval(callback: () => void, ms: number): number;
  clearInterval(id: number | undefined): void;
  visible(): boolean;
  /** Calls `callback` when the tab is shown or hidden; returns how to stop. */
  onVisibilityChange(callback: () => void): () => void;
}

export const browserEnvironment: PresenceEnvironment = {
  now: () => Date.now(),
  setTimeout: (callback, ms) => window.setTimeout(callback, ms),
  clearTimeout: (id) => window.clearTimeout(id),
  setInterval: (callback, ms) => window.setInterval(callback, ms),
  clearInterval: (id) => window.clearInterval(id),
  visible: () => document.visibilityState !== "hidden",
  onVisibilityChange: (callback) => {
    document.addEventListener("visibilitychange", callback);
    return () => document.removeEventListener("visibilitychange", callback);
  },
};

export class PresenceController extends ViewModel<PresenceState> {
  /** Caret moves closer together than this become one call. */
  public static readonly THROTTLE_MS = 200;
  /** Asks (and renews our place) this often; the server forgets a place after 15 s. */
  public static readonly HEARTBEAT_MS = 4000;
  /** A peer not heard of for this long is dropped, even if the server cannot be asked. */
  public static readonly STALE_MS = 15000;
  /** How long closing waits for "nowhere" to reach the server. */
  public static readonly GOODBYE_MS = 2000;

  /** When each peer last said where it is, on our clock. */
  private seen = new Map<string, { peer: Peer; at: number }>();
  private timer: number | undefined;
  private interval: number | undefined;
  private stopVisibility: (() => void) | null = null;
  private started = false;
  private running = false;
  private again = false;
  private lastRun = Number.NEGATIVE_INFINITY;
  /** Whether the server may still have a place of ours. */
  private placed = false;

  /** @param place where this device is now: the open note, block and caret, or null */
  public constructor(
    private readonly core: PresenceCore,
    private readonly place: () => Here | null,
    private readonly env: PresenceEnvironment = browserEnvironment,
  ) {
    super({ peers: [] });
  }

  public start(): void {
    if (this.started) return;
    this.started = true;
    this.interval = this.env.setInterval(() => this.heartbeat(), PresenceController.HEARTBEAT_MS);
    // Hidden: say so at once, the tab may be on its way out.
    this.stopVisibility = this.env.onVisibilityChange(() => this.runNow());
    this.request();
  }

  /**
   * Stops, and tells the server this device is nowhere (best effort: waits
   * at most GOODBYE_MS, never fails).
   */
  public async stop(): Promise<void> {
    if (!this.started) return;
    this.started = false;
    this.env.clearTimeout(this.timer);
    this.timer = undefined;
    this.env.clearInterval(this.interval);
    this.interval = undefined;
    this.stopVisibility?.();
    this.stopVisibility = null;
    this.seen.clear();
    this.setState({ peers: [] });
    if (!this.placed) return;
    this.placed = false;
    const goodbye = this.core.presence(null).then(
      () => undefined,
      () => undefined,
    );
    await Promise.race([goodbye, new Promise<void>((resolve) => this.env.setTimeout(resolve, PresenceController.GOODBYE_MS))]);
  }

  /**
   * The caret moved, another note was opened, or the server said another
   * device moved. Calls the core at most once every THROTTLE_MS.
   */
  public request(): void {
    if (!this.started || this.timer !== undefined) return;
    const wait = Math.max(0, this.lastRun + PresenceController.THROTTLE_MS - this.env.now());
    this.timer = this.env.setTimeout(() => {
      this.timer = undefined;
      void this.run();
    }, wait);
  }

  private runNow(): void {
    if (!this.started) return;
    this.env.clearTimeout(this.timer);
    this.timer = undefined;
    void this.run();
  }

  /** The peers editing a note, one per device. */
  public peersIn(noteId: string): Peer[] {
    return this.state.peers.filter((p) => p.note_id === noteId);
  }

  private heartbeat(): void {
    this.prune();
    this.request();
  }

  private async run(): Promise<void> {
    if (this.running) {
      this.again = true;
      return;
    }
    this.running = true;
    this.lastRun = this.env.now();
    const here = this.env.visible() ? this.place() : null;
    try {
      const peers = await this.core.presence(here);
      if (!this.started) return;
      this.placed = here !== null;
      const now = this.env.now();
      this.seen = new Map(peers.map((peer) => [peer.device_id, { peer, at: now - peer.age_ms }]));
      this.prune();
    } catch (error) {
      // Offline, server busy: keep what we know until it is stale. Signed out
      // or removed: nobody to show.
      const code = (error as { code?: unknown } | null)?.code;
      if (code === "unauthorized" || code === "not_signed_in") {
        this.seen.clear();
        this.prune();
      }
    } finally {
      this.running = false;
      if (this.again) {
        this.again = false;
        this.request();
      }
    }
  }

  /** Drops peers not heard of for STALE_MS, and publishes the rest if they changed. */
  private prune(): void {
    const now = this.env.now();
    for (const [device, { at }] of this.seen) {
      if (now - at > PresenceController.STALE_MS) this.seen.delete(device);
    }
    const peers = [...this.seen.values()].map(({ peer }) => peer).sort((a, b) => a.name.localeCompare(b.name) || a.device_id.localeCompare(b.device_id));
    if (!PresenceController.samePlaces(peers, this.state.peers)) this.setState({ peers });
  }

  /** Equal apart from `age_ms`, which changes with every answer. */
  private static samePlaces(a: Peer[], b: Peer[]): boolean {
    return (
      a.length === b.length &&
      a.every((p, i) => {
        const q = b[i];
        return q !== undefined && p.device_id === q.device_id && p.name === q.name && p.note_id === q.note_id && p.block_id === q.block_id && p.offset === q.offset;
      })
    );
  }
}
