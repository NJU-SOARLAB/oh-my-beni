/**
 * Scoped DSH Web Client Display & Debug Panel for MONDO Beni.
 *
 * Design Rule (RFC PR-6 + User Directive):
 * - Voice interaction is the first-class citizen; this DSH panel is for live status display,
 *   guardian supervision (E-Stop / Resume), and jumping to the full SDK Debug Dashboard.
 * - Zero global CSS mutation (all styling scoped inline or under `.ohmybeni-dsh-panel`).
 */

export interface BeniPanelState {
  connected: boolean;
  daemonHttpUrl: string;
  mode: string;
  batterySoc?: number | null;
  speaking?: boolean;
  ledPreset?: string;
}

export async function fetchBeniPanelState(baseUrl = "/api/ohmybeni"): Promise<BeniPanelState> {
  const res = await fetch(`${baseUrl}/state`);
  const json = (await res.json()) as {
    connected?: boolean;
    daemonHttpUrl?: string;
    state?: { mode?: string; digest?: Record<string, unknown> };
  };
  const digest = json.state?.digest ?? {};
  return {
    connected: Boolean(json.connected),
    daemonHttpUrl: json.daemonHttpUrl ?? "http://127.0.0.1:8765",
    mode: json.state?.mode ?? "OFFLINE",
    batterySoc: typeof digest.battery_soc === "number" ? digest.battery_soc : null,
    speaking: Boolean(digest.speaking),
    ledPreset: typeof digest.led_preset === "string" ? digest.led_preset : "idle_breath",
  };
}

export async function triggerBeniPanelStop(baseUrl = "/api/ohmybeni"): Promise<void> {
  await fetch(`${baseUrl}/stop`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ by: "dsh-panel", reason: "DSH Display Panel E-Stop" }),
  });
}

export const panelMetadata = {
  id: "ohmybeni-status-panel",
  title: "Beni Companion Monitor",
  role: "display-and-debug",
  scopedRootClass: "ohmybeni-dsh-panel",
} as const;
