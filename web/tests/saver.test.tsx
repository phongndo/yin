// The saver against a stand-in for the network: one request at a time, the last change always
// carried, and nothing lost when the page goes.
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createSaver } from "../saver.ts";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

/** A network the test answers: each request waits until let go. */
function network() {
  let version = 0; // What the page holds now; a request carries it as it goes.
  const requests: { carried: number; keepalive: boolean; land: () => void; landed: boolean }[] = [];
  const send = (keepalive: boolean) => {
    const { promise, resolve } = Promise.withResolvers<void>();
    const request = { carried: version, keepalive, landed: false, land: () => {} };
    request.land = () => {
      request.landed = true;
      resolve();
    };
    requests.push(request);
    return promise;
  };
  const inFlight = () => requests.filter((each) => !each.landed && !each.keepalive).length;
  return { send, requests, inFlight, change: () => ++version, version: () => version };
}
const settle = () => vi.advanceTimersByTimeAsync(0);

test("changes close together are saved once, a moment after the last", async () => {
  const net = network();
  const saver = createSaver(net.send, 300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(200);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(299);
  expect(net.requests).toHaveLength(0);
  await vi.advanceTimersByTimeAsync(1);
  expect(net.requests.map((each) => each.carried)).toEqual([2]);
});

test("a change while a save is on its way goes after it lands, never beside it", async () => {
  const net = network();
  const saver = createSaver(net.send, 300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(1000);
  expect(net.inFlight()).toBe(1);
  net.requests[0]!.land();
  await settle();
  expect(net.requests.map((each) => each.carried)).toEqual([1, 2]);
});

test("a change behind a save on its way is sent when the page goes", async () => {
  const net = network();
  const saver = createSaver(net.send, 300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(300);
  net.change();
  saver.changed();
  // Its moment came while the first was on its way: it is queued, and no timer is left.
  await vi.advanceTimersByTimeAsync(300);
  expect(saver.unsent()).toBe(true);
  saver.leave();
  expect(net.requests.at(-1)).toMatchObject({ carried: 2, keepalive: true });
  expect(saver.unsent()).toBe(false);
});

test("the page going while a save is on its way sends it again, in a request that outlives it", async () => {
  const net = network();
  const saver = createSaver(net.send, 300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(300);
  // On its way, and not yet landed: a page that goes takes it with it.
  expect(net.inFlight()).toBe(1);
  saver.leave();
  expect(net.requests.at(-1)).toMatchObject({ carried: 1, keepalive: true });
  // Landed, there is nothing left to send.
  net.requests[0]!.land();
  await settle();
  const sent = net.requests.length;
  saver.leave();
  expect(net.requests).toHaveLength(sent);
});

test("finishing waits for what is on its way and what waits, then nothing is unsent", async () => {
  const net = network();
  const saver = createSaver(net.send, 300);
  net.change();
  saver.changed();
  await vi.advanceTimersByTimeAsync(300);
  net.change();
  saver.changed();
  let done = false;
  void saver.flush().then(() => (done = true));
  await settle();
  expect(done).toBe(false);
  net.requests[0]!.land();
  await settle();
  expect(done).toBe(false);
  net.requests[1]!.land();
  await settle();
  expect(done).toBe(true);
  expect(net.requests.map((each) => each.carried)).toEqual([1, 2]);
  expect(saver.state().kind).toBe("saved");
  // With nothing to save, the page going sends nothing.
  saver.leave();
  expect(net.requests).toHaveLength(2);
});

test("whatever happens, one save at a time, and the last change always lands", async () => {
  let seed = 11;
  const random = () => (seed = (seed * 1_103_515_245 + 12_345) % 2 ** 31) / 2 ** 31;
  for (let run = 0; run < 200; run++) {
    const net = network();
    const saver = createSaver(net.send, 300);
    for (let move = 0; move < 30; move++) {
      const pick = random();
      if (pick < 0.4) {
        net.change();
        saver.changed();
      } else if (pick < 0.7) {
        await vi.advanceTimersByTimeAsync(Math.floor(random() * 400));
      } else {
        net.requests.find((each) => !each.landed)?.land();
        await settle();
      }
      expect(net.inFlight()).toBeLessThanOrEqual(1);
      // Unsent exactly when a change is newer than every request.
      const carried = Math.max(0, ...net.requests.map((each) => each.carried));
      expect(saver.unsent()).toBe(carried < net.version());
    }
    // Finished: every change so far carried by a request that landed.
    const finished = saver.flush();
    for (let i = 0; i < 10; i++) {
      net.requests.filter((each) => !each.landed).forEach((each) => each.land());
      await settle();
    }
    await finished;
    const landed = net.requests.filter((each) => each.landed && !each.keepalive);
    expect(Math.max(0, ...landed.map((each) => each.carried))).toBe(net.version());
  }
});
