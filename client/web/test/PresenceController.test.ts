import assert from "node:assert/strict";
import { test } from "node:test";
import type { Here, Peer } from "../src/core";
import { PresenceController, type PresenceCore, type PresenceEnvironment } from "../src/viewmodels/PresenceController";

/** A clock and timers that only move when the test says so. */
class FakeEnvironment implements PresenceEnvironment {
  public time = 1_000_000;
  public hidden = false;
  private nextId = 1;
  private readonly timers = new Map<number, { at: number; callback: () => void; every: number | null }>();
  private readonly visibility = new Set<() => void>();

  public now(): number {
    return this.time;
  }
  public setTimeout(callback: () => void, ms: number): number {
    const id = this.nextId++;
    this.timers.set(id, { at: this.time + ms, callback, every: null });
    return id;
  }
  public clearTimeout(id: number | undefined): void {
    if (id !== undefined) this.timers.delete(id);
  }
  public setInterval(callback: () => void, ms: number): number {
    const id = this.nextId++;
    this.timers.set(id, { at: this.time + ms, callback, every: ms });
    return id;
  }
  public clearInterval(id: number | undefined): void {
    this.clearTimeout(id);
  }
  public visible(): boolean {
    return !this.hidden;
  }
  public onVisibilityChange(callback: () => void): () => void {
    this.visibility.add(callback);
    return () => this.visibility.delete(callback);
  }

  public setHidden(hidden: boolean): void {
    this.hidden = hidden;
    for (const callback of this.visibility) callback();
  }

  public get pendingTimers(): number {
    return this.timers.size;
  }

  /** Moves the clock, firing every timer that comes due on the way, in order. */
  public async advance(ms: number): Promise<void> {
    const end = this.time + ms;
    for (;;) {
      await settle();
      const due = [...this.timers.entries()].filter(([, t]) => t.at <= end).sort((a, b) => a[1].at - b[1].at)[0];
      if (!due) break;
      const [id, timer] = due;
      this.time = Math.max(this.time, timer.at);
      if (timer.every === null) this.timers.delete(id);
      else timer.at += timer.every;
      timer.callback();
    }
    this.time = end;
    await settle();
  }
}

/** Lets resolved promises run their continuations. */
async function settle(): Promise<void> {
  for (let i = 0; i < 10; i += 1) await Promise.resolve();
}

const NOTE = "0b9f5a3c-8a1e-4a52-9a43-3f0f1b8d2e01";
const BLOCK = "6c2d7e0f-1a2b-4c3d-8e4f-5a6b7c8d9e0f";

function peer(overrides: Partial<Peer> = {}): Peer {
  return { device_id: "dev-poco", name: "Poco F2", note_id: NOTE, block_id: BLOCK, offset: 3, age_ms: 0, ...overrides };
}

/** Records every call; answers with `peers`, or fails with `failure`. */
class FakeCore implements PresenceCore {
  public calls: (Here | null)[] = [];
  public peers: Peer[] = [];
  public failure: { code: string } | null = null;
  public presence(here: Here | null): Promise<Peer[]> {
    this.calls.push(here);
    return this.failure ? Promise.reject(this.failure) : Promise.resolve(this.peers.map((p) => ({ ...p })));
  }
}

function setup(initial: Here | null = { note_id: NOTE, offset: 0 }) {
  const env = new FakeEnvironment();
  const core = new FakeCore();
  const where = { here: initial };
  const presence = new PresenceController(core, () => where.here, env);
  return { env, core, where, presence };
}

test("says where it is right after starting", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(0);
  assert.deepEqual(core.calls, [{ note_id: NOTE, offset: 0 }]);
});

test("caret moves in quick succession become one call with the latest place", async () => {
  const { env, core, where, presence } = setup();
  presence.start();
  await env.advance(0);
  for (let offset = 1; offset <= 5; offset += 1) {
    where.here = { note_id: NOTE, block_id: BLOCK, offset };
    presence.request();
    await env.advance(20);
  }
  // 100 ms after the first call: the throttle still holds.
  assert.equal(core.calls.length, 1);
  await env.advance(PresenceController.THROTTLE_MS);
  assert.equal(core.calls.length, 2);
  assert.deepEqual(core.calls[1], { note_id: NOTE, block_id: BLOCK, offset: 5 });
});

