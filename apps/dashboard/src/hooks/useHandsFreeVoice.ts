import { DaemonRequestError, displayDaemonError } from "../daemonErrors";
import { t, fmt } from "../i18n";
import { captureNode } from "./voiceCapture";
import { voiceSocket } from "./voiceSocket";
import { isOneCommandWake, silenceEndsCapture, WakeWindow } from "./wakeWindow";
import {
  getAudioInputSnapshot,
  labelsMatch,
  openAudioInputStream,
  resolveTargetAudioInput,
  setActiveAudioInput,
  subscribeAudioInputChanges,
  transportBadgeText,
} from "./audioInput";
import type { AudioInputTransport } from "../platformBridge";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  triggerLocalWake,
  uploadVoiceAudio,
  type AecTelemetry,
  type GatekeeperAction,
  type VoiceAudioUploadResult,
  type OmniPublicStatus,
  type UiRole,
  type WakeMode,
} from "../api";
import { loadWakeTemplates, matchWakeTemplate } from "./wakeAcoustic";

export type HandsFreePhase = "off" | "standby" | "awake" | "checking_wake" | "capturing" | "processing" | "muted_echo";

export interface HandsFreeVoiceState {
  connected: boolean;
  enabled: boolean;
  awaitingGesture: boolean;
  phase: HandsFreePhase;
  level: number;
  awakeRemainingSec: number;
  aecTelemetry: AecTelemetry | null;
  playbackStopHint: string;
  /** Start recording and return a reader for this clip's playback overlap. */
  startTrackedRecording: (recorder: MediaRecorder) => () => boolean;
  liveTranscript: string;
  lastTranscript: string;
  lastAction: string;
  lastSpeakerName: string;
  lastSpeakerRole: string;
  lastSpeakerScore: number | null;
  lastSpeakerMatched: boolean;
  lastGatekeeperAction: GatekeeperAction | "";
  lastGatekeeperReason: string;
  lastGatekeeperTone: string;
  lastGatekeeperLatencyMs: number | null;
  lastMailboxQueued: boolean;
  lastMailboxPendingCount: number;
  lastMailboxPreempted: boolean;
  activeDeviceLabel: string;
  activeDeviceTransport: AudioInputTransport | "";
  toggle: () => Promise<void>;
  stop: () => void;
}

const HF_PREF_KEY = "ohmybeni.handsfree.enabled";

function readHandsFreePref(): boolean {
  try {
    const saved = window.localStorage.getItem(HF_PREF_KEY);
    if (saved === "1") return true;
    if (saved === "0") return false;
    // On iOS/iPadOS touch browsers, wait for an explicit tap on the Mic FAB rather than
    // triggering an unsolicited Microphone permission alert on first page load.
    const ua = typeof navigator !== "undefined" ? navigator.userAgent || "" : "";
    const isIosTouch =
      /iPhone|iPad|iPod/i.test(ua) ||
      (typeof navigator !== "undefined" &&
        navigator.platform === "MacIntel" &&
        (navigator.maxTouchPoints ?? 0) > 1);
    return !isIosTouch;
  } catch {
    return true;
  }
}

function writeHandsFreePref(on: boolean): void {
  try {
    window.localStorage.setItem(HF_PREF_KEY, on ? "1" : "0");
  } catch {
    // ignore storage errors
  }
}

const TARGET_RATE = 16_000;
const MIN_SPEECH_MS = 200;
const MAX_SPEECH_MS = 14_000;
// Match the daemon. Never dispatch the first half of an unfinished command.
const MAX_ONE_COMMAND_MS = 120_000;
const oversizedMessage = () => t("录音超过两分钟，未发送。请重新唤醒并缩短指令。", "Recording exceeded two minutes. Say the wake word again and try a shorter command.");
const PRE_ROLL_CHUNKS = 21; // 420 ms at 20 ms per frame
const ECHO_GUARD_TAIL_MS = 850; // Covers Beni's onboard speaker buffer + room reverb without sluggish mute

function concatInt16(chunks: Int16Array[]): ArrayBuffer {
  let total = 0;
  for (const c of chunks) total += c.length;
  const merged = new Int16Array(total);
  let offset = 0;
  for (const c of chunks) {
    merged.set(c, offset);
    offset += c.length;
  }
  return merged.buffer;
}

/**
 * Always-on Hands-Free Voice Listener (Web Audio 16 kHz PCM + Energy VAD + Wake-Word Window + Echo Suppression).
 * Lives at App root so hands-free listening stays active whether viewing the main page or standalone Agent page.
 */
