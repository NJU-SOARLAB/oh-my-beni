import assert from "node:assert/strict";
import test from "node:test";
import { isOneCommandWake, silenceEndsCapture, WakeWindow } from "./wakeWindow.ts";

const one = { wake_mode: "wake_word", awake_window_secs: 0, vad_silence_ms: 2000 };
const followUp = { wake_mode: "wake_word", awake_window_secs: 30, vad_silence_ms: 500 };

test("a wake word and command can share a clip until two seconds after the last speech", () => {
  const wakeEndedAt = 1000;
  assert.equal(silenceEndsCapture(one, wakeEndedAt, 2999), false);
  assert.equal(silenceEndsCapture(one, wakeEndedAt, 3000), true);
  const commandEndedAt = 3400;
  assert.equal(silenceEndsCapture(one, commandEndedAt, 5399), false);
  assert.equal(silenceEndsCapture(one, commandEndedAt, 5400), true);
  assert.equal(silenceEndsCapture(followUp, wakeEndedAt, 1500), true);
});

test("a wake, a delayed response and playback cannot authorize another one-command recording", () => {
  const window = new WakeWindow();
  window.afterWakeOrCommand(followUp, 0, 30);
  assert.equal(window.remainingMs(one, 100), 0);
  assert.equal(window.afterWakeOrCommand(one, 100, 0), 0);
  window.afterPlayback(one, 400, 850);
  assert.equal(window.afterWakeOrCommand(one, 3000, 30), 0);
  assert.equal(window.httpAwake(one, 3001), undefined);
  assert.equal(window.remainingMs(one, 3001), 0);
});

test("legacy wake windows extend across playback and expire; continuous mode still accepts speech", () => {
  const window = new WakeWindow();
  assert.equal(window.httpAwake(followUp, 100), false);
  assert.equal(window.afterWakeOrCommand(followUp, 100, 5), 5);
  assert.equal(window.httpAwake(followUp, 5099), true);
  window.afterPlayback(followUp, 4000, 850);
  assert.equal(window.remainingMs(followUp, 4000), 30850);
  assert.equal(window.httpAwake(followUp, 34850), false);
  window.clear();
  const continuous = { ...one, wake_mode: "continuous" };
  assert.equal(isOneCommandWake(continuous), false);
  assert.equal(window.httpAwake(continuous, 40000), true);
  assert.equal(isOneCommandWake({ ...one, wake_mode: "manual" }), false);
});
