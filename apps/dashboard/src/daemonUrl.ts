const DAEMON_STORAGE_KEY = "ohmybeni_daemon_url";

export function getDaemonBaseUrl(): string {
  try {
    const params = new URLSearchParams(window.location.search);
    const q = params.get("daemon");
    if (q !== null) {
      return q.replace(/\/+$/, "");
    }
    // Native iOS/macOS/Android/Windows shells always serve Dashboard directly from their own embedded daemon.
    // Ignoring stale localStorage URLs prevents accidental cross-port failures or demoMode fallback.
    const nativePlatform = window.__OHMYBENI_NATIVE__?.platform;
    if (
      nativePlatform === "ios" ||
      nativePlatform === "macos" ||
      nativePlatform === "android" ||
      nativePlatform === "windows"
    ) {
      return "";
    }
    const saved = window.localStorage.getItem(DAEMON_STORAGE_KEY);
    if (saved) return saved.replace(/\/+$/, "");
  } catch {
    // ignore storage errors
  }
  return "";
}

export function setDaemonBaseUrl(url: string): void {
  const clean = url.trim().replace(/\/+$/, "");
  try {
    if (clean) window.localStorage.setItem(DAEMON_STORAGE_KEY, clean);
    else window.localStorage.removeItem(DAEMON_STORAGE_KEY);
  } catch {
    // ignore
  }
}
