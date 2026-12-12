import React from "react";
import ReactDOM from "react-dom/client";
import "./styles.css";
import { getDaemonBaseUrl } from "./daemonUrl";
import { getLanguage, setLanguage } from "./i18n";

async function startDashboard() {
  // Resolve the robot's shared preference before any module creates localized labels.
  let language = getLanguage();
  const controller = new AbortController();
  const timer = window.setTimeout(() => controller.abort(), 1500);
  try {
    const res = await fetch(getDaemonBaseUrl() + "/api/settings/language", { signal: controller.signal, cache: "no-store" });
    if (res.ok) {
      const { data } = await res.json();
      if (data?.language === "en" || data?.language === "zh") language = data.language;
    }
  } catch {
    // Offline demo and older daemons use the browser preference.
  } finally {
    window.clearTimeout(timer);
  }
  setLanguage(language);
  const { App } = await import("./App");
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode><App /></React.StrictMode>,
  );
}

void startDashboard();