export function useHandsFreeVoice(opts: {
  omni: OmniPublicStatus | null;
  role: UiRole;
  demoMode: boolean;
  connected: boolean;
  beniSpeaking: boolean;
  notify: (msg: string) => void;
}): HandsFreeVoiceState {
  const [enabled, setEnabled] = useState(false);
  const [awaitingGesture, setAwaitingGesture] = useState(false);
  const [phase, setPhase] = useState<HandsFreePhase>("off");
  const [level, setLevel] = useState(0);
  const [awakeRemainingSec, setAwakeRemainingSec] = useState(0);
  const [liveTranscript, setLiveTranscript] = useState("");
  const [lastTranscript, setLastTranscript] = useState("");
  const [lastAction, setLastAction] = useState("");
  const [lastSpeakerName, setLastSpeakerName] = useState("");
  const [lastSpeakerRole, setLastSpeakerRole] = useState("");
  const [lastSpeakerScore, setLastSpeakerScore] = useState<number | null>(null);
  const [lastSpeakerMatched, setLastSpeakerMatched] = useState(false);
  const [lastGatekeeperAction, setLastGatekeeperAction] = useState<GatekeeperAction | "">("");
  const [lastGatekeeperReason, setLastGatekeeperReason] = useState("");
  const [lastGatekeeperTone, setLastGatekeeperTone] = useState("");
  const [lastGatekeeperLatencyMs, setLastGatekeeperLatencyMs] = useState<number | null>(null);
  const [lastMailboxQueued, setLastMailboxQueued] = useState(false);
  const [lastMailboxPendingCount, setLastMailboxPendingCount] = useState(0);
  const [lastMailboxPreempted, setLastMailboxPreempted] = useState(false);
  const [activeDeviceLabel, setActiveDeviceLabel] = useState("");
  const [activeDeviceTransport, setActiveDeviceTransport] = useState<AudioInputTransport | "">("");

  const enabledRef = useRef(false);
  const awaitingGestureRef = useRef(false);
  const gestureCleanupRef = useRef<(() => void) | null>(null);
  const autoStartDoneRef = useRef(false);
  const activeDeviceLabelRef = useRef("");
  const switchTimerRef = useRef<number | null>(null);
  const frameWatchdogRef = useRef<number | null>(null);
  const startRef = useRef<
    ((startOpts?: { silent?: boolean; forceDefaultRate?: boolean; switchNotice?: boolean }) => Promise<void>) | null
  >(null);
  const omniRef = useRef(opts.omni);
  omniRef.current = opts.omni;
  const roleRef = useRef(opts.role);
  roleRef.current = opts.role;
  const connectedRef = useRef(opts.connected);
  connectedRef.current = opts.connected;
  const notifyRef = useRef(opts.notify);
  notifyRef.current = opts.notify;

  const speakingRef = useRef(opts.beniSpeaking);
  const lastSpeakingAtRef = useRef(0);
  const wakeWindow = useRef(new WakeWindow());
  if (opts.beniSpeaking) {
    const now = Date.now();
    lastSpeakingAtRef.current = now;
    if (enabledRef.current) {
      wakeWindow.current.afterPlayback(omniRef.current, now, ECHO_GUARD_TAIL_MS);
    }
  }
  speakingRef.current = opts.beniSpeaking;

  const manualPlaybackObservers = useRef(new Set<() => void>());
  useLayoutEffect(() => {
    if (opts.beniSpeaking) {
      for (const markOverlap of manualPlaybackObservers.current) markOverlap();
    }
  }, [opts.beniSpeaking]);

  const startTrackedRecording = useCallback((recorder: MediaRecorder) => {
    recorder.start();
    let overlappedReply = speakingRef.current;
    const markOverlap = () => {
      if (recorder.state === "recording") overlappedReply = true;
    };
    const observers = manualPlaybackObservers.current;
    observers.add(markOverlap);
    recorder.addEventListener("stop", () => observers.delete(markOverlap), { once: true });
    return () => overlappedReply;
  }, []);

  // Playback extends listening only when follow-up commands are enabled.
  const prevSpeakingRef = useRef(opts.beniSpeaking);
  useEffect(() => {
    const wasSpeaking = prevSpeakingRef.current;
    prevSpeakingRef.current = opts.beniSpeaking;
    if (!enabled) return;
    if (opts.beniSpeaking || (wasSpeaking && !opts.beniSpeaking)) {
      const now = Date.now();
      lastSpeakingAtRef.current = now;
      wakeWindow.current.afterPlayback(omniRef.current, now, ECHO_GUARD_TAIL_MS);
      setAwakeRemainingSec(Math.ceil(wakeWindow.current.remainingMs(omniRef.current, now) / 1000));
    }
  }, [opts.beniSpeaking, enabled]);

  const processingRef = useRef(false);
  const queueRef = useRef<Int16Array[][]>([]);

  const audioCtxRef = useRef<AudioContext | null>(null);
  const streamRef = useRef<MediaStream | null>(null);
  const procRef = useRef<AudioNode | null>(null);
  const socketRef = useRef<Awaited<ReturnType<typeof voiceSocket>> | null>(null);
  const remoteMode = useRef("");
  const [aecTelemetry, setAecTelemetry] = useState<AecTelemetry | null>(null);
  const sessionId = useRef(0);

  // VAD buffers
  const preRollRef = useRef<Int16Array[]>([]);
  const framesDuringReply = useRef(new WeakSet<Int16Array>());
  const speechBufRef = useRef<Int16Array[]>([]);
  const inSpeechRef = useRef(false);
  const speechStartMsRef = useRef(0);
  const lastVoiceMsRef = useRef(0);

  // Countdown tick for active awake window
  useEffect(() => {
    if (!enabled) {
      setAwakeRemainingSec(0);
      return;
    }
    const timer = window.setInterval(() => {
      const now = Date.now();
      const mode: WakeMode = omniRef.current?.wake_mode ?? "wake_word";
      const inSpeakingOrTail = speakingRef.current || now - lastSpeakingAtRef.current < ECHO_GUARD_TAIL_MS;
      if (inSpeakingOrTail) {
        wakeWindow.current.afterPlayback(omniRef.current, now, ECHO_GUARD_TAIL_MS);
      }
      const rem = Math.ceil(wakeWindow.current.remainingMs(omniRef.current, now) / 1000);
      setAwakeRemainingSec(rem);
      const muteEcho =
        (remoteMode.current === "half_duplex" ||
          (!remoteMode.current && (omniRef.current?.mute_while_speaking ?? true))) &&
        inSpeakingOrTail;
      if (!inSpeechRef.current && !processingRef.current) {
        if (muteEcho) setPhase("muted_echo");
        else if (mode === "continuous" || rem > 0) setPhase("awake");
        else setPhase("standby");
      }
    }, 250);
    return () => window.clearInterval(timer);
  }, [enabled]);

  const stopInternal = useCallback((opts?: { preserveAwake?: boolean; keepSwitchTimer?: boolean }) => {
    sessionId.current++;
    if (!opts?.keepSwitchTimer && switchTimerRef.current !== null) {
      window.clearTimeout(switchTimerRef.current);
      switchTimerRef.current = null;
    }
    if (frameWatchdogRef.current !== null) {
      window.clearTimeout(frameWatchdogRef.current);
      frameWatchdogRef.current = null;
    }
    gestureCleanupRef.current?.();
    gestureCleanupRef.current = null;
    awaitingGestureRef.current = false;
    setAwaitingGesture(false);
    socketRef.current?.close();
    socketRef.current = null;
    remoteMode.current = "";
    setAecTelemetry(null);
    enabledRef.current = false;
    setEnabled(false);
    setPhase("off");
    setLevel(0);
    setLiveTranscript("");
    activeDeviceLabelRef.current = "";
    setActiveDeviceLabel("");
    setActiveDeviceTransport("");
    setActiveAudioInput(null);
    if (!opts?.preserveAwake || isOneCommandWake(omniRef.current)) {
      wakeWindow.current.clear();
      setAwakeRemainingSec(0);
    }
    inSpeechRef.current = false;
    preRollRef.current = [];
    speechBufRef.current = [];
    queueRef.current = [];
    processingRef.current = false;

    try {
      procRef.current?.disconnect();
    } catch {
      // ignore
    }
    procRef.current = null;
    if (streamRef.current) {
      streamRef.current.getTracks().forEach((t) => {
        t.onended = null;
        t.stop();
      });
      streamRef.current = null;
    }
    if (audioCtxRef.current) {
      audioCtxRef.current.onstatechange = null;
      void audioCtxRef.current.close().catch(() => {});
      audioCtxRef.current = null;
    }
  }, []);

  const stop = useCallback(() => {
    stopInternal();
  }, [stopInternal]);

  useEffect(
    () => () => {
      autoStartDoneRef.current = false;
      stop();
    },
    [stop],
  );

  const handleResult = useCallback((res: VoiceAudioUploadResult) => {
    setLastAction(res.action ?? "");
    if (res.action === "ignored_while_speaking") {
      setLastGatekeeperAction("");
      return;
    }
    const offlineRejected = Boolean((res as VoiceAudioUploadResult & { offline_rejected?: boolean }).offline_rejected);
    if (res.transcript && !offlineRejected) setLastTranscript(res.transcript);

    if (res.speaker_matched && res.speaker_name) {
      setLastSpeakerName(res.speaker_name);
      setLastSpeakerRole(res.speaker_role ?? "");
      setLastSpeakerScore(typeof res.speaker_score === "number" ? res.speaker_score : null);
      setLastSpeakerMatched(true);
    } else if (res.action === "ignored_non_whitelist") {
      setLastSpeakerName("");
      setLastSpeakerRole("");
      setLastSpeakerScore(typeof res.speaker_score === "number" ? res.speaker_score : null);
      setLastSpeakerMatched(false);
    } else if (res.voiceprint_mode === "off") {
      setLastSpeakerName("");
      setLastSpeakerRole("");
      setLastSpeakerScore(null);
      setLastSpeakerMatched(false);
    }

    if (res.gatekeeper) {
      setLastGatekeeperAction(res.gatekeeper.action);
      setLastGatekeeperReason(res.gatekeeper.reason ?? "");
      setLastGatekeeperTone(res.gatekeeper.tone ?? "");
      setLastGatekeeperLatencyMs(typeof res.gatekeeper.latency_ms === "number" ? res.gatekeeper.latency_ms : null);
    } else if (res.action === "ignored_side_chat") {
      setLastGatekeeperAction("IGNORE");
    } else if (res.action === "ignored_backchannel") {
      setLastGatekeeperAction("BACKCHANNEL");
    } else if (res.action === "dispatched" || res.action === "stream_direct") {
      setLastGatekeeperAction("");
    }
    if (res.mailbox) {
      setLastMailboxQueued(Boolean(res.mailbox.queued));
      setLastMailboxPendingCount(Number(res.mailbox.pendingCount ?? 0));
      setLastMailboxPreempted(Boolean(res.mailbox.preempted));
    } else if (res.action === "fast_stop") {
      setLastMailboxQueued(false);
      setLastMailboxPendingCount(0);
      setLastMailboxPreempted(false);
    }

    const spPrefix = res.speaker_matched && res.speaker_name ? `[${res.speaker_name}] ` : "";
    const callName = omniRef.current?.robot_name?.trim() || "Beni";

    const resultOpensWindow =
      res.action === "woke_up" ||
      res.action === "dispatched" ||
      res.action === "stream_direct" ||
      res.action === "stopped_speaking";
    let followUpSecs = 0;
    if (resultOpensWindow) {
      followUpSecs = wakeWindow.current.afterWakeOrCommand(omniRef.current, Date.now(), res.awake_secs);
      setAwakeRemainingSec(followUpSecs);
      if (!inSpeechRef.current) setPhase(isOneCommandWake(omniRef.current) ? "standby" : "awake");
    }

    if (
      res.action === "ignored_side_chat" ||
      res.action === "ignored_backchannel" ||
      res.action === "ignored_noise" ||
      res.action === "ignored_echo" ||
      res.action === "ignored_no_wake"
    ) {
      // Silently filtered ambient noise / echo / side-chat — never spam error toasts!
      return;
    } else if (res.action === "ignored_non_whitelist") {
      const pct = typeof res.speaker_score === "number" ? fmt("（相似度 {0}%）", " ({0}% match)", Math.round(res.speaker_score * 100)) : "";
      notifyRef.current(fmt("已拦截非白名单人声{0}", "Blocked a speaker outside the allowlist{0}", pct));
    } else if (res.action === "fast_stop") {
      wakeWindow.current.clear();
      lastSpeakingAtRef.current = 0;
      queueRef.current = [];
      const exemptTag = res.fast_stop_exempt ? t("（急停豁免）", " (emergency stop exempt)") : "";
      notifyRef.current(fmt("{0}语音快停已触发{1}：「{2}」", "{0}Voice stop triggered{1}: “{2}”", spPrefix, exemptTag, res.transcript));
    } else if (res.action === "stopped_speaking") {
      notifyRef.current(fmt("{0}已停止播报：「{1}」", "{0}Speech stopped: “{1}”", spPrefix, res.transcript));
    } else if (res.action === "woke_up") {
      if (followUpSecs > 0) {
        notifyRef.current(fmt("{0}{1} 已唤醒！{2} 秒内可直接说指令", "{0}{1} is awake. Speak a command within {2} seconds.", spPrefix, callName, followUpSecs));
      }
    } else if (res.action === "dispatched") {
      if (res.delegated_task) {
        notifyRef.current(fmt("{0}前台已回应，已派发给执行模型：「{1}」", "{0}Immediate reply sent. Forwarded to the agent: “{1}”", spPrefix, res.delegated_task));
      } else if (res.layered_ack) {
        notifyRef.current(fmt("{0}前台秒回：「{1}」", "{0}Immediate reply: “{1}”", spPrefix, res.layered_ack));
      } else if (res.mailbox?.queued && (res.mailbox.pendingCount ?? 0) > 0) {
        notifyRef.current(
          fmt("{0}{1} 正忙，已暂存信箱（待合并 {2} 条）：「{3}」", "{0}{1} is busy. Queued for the next turn ({2} pending): “{3}”", spPrefix, callName, res.mailbox.pendingCount, res.command || res.transcript),
        );
      } else if (res.mailbox?.preempted) {
        notifyRef.current(fmt("{0}已打断旧任务并执行：「{1}」", "{0}Interrupted the previous task and dispatched: “{1}”", spPrefix, res.command || res.transcript));
      } else {
        notifyRef.current(fmt("{0}语音指令已送达：「{1}」", "{0}Voice command delivered: “{1}”", spPrefix, res.command || res.transcript));
      }
    } else if (res.action === "stream_direct") {
      notifyRef.current(
        fmt("{0}语音已直连 Beni：「{1}」", "{0}Voice sent to streaming Beni: “{1}”", spPrefix, res.dispatch_text || res.transcript),
      );
    }
  }, []);

  const processOneUtterance = useCallback(
    async (chunks: Int16Array[]) => {
      if (!enabledRef.current) return;
      const capturingSession = sessionId.current;
      setPhase("processing");

      const mode: WakeMode = omniRef.current?.wake_mode ?? "wake_word";
      const effectiveMode: WakeMode = mode === "manual" ? "wake_word" : mode;
      const isAwake = wakeWindow.current.httpAwake(omniRef.current, Date.now());

      try {
        const pcmBuf = concatInt16(chunks);

        // Fast-path (<20ms): when waiting in wake_word standby and user has recorded personal wake-word
        // voice samples, match locally via DTW acoustic envelope before hitting cloud ASR!
        // One-command HTTP capture submits the wake word and its command together for verification.
        // A delayed template match must never start a second recording window.
        if (effectiveMode === "wake_word" && isAwake === false) {
          const templates = loadWakeTemplates();
          if (templates.length > 0) {
            const hit = matchWakeTemplate(new Int16Array(pcmBuf), templates);
            if (hit.matched && hit.template) {
              const w = await triggerLocalWake(
                { label: hit.template.label, score: hit.score },
                roleRef.current,
              );
              if (!enabledRef.current || sessionId.current !== capturingSession) return;
              const secs = wakeWindow.current.afterWakeOrCommand(omniRef.current, Date.now(), w.awake_secs);
              setAwakeRemainingSec(secs);
              setLastTranscript(`${hit.template.label} (${Math.round(hit.score * 100)}%)`);
              setLastAction("woke_up");
              notifyRef.current(fmt("声学模板已唤醒「{0}」！{1} 秒内直接说指令", "Wake sound detected for {0}. Speak a command within {1} seconds.", hit.template.label, secs));
              return;
            }
          }
        }

        const res = await uploadVoiceAudio(pcmBuf, {
          dispatchToDsh: true,
          role: roleRef.current,
          mode: effectiveMode,
          awake: isAwake,
          overlappedReply: chunks.some((chunk) => framesDuringReply.current.has(chunk)),
          contentType: "audio/pcm",
        });
        if (!enabledRef.current || sessionId.current !== capturingSession) return;
        handleResult(res);
        // `ignored_no_wake` stays quietly in standby without distracting toast spam
      } catch (e) {
        if (sessionId.current !== capturingSession) return;
        const msg = (e as Error).message;
        // Ignore silent/too-short noise errors quietly
        if (!/太短|未识别到有效语音/.test(e instanceof DaemonRequestError ? e.diagnostic : msg)) {
          notifyRef.current(fmt("免提语音识别提示: {0}", "Hands-free recognition: {0}", msg));
        }
      }
    },
    [handleResult],
  );

  const flushUtterance = useCallback(
    async (chunks: Int16Array[]) => {
      if (!enabledRef.current) return;
      // Queue captured utterances so speech immediately following "Hi Beni" is NEVER dropped
      // while the wake word is still uploading/transcribing!
      if (queueRef.current.length >= 2) {
        queueRef.current.shift();
      }
      queueRef.current.push(chunks);
      if (processingRef.current) return;

      const capturingSession = sessionId.current;
      processingRef.current = true;
      try {
        while (enabledRef.current && sessionId.current === capturingSession && queueRef.current.length > 0) {
          const next = queueRef.current.shift();
          if (next) {
            await processOneUtterance(next);
          }
        }
      } finally {
        if (sessionId.current === capturingSession) {
          processingRef.current = false;
          if (enabledRef.current && !inSpeechRef.current) {
            const stillAwake = wakeWindow.current.httpAwake(omniRef.current, Date.now());
            setPhase(stillAwake ? "awake" : "standby");
          }
        }
      }
    },
    [processOneUtterance],
  );

  const start = useCallback(
    async (startOpts?: { silent?: boolean; forceDefaultRate?: boolean; switchNotice?: boolean }) => {
      const silent = Boolean(startOpts?.silent);
      if (opts.demoMode) {
        if (!silent) {
          notifyRef.current(t("浏览器仿真模式不支持免提实时语音，请连接本机 beni-daemon", "Browser simulation does not support live hands-free speech. Connect to local beni-daemon."));
        }
        return;
      }
      if (!connectedRef.current) {
        if (!silent) {
          notifyRef.current(t("请先连接机器人再开启免提语音监听", "Connect the robot before enabling hands-free listening"));
        }
        return;
      }
      if (!navigator.mediaDevices?.getUserMedia) {
        if (!silent) {
          notifyRef.current(t("当前浏览器不支持麦克风音频采集", "This browser does not support microphone capture"));
        }
        return;
      }
      const id = ++sessionId.current;
      try {
        const browserProcessing = omniRef.current?.barge_in_mode === "off";
        const opened = await openAudioInputStream({
          echoCancellation: browserProcessing,
          noiseSuppression: browserProcessing,
          autoGainControl: browserProcessing,
          channelCount: 1,
        });
        const stream = opened.stream;
        const track = opened.track;
        const AudioCtx =
          window.AudioContext ||
          (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
        if (sessionId.current !== id) {
          stream.getTracks().forEach((t) => t.stop());
          return;
        }
        streamRef.current = stream;
        activeDeviceLabelRef.current = opened.label;
        setActiveDeviceLabel(opened.label);
        setActiveDeviceTransport(opened.transport);

        // Auto-recover if a Bluetooth / USB microphone disconnects mid-session.
        track.onended = () => {
          if (sessionId.current !== id || !enabledRef.current) return;
          if (switchTimerRef.current !== null) window.clearTimeout(switchTimerRef.current);
          switchTimerRef.current = window.setTimeout(() => {
            switchTimerRef.current = null;
            if (!enabledRef.current || !connectedRef.current) return;
            stopInternal({ preserveAwake: true, keepSwitchTimer: true });
            void startRef.current?.({ silent: true, switchNotice: true });
          }, 380);
        };

        let ctx: AudioContext;
        if (startOpts?.forceDefaultRate) {
          ctx = new AudioCtx();
        } else {
          try {
            ctx = new AudioCtx({ sampleRate: TARGET_RATE, latencyHint: "interactive" });
          } catch {
            ctx = new AudioCtx();
          }
        }
        audioCtxRef.current = ctx;
        if (ctx.state === "suspended") {
          // Do not hang forever when auto-starting before the first user gesture
          await Promise.race([
            ctx.resume().catch(() => {}),
            new Promise<void>((resolve) => window.setTimeout(resolve, 250)),
          ]);
        }
        if (sessionId.current !== id) return;

        const clearGestureWait = () => {
          gestureCleanupRef.current?.();
          gestureCleanupRef.current = null;
          awaitingGestureRef.current = false;
          setAwaitingGesture(false);
        };
        ctx.onstatechange = () => {
          if (sessionId.current === id && ctx.state === "running") {
            clearGestureWait();
          }
        };
        if (ctx.state === "suspended") {
          awaitingGestureRef.current = true;
          setAwaitingGesture(true);
          const unlockOnGesture = () => {
            if (sessionId.current !== id) return;
            void ctx.resume().then(() => {
              if (sessionId.current === id && ctx.state === "running") {
                clearGestureWait();
              }
            }).catch(() => {});
          };
          window.addEventListener("pointerdown", unlockOnGesture, { capture: true, passive: true });
          window.addEventListener("keydown", unlockOnGesture, { capture: true, passive: true });
          gestureCleanupRef.current = () => {
            window.removeEventListener("pointerdown", unlockOnGesture, { capture: true });
            window.removeEventListener("keydown", unlockOnGesture, { capture: true });
          };
        } else {
          clearGestureWait();
        }

        const source = ctx.createMediaStreamSource(stream);
        enabledRef.current = true;
        setEnabled(true);
        const initMode = omniRef.current?.wake_mode ?? "wake_word";
        const awakeRemNow = Math.ceil(wakeWindow.current.remainingMs(omniRef.current, Date.now()) / 1000);
        setPhase(initMode === "continuous" || awakeRemNow > 0 ? "awake" : "standby");

      let lastUiMeterMs = 0;
      let noiseFloor = 0.004;
      let receivedFrames = 0;

      const templates = loadWakeTemplates();
      let templateFrames: Int16Array[] = [];
      let localUtterance = false;
      let confirmedWakeId: number | null = null;
      const completedTemplates = new Map<number, Int16Array[]>();
      const resetCapture = () => {
        inSpeechRef.current = false;
        localUtterance = false;
        confirmedWakeId = null;
        templateFrames = [];
        completedTemplates.clear();
        speechBufRef.current = [];
        preRollRef.current = [];
        setLiveTranscript("");
      };
      const socket = await voiceSocket(
        stream.getAudioTracks()[0],
        () => ({
          mode: omniRef.current?.wake_mode === "continuous" ? "continuous" : "wake_word",
          role: roleRef.current,
          local_templates: templates.length > 0,
        }),
        (event) => {
          if (sessionId.current !== id) return;
          switch (event.type) {
            case "ready":
            case "mode":
              remoteMode.current = String(event.aec);
              resetCapture();
              if (!isOneCommandWake(omniRef.current)) {
                socketRef.current?.control({
                  type: "awake_window",
                  remaining_ms: wakeWindow.current.remainingMs(omniRef.current, Date.now()),
                });
              }
              break;
            case "check_template": {
              const frames = completedTemplates.get(Number(event.utter_id));
              const hit = frames && matchWakeTemplate(new Int16Array(concatInt16(frames)), templates);
              socketRef.current?.control({
                type: "template_result",
                utter_id: event.utter_id,
                label: hit?.matched ? hit.template?.label : null,
              });
              completedTemplates.delete(Number(event.utter_id));
              break;
            }
            case "telemetry":
              setAecTelemetry(event as unknown as AecTelemetry);
              break;
            case "vad": {
              if (event.oversized) notifyRef.current(oversizedMessage());
              inSpeechRef.current = event.event === "speech_start";
              localUtterance = inSpeechRef.current;
              const isStandbyVerify = Boolean(event.standby_verify);
              if (inSpeechRef.current) {
                setLiveTranscript("");
              } else if (event.discarded || isStandbyVerify) {
                setLiveTranscript("");
              }
              if (!localUtterance && templates.length && !event.discarded) {
                completedTemplates.set(Number(event.utter_id), templateFrames);
                templateFrames = [];
                if (completedTemplates.size > 4)
                  completedTemplates.delete(completedTemplates.keys().next().value!);
              }
              const stillAwake =
                omniRef.current?.wake_mode === "continuous" || wakeWindow.current.remainingMs(omniRef.current, Date.now()) > 0;
              processingRef.current = !inSpeechRef.current && !event.discarded && !isStandbyVerify;
              setPhase(
                inSpeechRef.current
                  ? isOneCommandWake(omniRef.current) && confirmedWakeId !== event.utter_id ? "checking_wake" : "capturing"
                  : processingRef.current
                    ? "processing"
                    : stillAwake
                      ? "awake"
                      : "standby",
              );
              if (!inSpeechRef.current && confirmedWakeId === event.utter_id) confirmedWakeId = null;
              break;
            }
            case "asr_delta": {
              const partial = typeof event.text === "string" ? event.text.trim() : "";
              if (partial) {
                setLiveTranscript(partial);
              }
              break;
            }
            case "kws_wake": {
              if (typeof event.utter_id === "number") confirmedWakeId = event.utter_id;
              const secs = wakeWindow.current.afterWakeOrCommand(
                omniRef.current, Date.now(), typeof event.awake_secs === "number" ? event.awake_secs : undefined,
              );
              setAwakeRemainingSec(secs);
              if (typeof event.keyword === "string" && event.keyword.trim()) {
                setLastTranscript(event.keyword.trim());
              }
              setLastAction("woke_up");
              setPhase(isOneCommandWake(omniRef.current) ? "capturing" : "awake");
              break;
            }
            case "barge_in":
              if (!event.shadow) {
                setLastAction(event.stage === "listening" ? "barge_listening" : "barge_in");
                setPhase("capturing");
              }
              break;
            case "result":
              processingRef.current = false;
              setLiveTranscript("");
              completedTemplates.delete(Number(event.utter_id));
              if (event.ok === false) {
                const errText = String(event.error ?? "");
                if (!errText.includes("未识别到有效语音内容") && !errText.includes("录音太短")) {
                  notifyRef.current(displayDaemonError(errText));
                }
              } else {
                handleResult(event as unknown as VoiceAudioUploadResult);
              }
              break;
          }
        },
        () => {
          if (remoteMode.current) {
            resetCapture();
            processingRef.current = false;
          }
          remoteMode.current = "";
          setAecTelemetry(null);
        },
        onFrame,
      );
      function onFrame(pcm16: Int16Array, streamed: boolean) {
        if (sessionId.current !== id || !enabledRef.current) return;
        receivedFrames++;
        const input = pcm16;
        let sumSq = 0;
        let peak = 0;
        for (let i = 0; i < input.length; i++) {
          const v = input[i] / 32768;
          sumSq += v * v;
          const a = Math.abs(v);
          if (a > peak) peak = a;
        }
        const rms = Math.sqrt(sumSq / input.length);
        // Hybrid RMS + transient peak energy catches crisp short wake words ("Hi Beni" / "Hey Beni") reliably
        const energy = Math.max(rms, peak * 0.25);

        const now = Date.now();
        if (now - lastUiMeterMs > 75) {
          lastUiMeterMs = now;
          setLevel(Math.min(1, energy * 14));
        }

        if (streamed) {
          if (templates.length) {
            templateFrames.push(pcm16);
            if (templateFrames.length > (localUtterance ? 720 : 21)) templateFrames.shift();
          }
          return;
        }

        // Suppress echo while Beni's speaker is talking so Beni never triggers itself!
        const muteEcho =
          (omniRef.current?.mute_while_speaking ?? true) &&
          (speakingRef.current || now - lastSpeakingAtRef.current < ECHO_GUARD_TAIL_MS);
        if (muteEcho) {
          if (inSpeechRef.current) {
            inSpeechRef.current = false;
            speechBufRef.current = [];
          }
          preRollRef.current = [];
          return;
        }
        if (speakingRef.current) framesDuringReply.current.add(pcm16);

        // Keep capturing continuously even while a previous clip (e.g. "Hi Beni") is uploading!
        const baseThreshold = omniRef.current?.vad_threshold ?? 0.012;
        const effectiveThreshold = Math.max(baseThreshold, Math.min(0.028, noiseFloor * 2.1));

        const oneCommand = isOneCommandWake(omniRef.current);
        if (oneCommand && inSpeechRef.current && now - speechStartMsRef.current >= MAX_ONE_COMMAND_MS) {
          speechBufRef.current = [];
          if (energy >= effectiveThreshold) lastVoiceMsRef.current = now;
          else if (silenceEndsCapture(omniRef.current, lastVoiceMsRef.current, now)) {
            inSpeechRef.current = false;
            setPhase("standby");
            notifyRef.current(oversizedMessage());
          }
          return;
        }
        if (!oneCommand && inSpeechRef.current && now - speechStartMsRef.current >= MAX_SPEECH_MS) {
          void flushUtterance(speechBufRef.current);
          speechBufRef.current = [];
          inSpeechRef.current = false;
        }
        if (energy >= effectiveThreshold) {
          lastVoiceMsRef.current = now;
          if (!inSpeechRef.current) {
            inSpeechRef.current = true;
            speechStartMsRef.current = now;
            speechBufRef.current = [...preRollRef.current, pcm16];
            preRollRef.current = [];
            setPhase(isOneCommandWake(omniRef.current) ? "checking_wake" : "capturing");
          } else {
            speechBufRef.current.push(pcm16);
          }
        } else if (inSpeechRef.current) {
          speechBufRef.current.push(pcm16);
          const durMs = now - speechStartMsRef.current;
          if (silenceEndsCapture(omniRef.current, lastVoiceMsRef.current, now)) {
            const captured = speechBufRef.current;
            speechBufRef.current = [];
            inSpeechRef.current = false;
            if (durMs >= MIN_SPEECH_MS) {
              void flushUtterance(captured);
            } else {
              const rem = Math.ceil(wakeWindow.current.remainingMs(omniRef.current, now) / 1000);
              setPhase(
                (omniRef.current?.wake_mode ?? "wake_word") === "continuous" || rem > 0 ? "awake" : "standby",
              );
            }
          }
        } else {
          // Gently track quiet ambient room floor when idle
          noiseFloor = noiseFloor * 0.96 + rms * 0.04;
          preRollRef.current.push(pcm16);
          if (preRollRef.current.length > PRE_ROLL_CHUNKS) {
            preRollRef.current.shift();
          }
        }
      }
      if (sessionId.current !== id) {
        socket.close();
        return;
      }
      socketRef.current = socket;
      const processor = await captureNode(ctx, socket.accept, socket.port);
      if (sessionId.current !== id) {
        processor.disconnect();
        return;
      }
      procRef.current = processor;

      // Connect through muted gain node so ScriptProcessor runs without local speaker feedback
      const silentGain = ctx.createGain();
      silentGain.gain.value = 0;
      source.connect(processor);
      processor.connect(silentGain);
      silentGain.connect(ctx.destination);

      // Guard against Bluetooth HFP AudioContext(16kHz) graph stalls in WebKit/Safari:
      // if AudioContext is running yet emits zero frames for 2.5s, retry once at native hardware rate.
      if (!startOpts?.forceDefaultRate) {
        if (frameWatchdogRef.current !== null) window.clearTimeout(frameWatchdogRef.current);
        frameWatchdogRef.current = window.setTimeout(() => {
          frameWatchdogRef.current = null;
          if (
            sessionId.current === id &&
            enabledRef.current &&
            ctx.state === "running" &&
            receivedFrames === 0
          ) {
            stopInternal({ preserveAwake: true, keepSwitchTimer: true });
            void startRef.current?.({ silent: true, forceDefaultRate: true });
          }
        }, 2500);
      }

      const transportTag =
        opened.transport === "bluetooth" || opened.transport === "usb" || opened.transport === "virtual"
          ? `（${transportBadgeText(opened.transport)}）`
          : "";
      const wakeList = (omniRef.current?.wake_words ?? ["Beni", "班尼"]).slice(0, 3).join(" / ");
      if (opened.fallbackReason) {
        notifyRef.current(opened.fallbackReason);
      } else if (startOpts?.switchNotice) {
        notifyRef.current(fmt("已切换收音麦克风：{0}{1}", "Recording microphone switched to {0}{1}", opened.label, transportTag));
      } else if (!silent) {
        notifyRef.current(
          initMode === "continuous"
            ? fmt("全免提连续语音已开启（{0}{1}）：直接说话停顿即发指令", "Continuous hands-free voice is on ({0}{1}). Pause after speaking to send a command.", opened.label, transportTag)
            : fmt("免提唤醒已开启（{0}{1}）：直接喊「{2}」即可下发语音指令", "Hands-free wake is on ({0}{1}). Say “{2}” to give a voice command.", opened.label, transportTag, wakeList),
        );
      }
    } catch (e) {
      if (sessionId.current !== id) return;
      stopInternal();
      if (!silent) {
        notifyRef.current(fmt("无法开启免提麦克风: {0}", "Could not enable hands-free microphone: {0}", (e as Error).message));
      }
    }
  }, [flushUtterance, handleResult, opts.demoMode, stopInternal]);
  startRef.current = start;

  // Automatically stop hands-free microphone capture whenever no robot is connected,
  // so idle devices in the same room never overhear or respond while disconnected.
  const prevConnectedRef = useRef(opts.connected);
  useEffect(() => {
    const wasConnected = prevConnectedRef.current;
    prevConnectedRef.current = opts.connected;
    if (!opts.connected) {
      autoStartDoneRef.current = false;
      if (enabledRef.current) {
        stop();
        if (wasConnected) {
          notifyRef.current(t("机器人已断开，已自动关闭免提语音监听", "Robot disconnected. Hands-free listening is off."));
        }
      }
    }
  }, [opts.connected, stop]);

  // Auto-enable hands-free wake ONLY while a robot is connected (unless the user explicitly turned it off)
  useEffect(() => {
    if (opts.demoMode || !opts.connected) {
      autoStartDoneRef.current = false;
      return;
    }
    if (!opts.omni || autoStartDoneRef.current) return;
    autoStartDoneRef.current = true;
    if (readHandsFreePref() && !enabledRef.current) {
      void start({ silent: true });
    }
  }, [opts.demoMode, opts.connected, opts.omni, start]);

  // Hot-switch active hands-free microphone when user selects another mic, plugs/pairs a Bluetooth
  // mic, or changes macOS/iOS default audio input.
  useEffect(() => {
    return subscribeAudioInputChanges((reason) => {
      if (reason === "active" || !enabledRef.current || !connectedRef.current) return;
      const { devices, preference } = getAudioInputSnapshot();
      const { target } = resolveTargetAudioInput(devices, preference);
      const currentLabel = activeDeviceLabelRef.current;

      if (reason === "preference") {
        // Explicit user mic selection in UI -> switch immediately unless already on that exact device
        if (target && currentLabel && labelsMatch(target.label, currentLabel)) {
          return;
        }
        if (switchTimerRef.current !== null) window.clearTimeout(switchTimerRef.current);
        switchTimerRef.current = window.setTimeout(() => {
          switchTimerRef.current = null;
          if (!enabledRef.current || !connectedRef.current) return;
          stopInternal({ preserveAwake: true, keepSwitchTimer: true });
          void start({ silent: true, switchNotice: true });
        }, 80);
        return;
      }

      // OS device plug/unplug or default input change -> only switch if resolved target actually changed!
      if (!target || !target.label) return;
      if (currentLabel && labelsMatch(target.label, currentLabel)) return;

      if (switchTimerRef.current !== null) window.clearTimeout(switchTimerRef.current);
      switchTimerRef.current = window.setTimeout(() => {
        switchTimerRef.current = null;
        if (!enabledRef.current || !connectedRef.current) return;
        const latest = getAudioInputSnapshot();
        const latestResolved = resolveTargetAudioInput(latest.devices, latest.preference);
        if (
          latestResolved.target &&
          activeDeviceLabelRef.current &&
          labelsMatch(latestResolved.target.label, activeDeviceLabelRef.current)
        ) {
          return;
        }
        stopInternal({ preserveAwake: true, keepSwitchTimer: true });
        void start({ silent: true, switchNotice: true });
      }, 380);
    });
  }, [start, stopInternal]);

  const prevAudioCfgRef = useRef<{ barge?: string; wake?: string; single: boolean; role?: UiRole } | null>(null);
  useEffect(() => {
    const next = {
      barge: opts.omni?.barge_in_mode,
      wake: opts.omni?.wake_mode,
      single: isOneCommandWake(opts.omni),
      role: opts.role,
    };
    const prev = prevAudioCfgRef.current;
    prevAudioCfgRef.current = next;
    if (
      prev &&
      enabledRef.current &&
      (prev.barge !== next.barge || prev.wake !== next.wake || prev.single !== next.single || prev.role !== next.role)
    ) {
      stop();
      void start({ silent: true });
    }
  }, [opts.omni?.barge_in_mode, opts.omni?.wake_mode, opts.omni?.awake_window_secs, opts.role, start, stop]);

  const toggle = useCallback(async () => {
    if (enabledRef.current && awaitingGestureRef.current && audioCtxRef.current) {
      try {
        await audioCtxRef.current.resume();
        if (audioCtxRef.current.state === "running") {
          gestureCleanupRef.current?.();
          gestureCleanupRef.current = null;
          awaitingGestureRef.current = false;
          setAwaitingGesture(false);
          notifyRef.current(t("免提语音麦克风已激活", "Hands-free microphone activated"));
        }
      } catch {
        // fall through
      }
      return;
    }
    if (enabledRef.current) {
      writeHandsFreePref(false);
      stop();
      notifyRef.current(t("已关闭免提语音监听", "Hands-free listening turned off"));
    } else {
      if (!connectedRef.current) {
        notifyRef.current(t("请先连接机器人再开启免提语音监听", "Connect the robot before enabling hands-free listening"));
        return;
      }
      writeHandsFreePref(true);
      await start({ silent: false });
    }
  }, [start, stop]);

  let playbackStopHint = "";
  if (
    opts.beniSpeaking && enabled && !awaitingGesture && phase !== "muted_echo" &&
    opts.omni?.barge_in_mode === "on" && aecTelemetry?.aec_mode === "full_duplex"
  ) {
    const aec = aecTelemetry;
    const suppression = Math.max(aec.erle_db, aec.suppression_db ?? 0);
    if (aec.dtd_state === "Barge") {
      playbackStopHint = t("正在听是否要停止播报…", "Listening for a stop command…");
    } else if (
      phase !== "capturing" && phase !== "processing" &&
      ((aec.delay_locked && suppression >= 8) || aec.nl_ready) &&
      ["Idle", "FarSingle", "NearCand", "EchoTail", "OnsetBlank"].includes(aec.dtd_state)
    ) {
      playbackStopHint = t("可说「别说了」", "Say “Stop talking”");
    }
  }
  return {
    connected: opts.connected,
    enabled,
    awaitingGesture,
    phase,
    level,
    awakeRemainingSec,
    aecTelemetry,
    playbackStopHint,
    startTrackedRecording,
    liveTranscript,
    lastTranscript,
    lastAction,
    lastSpeakerName,
    lastSpeakerRole,
    lastSpeakerScore,
    lastSpeakerMatched,
    lastGatekeeperAction,
    lastGatekeeperReason,
    lastGatekeeperTone,
    lastGatekeeperLatencyMs,
    lastMailboxQueued,
    lastMailboxPendingCount,
    lastMailboxPreempted,
    activeDeviceLabel,
    activeDeviceTransport,
    toggle,
    stop,
  };
}
