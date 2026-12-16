import React, { useEffect, useRef, useState } from "react";
import { apiRequest, type DshConsoleModel, type DshConsoleOptions, type OmniPublicStatus, type SystemVoiceStatus, type UiRole } from "../api";
import { fmt, getLanguage, t } from "../i18n";

type AccountState = "unavailable" | "disconnected" | "pending" | "connected" | "failed" | "conflict";
type AccountStatus = { state: AccountState; url?: string; error?: string };
type GptModel = Omit<DshConsoleModel, "provider" | "providerName">;
type EligibleModels = { models: GptModel[]; unsupported?: { id: string; name: string }[]; error?: string };
type AccountAction = "status" | "start" | "cancel" | "disconnect";

const ACCOUNT_PATH = "/api/dsh/console/chatgpt";
const OPTIONS_PATH = "/api/dsh/console/options";

function signInUrl(value?: string): string | undefined {
  if (!value) return;
  try {
    const url = new URL(value);
    if (url.protocol === "https:" && url.origin === "https://auth.openai.com" && !url.username && !url.password) return url.href;
  } catch {
    // A response without a complete OpenAI URL cannot open a sign-in page.
  }
}

function accountError(e: unknown, fallback = t("操作失败，请重试。", "The request failed. Try again.")) {
  const message = e instanceof Error ? e.message : String(e);
  const known: Record<string, string> = {
    "Open the local dashboard to manage ChatGPT.": t("请在运行 OhMyBeni 的电脑上打开本机控制台。", "Open the local dashboard on the computer running OhMyBeni."),
    "Debug role required": t("请切换到调试模式。", "Switch to Debug."),
    "ChatGPT sign-in timed out. Start again.": t("登录已超时，请重新开始。", "Sign-in timed out. Start again."),
    "ChatGPT sign-in cancelled.": t("登录已取消。", "Sign-in cancelled."),
    "ChatGPT sign-in failed. Try again on the computer running OhMyBeni.": t("请在运行 OhMyBeni 的电脑上重新登录。", "Try signing in again on the computer running OhMyBeni."),
    "OhMyBeni could not open the local sign-in callback on port 1455. Cancel any other sign-in and try again.": t("无法打开本机登录回调端口 1455。请取消其他正在进行的登录后再试。", "Port 1455 is unavailable. Cancel any other sign-in and retry."),
    "The harness could not reach OpenAI to finish sign-in. Check its network and proxy settings.": t("DSH 无法连接 OpenAI 完成登录。请检查 DSH 的网络和代理设置。", "DSH couldn’t reach OpenAI to finish sign-in. Check its network and proxy settings."),
    "The token exchange returned HTTP 403. Check account and network access, then try again.": t("OpenAI 拒绝了 DSH 的令牌请求（HTTP 403）。请检查账号权限和网络设置后重试。", "OpenAI refused the token request (HTTP 403). Check your account and network access."),
    "The ChatGPT token exchange failed. Start sign-in again.": t("浏览器已返回，但 DSH 换取令牌失败。请重新登录。", "The browser returned, but DSH couldn’t obtain a token. Start sign-in again."),
    "This account did not grant ChatGPT plan access. Check the selected account and its permissions.": t("当前账号未授权使用 ChatGPT 套餐。请检查所选账号和权限。", "ChatGPT plan access wasn’t granted. Check the selected account and its permissions."),
    "Sign-in succeeded, but the harness could not save the account. Check its credential store and try again.": t("登录成功，但 DSH 无法保存账号。请检查本机凭据库后重试。", "Sign-in succeeded, but DSH couldn’t save the account. Check its credential store."),
    "Could not disconnect the ChatGPT account.": t("无法退出 ChatGPT 账号，请重试。", "Could not disconnect the account. Try again."),
    "Could not load the models available to this ChatGPT account.": t("无法读取此账号的模型，请刷新列表。", "Could not load your account’s models. Refresh the list."),
    "ChatGPT account operation failed.": t("账号操作失败，请重新检查登录状态。", "Account request failed. Check sign-in and retry."),
    "Check ChatGPT sign-in and model selection.": t("请检查 ChatGPT 登录状态和所选模型。", "Check ChatGPT sign-in and model selection."),
  };
  if (Object.hasOwn(known, message)) return known[message];
  // UI validation errors already use the selected language. Avoid rendering provider or proxy diagnostics here.
  if (/[\p{Script=Han}]/u.test(message) && getLanguage() === "zh") return message;
  if (getLanguage() === "en" && !/https?:|[\p{Script=Han}]/u.test(message)) return message;
  return fallback;
}