test("a move after a quiet spell goes out at once", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(1000);
  presence.request();
  await env.advance(0);
  assert.equal(core.calls.length, 2);
});

test("asks again on the heartbeat while nothing happens", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(0);
  await env.advance(PresenceController.HEARTBEAT_MS);
  assert.equal(core.calls.length, 2);
  await env.advance(PresenceController.HEARTBEAT_MS * 2);
  assert.equal(core.calls.length, 4);
});

test("the event stream's news is throttled like a caret move", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(0);
  for (let i = 0; i < 10; i += 1) presence.request();
  await env.advance(PresenceController.THROTTLE_MS);
  assert.equal(core.calls.length, 2);
});

test("publishes the peers, and only re-renders when a place changed", async () => {
  const { env, core, presence } = setup();
  core.peers = [peer()];
  let renders = 0;
  presence.subscribe(() => (renders += 1));
  presence.start();
  await env.advance(0);
  assert.deepEqual(
    presence.state.peers.map((p) => [p.name, p.offset]),
    [["Poco F2", 3]],
  );
  assert.equal(renders, 1);
  // Same place, older: no new state.
  core.peers = [peer({ age_ms: 1200 })];
  await env.advance(PresenceController.HEARTBEAT_MS);
  assert.equal(renders, 1);
  core.peers = [peer({ offset: 4 })];
  await env.advance(PresenceController.HEARTBEAT_MS);
  assert.equal(renders, 2);
  assert.equal(presence.peersIn(NOTE).length, 1);
  assert.equal(presence.peersIn("other").length, 0);
});

test("a hidden tab is nowhere, at once", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(0);
  env.setHidden(true);
  await env.advance(0);
  assert.deepEqual(core.calls, [{ note_id: NOTE, offset: 0 }, null]);
});

test("network errors are silent; the last peers stay until they are stale", async () => {
  const { env, core, presence } = setup();
  core.peers = [peer()];
  presence.start();
  await env.advance(0);
  core.failure = { code: "network" };
  await env.advance(PresenceController.HEARTBEAT_MS * 2);
  assert.equal(presence.state.peers.length, 1);
  await env.advance(PresenceController.STALE_MS);
  assert.deepEqual(presence.state.peers, []);
});

test("a peer that was already old when it arrived goes stale sooner", async () => {
  const { env, core, presence } = setup();
  core.peers = [peer({ age_ms: PresenceController.STALE_MS - 1000 })];
  presence.start();
  await env.advance(0);
  assert.equal(presence.state.peers.length, 1);
  core.failure = { code: "offline" };
  await env.advance(PresenceController.HEARTBEAT_MS);
  assert.deepEqual(presence.state.peers, []);
});

test("signed out or removed: nobody is shown", async () => {
  const { env, core, presence } = setup();
  core.peers = [peer()];
  presence.start();
  await env.advance(0);
  core.failure = { code: "unauthorized" };
  await env.advance(PresenceController.HEARTBEAT_MS);
  assert.deepEqual(presence.state.peers, []);
});

test("stopping says nowhere once, then stays quiet", async () => {
  const { env, core, presence } = setup();
  core.peers = [peer()];
  presence.start();
  await env.advance(0);
  await presence.stop();
  assert.deepEqual(core.calls.at(-1), null);
  assert.deepEqual(presence.state.peers, []);
  const calls = core.calls.length;
  presence.request();
  await env.advance(PresenceController.HEARTBEAT_MS * 3);
  assert.equal(core.calls.length, calls);
  // A second stop sends nothing more.
  await presence.stop();
  assert.equal(core.calls.length, calls);
});

test("stopping without a place on the server sends nothing", async () => {
  const { env, core, presence } = setup(null);
  presence.start();
  await env.advance(0);
  assert.deepEqual(core.calls, [null]);
  await presence.stop();
  assert.equal(core.calls.length, 1);
});

test("stopping does not wait for a server that does not answer", async () => {
  const { env, core, presence } = setup();
  presence.start();
  await env.advance(0);
  core.presence = (here) => {
    core.calls.push(here);
    return new Promise<Peer[]>(() => {});
  };
  let done = false;
  void presence.stop().then(() => (done = true));
  await env.advance(PresenceController.GOODBYE_MS - 1);
  assert.equal(done, false);
  await env.advance(1);
  assert.equal(done, true);
  assert.equal(env.pendingTimers, 0);
});