function accountRequest(action: AccountAction, role: UiRole) {
  return apiRequest<AccountStatus>(ACCOUNT_PATH, { method: "POST", role, body: { action } });
}

interface Props {
  role: UiRole;
  demoMode: boolean;
  omni: OmniPublicStatus | null;
  onOmniChange: (config: OmniPublicStatus) => void;
  onVerified?: (verified: boolean) => void;
}

export function ChatGptAccountCard({ role, demoMode, omni, onOmniChange, onVerified }: Props) {
  const [account, setAccount] = useState<AccountStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [feedback, setFeedback] = useState("");
  const [models, setModels] = useState<GptModel[]>([]);
  const [unsupported, setUnsupported] = useState<string[]>([]);
  const [selected, setSelected] = useState("");
  const [sessionModel, setSessionModel] = useState("");
  const [modelError, setModelError] = useState("");
  const [catalogRefresh, setCatalogRefresh] = useState(0);
  const [localSpeech, setLocalSpeech] = useState<SystemVoiceStatus | null>(null);
  const canUseLocalSpeech = localSpeech?.system_asr_available && localSpeech.system_tts_available;
  const generation = useRef(0);
  const pending = account?.state === "pending";
  const disabled = role !== "debug" || demoMode || busy;
  const ready = account?.state === "connected";
  const workerModel = omni?.voice_architecture === "asr_worker_tts" && omni.worker_provider === "openai" ? omni.worker_model : "";
  const active = ready && Boolean(workerModel) && sessionModel === workerModel;
  useEffect(() => {
    const id = ++generation.current;
    if (demoMode || role !== "debug") {
      setAccount({ state: "unavailable" });
    } else {
      setAccount(null);
      accountRequest("status", role).then(next => {
        if (generation.current === id) setAccount({ ...next, url: next.state === "pending" ? signInUrl(next.url) : undefined });
      }).catch(e => {
        if (generation.current === id) setAccount({ state: "unavailable", error: accountError(e) });
      });
    }
    return () => { ++generation.current; };
  }, [role, demoMode]);

  useEffect(() => {
    if (!pending || busy || demoMode || role !== "debug") return;
    let closed = false;
    const id = generation.current;
    let timer: number;
    const poll = async () => {
      try {
        const next = await accountRequest("status", role);
        if (closed || generation.current !== id) return;
        setAccount(prev => ({ ...next, url: next.state === "pending" ? signInUrl(next.url) ?? prev?.url : undefined }));
        setFeedback("");
        if (next.state !== "pending") return;
      } catch (e) {
        if (closed || generation.current !== id) return;
        setFeedback(accountError(e));
      }
      timer = window.setTimeout(poll, 1800);
    };
    timer = window.setTimeout(poll, 1800);
    return () => { closed = true; window.clearTimeout(timer); };
  }, [pending, busy, role, demoMode]);

  useEffect(() => {
    let closed = false;
    setModels([]);
    setUnsupported([]);
    setModelError("");
    setSessionModel("");
    if (!ready || demoMode || role !== "debug") return;
    Promise.all([
      apiRequest<EligibleModels>(ACCOUNT_PATH, { role, method: "POST", body: { action: "models" } }),
      apiRequest<DshConsoleOptions>(OPTIONS_PATH, { role }).catch(() => null),
    ]).then(([result, options]) => {
      if (closed) return;
      const list = result.models ?? [];
      const missing = (result.unsupported ?? []).map(model => model.name || model.id);
      const current = options?.model?.provider === "openai" ? options.model.model ?? "" : "";
      setSessionModel(current);
      setModels(list);
      setUnsupported(missing);
      const preferred = [current, workerModel, "gpt-5.4-mini"].find(id => list.some(m => m.id === id));
      setSelected(preferred ?? list[0]?.id ?? "");
      if (result.error) setModelError(accountError(result.error, t("无法读取模型，请刷新列表。", "Could not load models. Refresh the list.")));
      else if (!list.length && !missing.length) setModelError(t("此账号当前没有可用的 GPT 模型。", "No GPT models are available for this account."));
    }).catch(e => { if (!closed) setModelError(accountError(e, t("无法读取模型，请刷新列表。", "Could not load models. Refresh the list."))); });
    return () => { closed = true; };
  }, [ready, role, demoMode, catalogRefresh, workerModel]);

  useEffect(() => {
    let closed = false;
    setLocalSpeech(null);
    if (!ready || role !== "debug" || demoMode) return;
    apiRequest<{ data: SystemVoiceStatus }>("/api/voice/system", { role }).then(({ data }) => {
      if (!closed) setLocalSpeech(data);
    }).catch(() => {});
    return () => { closed = true; };
  }, [ready, role, demoMode]);

  useEffect(() => {
    onVerified?.(active && models.some(m => m.id === workerModel));
  }, [onVerified, active, workerModel, models]);

  async function action(command: AccountAction) {
    if (disabled) return;
    const id = ++generation.current;
    setBusy(true);
    setFeedback("");
    try {
      const next = await accountRequest(command, role);
      if (id !== generation.current) return;
      const url = next.state === "pending" ? signInUrl(next.url) : undefined;
      setAccount({ ...next, url });
      if (command === "start" && url) window.open(url, "_blank", "noopener,noreferrer");
    } catch (e) {
      setFeedback(accountError(e));
    } finally {
      setBusy(false);
    }
  }

  async function useGpt() {
    if (disabled || !ready) return;
    setBusy(true);
    setFeedback("");
    try {
      const model = models.find(m => m.id === selected);
      if (!model) return;
      const current = await accountRequest("status", role);
      if (current.state !== "connected") {
        setAccount({ ...current, url: current.state === "pending" ? signInUrl(current.url) : undefined });
        throw new Error(t("ChatGPT 账号状态已更改，请检查登录状态后重试。", "Your ChatGPT account status changed. Check sign-in and retry."));
      }
      const effort = ["low", model.defaultEffort, "off", "high", "max"].find(id =>
        id && ["low", "off", "high", "max"].includes(id) && model.efforts.some(e => e.id === id));
      const { data } = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", {
        method: "POST", role,
        body: {
          worker_provider: "openai", worker_model: model.id,
          ...(effort ? { worker_reasoning_effort: effort } : {}),
          voice_architecture: "asr_worker_tts", gatekeeper_backend: "deterministic_only",
        },
      });
      onOmniChange(data);
      const after = await apiRequest<DshConsoleOptions>(OPTIONS_PATH, { role });
      if (data.voice_architecture !== "asr_worker_tts" || data.gatekeeper_backend !== "deterministic_only" ||
          data.worker_provider !== "openai" || data.worker_model !== model.id ||
          after.model?.provider !== "openai" || after.model.model !== model.id) {
        throw new Error(t("配置已提交，但当前会话尚未确认切换。请检查 Agent 控制台中的模型后重试。", "Settings were submitted, but the active session did not confirm the model. Check the Agent console and retry."));
      }
      setSessionModel(model.id);
      setFeedback(fmt("当前会话和 Beni 语音助手已使用 {0}。", "The current session and Beni’s voice assistant now use {0}.", model.id));
    } catch (e) {
      setFeedback(accountError(e));
    } finally {
      setBusy(false);
    }
  }

  async function useLocalSpeech() {
    if (disabled || !canUseLocalSpeech) return;
    setBusy(true);
    setFeedback("");
    try {
      const settings = await apiRequest<{ data: { language: string } }>("/api/settings/language", { role });
      if (settings.data.language !== getLanguage()) throw new Error(t("对话语言已在另一设备上更改，请刷新后再试。", "The conversation language changed on another device. Reload and try again."));
      const { data } = await apiRequest<{ data: OmniPublicStatus }>("/api/omni/config", {
        method: "POST", role, body: { asr_provider: "system", tts_provider: "system" },
      });
      onOmniChange(data);
      if (data.asr_provider !== "system" || data.tts_provider !== "system") throw new Error(t("本地语音设置尚未生效。", "Local speech settings were not confirmed."));
      window.__OHMYBENI_NATIVE__?.setSystemVoicePrefs?.({ useSystemTts: true, useSystemAsr: true });
      setFeedback(t("已启用本地中文语音识别和朗读。", "Local English speech recognition and playback are enabled."));
    } catch (e) {
      setFeedback(accountError(e));
    } finally {
      setBusy(false);
    }
  }

  const status = {
    unavailable: t("不可用", "Unavailable"), disconnected: t("未登录", "Signed out"),
    pending: t("等待浏览器登录", "Waiting for browser sign-in"), connected: t("已登录", "Signed in"),
    failed: t("登录失败", "Sign-in failed"), conflict: t("凭据冲突", "Credential conflict"),
  };

  const usingGpt = Boolean(workerModel || sessionModel);
  let description = t("在本机授权使用 ChatGPT 套餐额度。登录凭据保存在本机 DSH 凭据库中。", "Sign in on this computer to use your ChatGPT plan. DSH saves the connection in its local credential store.");
  if (ready) {
    description = t("使用 GPT 后，当前会话和语音助手的对话内容将发给 OpenAI，语音筛选改用本地规则。语音识别和朗读可单独设置。", "With GPT, Beni sends conversation context to OpenAI and filters voice input using local rules. Speech recognition and playback keep their current settings.");
  } else if (pending) {
    description = t("在浏览器中完成授权，然后返回此处。等到显示「已登录」后再选择模型。", "Authorize in your browser, then return here. Wait for “Signed in” before selecting a model.");
  } else if (account?.state === "unavailable") {
    description = role !== "debug" ? t("切换到调试模式即可管理账号。", "Switch to Debug to manage this account.")
      : t("请在运行 OhMyBeni 的电脑上打开本机控制台，并启动托管的 DeepSeek Harness。", "Open the local dashboard on the computer running OhMyBeni and start managed DeepSeek Harness.");
  } else if (account?.state === "conflict") {
    description = t("DSH 中已有其他 OpenAI 凭据或服务。请先查看 DSH 的模型设置。", "DSH already has an OpenAI provider or credential. Review it in DSH Models, then check again.");
  } else if (account?.state === "failed" && account.error) {
    description = accountError(account.error, t("请在本机重新登录 ChatGPT。", "Sign in to ChatGPT again on this computer."));
  }

  return (
    <section className="settings-key-card chatgpt-account" aria-label={t("ChatGPT 账号", "ChatGPT account")}>
      <div className="chatgpt-account-header">
        <strong>{t("ChatGPT 账号", "ChatGPT account")}</strong>
        <span role="status" className={ready ? "chatgpt-account-connected" : "muted"}>
          {account ? status[account.state] : t("正在检查…", "Checking…")}
        </span>
      </div>
      <p className="text-sm muted">{description}</p>

      {ready ? <>
        <div className="chatgpt-account-controls">
          {!models.length && !unsupported.length && !modelError && <span className="text-sm muted" role="status">{t("正在读取模型…", "Loading models…")}</span>}
          {models.length > 0 && <label className="chatgpt-account-model">
            <span className="field-label">{t("GPT 模型", "GPT model")}</span>
            <select value={selected} disabled={disabled} onChange={e => setSelected(e.target.value)}>
              {models.map(m => <option key={m.id} value={m.id}>{m.name || m.id}</option>)}
            </select>
          </label>}
          <button type="button" className="btn btn-sm btn-primary" disabled={disabled || !models.length || !selected}
            onClick={() => void useGpt()}>{t("使用 GPT", "Use GPT")}</button>
          <button type="button" className="btn btn-sm btn-ghost" disabled={disabled}
            onClick={() => setCatalogRefresh(i => i + 1)}>{t("刷新模型", "Refresh models")}</button>
        </div>
        {active && <p className="text-xs muted">{fmt("Beni 正在使用 {0}", "Beni is using {0}", workerModel)}</p>}
        {modelError && <p className="text-sm" role="status">{modelError}</p>}
        {unsupported.length > 0 && <p className="text-sm muted" role="status">
          {fmt("账号可用的 {0} 尚未收录在本机 DSH 模型列表中。请更新 DSH 的模型库后刷新。", "Your account includes {0}. Update the local DSH model catalog, then refresh the list to use it.", unsupported.join(t("、", ", ")))}
        </p>}
        {localSpeech && !canUseLocalSpeech && (
          <p className="text-xs muted">
            {!localSpeech.system_asr_available
              ? t("本机暂不支持当前语言的离线识别。请检查系统语音模型，或在设置中选择其他语音识别服务。",
                  "Offline recognition is unavailable for this language. Check installed speech models or choose another speech provider in Settings.")
              : t("本机语音合成不可用，请在设置中选择其他朗读服务。",
                  "Local speech synthesis is unavailable. Choose another voice provider in Settings.")}
          </p>
        )}
        <div className="chatgpt-account-actions">
          {canUseLocalSpeech && (omni?.tts_provider === "system" && omni.asr_provider === "system"
            ? <span className="text-sm chatgpt-account-connected">{t("本地语音已启用", "Local speech enabled")}</span>
            : <button type="button" className="btn btn-sm" disabled={disabled} onClick={() => void useLocalSpeech()}>{t("使用本地语音", "Use local speech")}</button>)}
          <button type="button" className="btn btn-sm btn-ghost" disabled={disabled}
            onClick={() => void action("disconnect")}>{t("退出 ChatGPT 账号", "Disconnect ChatGPT account")}</button>
        </div>
        {usingGpt && <p className="text-xs muted">{t("要在退出后继续对话，请先切换到其他模型服务。", "To keep chatting after disconnecting, switch to another provider first.")}</p>}
      </> : <div className="chatgpt-account-actions">
        {(account?.state === "disconnected" || account?.state === "failed") &&
          <button type="button" className="btn btn-sm btn-primary" disabled={disabled} onClick={() => void action("start")}>{t("使用 ChatGPT 登录", "Sign in with ChatGPT")}</button>}
        {pending && <>
          {account?.url
            ? <a className="btn btn-sm btn-primary" href={account.url} target="_blank" rel="noopener noreferrer">{t("打开 OpenAI 登录页面", "Open OpenAI sign-in page")}</a>
            : <button type="button" className="btn btn-sm btn-primary" disabled={disabled} onClick={() => void action("start")}>{t("继续登录", "Resume sign-in")}</button>}
          <button type="button" className="btn btn-sm" disabled={disabled} onClick={() => void action("cancel")}>{t("取消登录", "Cancel sign-in")}</button>
        </>}
        {(account?.state === "unavailable" || account?.state === "conflict") && !demoMode && role === "debug" &&
          <button type="button" className="btn btn-sm" disabled={disabled} onClick={() => void action("status")}>{t("重新检查", "Check again")}</button>}
      </div>}
      {feedback && <p className="text-sm" role="status">{feedback}</p>}
    </section>
  );
}
