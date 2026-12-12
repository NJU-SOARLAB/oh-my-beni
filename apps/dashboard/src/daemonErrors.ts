import { getLanguage } from "./i18n";

// Only daemon-owned diagnostics belong here. Call sites pass error fields, never conversation text.
const messages = new Map<string, string>([
  ["仅 debug 角色可修改人设 SOUL.md 与称呼配置", "Switch to Debug to edit SOUL.md or the robot name."],
  ["仅 debug 角色可修改配对凭据与机器人 IP 配置", "Switch to Debug to change pairing credentials or the robot IP."],
  ["仅调试角色可录制并保存唤醒词校准样本", "Switch to Debug to record and save wake-word calibration samples."],
  ["仅调试角色可修改家庭成员声纹与白名单配置", "Switch to Debug to edit family voiceprints and the allowlist."],
  ["仅调试角色可录入家庭成员声纹样本", "Switch to Debug to enroll family voiceprints."],
  ["仅调试角色可修改家庭成员声纹名称或角色", "Switch to Debug to change a family member’s name or role."],
  ["仅调试角色可删除家庭成员声纹档案", "Switch to Debug to delete a family voiceprint."],
  ["仅 debug 角色可启动或重启 DeepSeek Harness", "Switch to Debug to start or restart DeepSeek Harness."],
  ["仅 debug 角色可停止托管的 DeepSeek Harness", "Switch to Debug to stop managed DeepSeek Harness."],
  ["仅 debug 角色可修改 DeepSeek Harness 配置", "Switch to Debug to edit DeepSeek Harness settings."],
  ["仅 debug 角色可修改语音合成与实时语音配置", "Switch to Debug to edit speech synthesis and realtime voice settings."],
  ["仅 debug 角色可修改听觉守门员与信箱配置", "Switch to Debug to edit the voice gatekeeper and command mailbox."],
  ["仅 debug 角色可清空听觉守门员记录", "Switch to Debug to clear voice gatekeeper history."],
  ["仅 debug 角色可修改 ROS 2 桥接配置", "Switch to Debug to edit ROS 2 bridge settings."],
  ["仅 debug 角色可启动或重启 ROS 2 桥接", "Switch to Debug to start or restart the ROS 2 bridge."],
  ["仅 debug 角色可停止 ROS 2 桥接", "Switch to Debug to stop the ROS 2 bridge."],
  ["local_ip 不能为空", "Enter the robot’s local IPv4 address."],
  ["local_ip 不是有效的 IPv4 地址", "Invalid robot IPv4 address"],
  ["port 不能为 0", "The port must be greater than zero."],
  ["尚未连接机器人，无法切换灯效", "Connect to the robot before changing light effects."],
  ["参数已保存，但重新连接机器人失败", "Settings saved, but the robot could not reconnect"],
  ["安全锁开启中，已限制跳跃（关闭顶栏「安全锁」后可跳跃）", "The safety lock is on. Jumping is disabled until the safety lock in the top bar is released."],

  ["语音识别失败", "Speech recognition failed"],
  ["音频转码 16kHz PCM 失败", "Could not convert the audio to 16 kHz PCM"],
  ["唤醒词录音过短，请清晰说一遍唤醒词", "Wake-word recording too short. Say the wake word clearly once."],
  ["录音太短，请至少说话 0.2 秒", "Recording too short. Speak for at least 0.2 seconds."],
  ["未识别到有效语音内容", "No speech recognized."],
  ["语音识别队列已满", "Speech recognition queue is full."],
  ["请填写家庭成员昵称（如 爸爸 / 妈妈 / 宝宝）", "Enter a nickname for the family member, such as Mom or Dad."],
  ["成员昵称不能超过 24 个字符", "Member nicknames must be 24 characters or fewer."],
  ["未检测到足够清晰的人声，请靠近麦克风清晰朗读 2～3 秒", "No clear speech detected. Move closer to the microphone and speak clearly for 2–3 seconds."],
  ["最多支持录入 16 位家庭成员声纹", "You can enroll up to 16 family members."],
  ["未找到指定家庭成员声纹档案", "Family member voiceprint not found."],
  ["TTS 管理器尚未初始化", "Speech synthesis has not initialized."],
  ["当前未检测到本机系统离线语音识别引擎（需在 macOS/iOS 原生 App 中运行），请切换到 DeepSeek 或其他云端 ASR", "Offline speech recognition requires the macOS or iOS app. Select DeepSeek or another cloud speech provider."],
  ["当前已选择系统离线语音识别（Apple SpeechTranscriber），请在原生客户端执行或切换云端 ASR", "System speech recognition is selected. Use the native app or switch to a cloud speech provider."],
  ["当前宿主未注册系统离线语音识别 (SystemAsrProvider)", "This host has no offline speech recognition provider (SystemAsrProvider)."],
  ["未检测到 DeepSeek API Key", "No DeepSeek API key found."],
  ["未检测到 DeepSeek API Key，请先在「Agent 与大模型」或本页配置 DeepSeek 密钥", "Enter a DeepSeek API key here or in Agent and models."],
  ["未配置 DeepSeek API Key，请先在设置中配置单 Key 或切换系统离线语音识别", "Set the shared DeepSeek API key in Settings or switch to offline system speech recognition."],
  ["阿里云百炼 API Key 未配置", "Model Studio API key is not configured."],
  ["OpenRouter API Key 未配置，请先在「语音合成 → 进阶设置 → OpenRouter 模板」填写密钥", "Enter the OpenRouter API key in Speech synthesis → Advanced settings → OpenRouter."],
  ["未配置 OpenRouter API Key，请在设置中填写或配置 DSH OpenRouter 凭据", "Enter an OpenRouter API key in Settings or configure the DSH OpenRouter credential."],
  ["自定义 TTS 端点 Base URL 未填写，请先在「语音合成 → 进阶设置 → 自定义端点」配置", "Enter a base URL in Speech synthesis → Advanced settings → Custom endpoint."],
  ["不支持的 TTS Provider", "Unsupported speech synthesis provider"],
  ["不支持的 ASR Provider", "Unsupported speech recognition provider"],
  ["ASR 端点 URL 不能为空", "Enter a speech recognition endpoint URL."],
  ["TTS 端点 URL 不能为空", "Enter a speech synthesis endpoint URL."],
  ["无效的 ASR 端点 URL", "Invalid speech recognition endpoint URL"],
  ["无效的 TTS 端点 URL", "Invalid speech synthesis endpoint URL"],
  ["ASR 端点 URL 必须以 http:// 或 https:// 开头", "The speech recognition endpoint must begin with http:// or https://."],
  ["TTS 端点 URL 必须以 http:// 或 https:// 开头", "The speech synthesis endpoint must begin with http:// or https://."],
  ["自定义 ASR 端点请求失败", "Custom speech recognition request failed"],
  ["自定义 ASR 返回非 JSON", "Custom speech recognition endpoint returned invalid JSON"],
  ["DeepSeek ASR 请求失败", "DeepSeek speech recognition request failed"],
  ["DeepSeek ASR 返回非 JSON", "DeepSeek speech recognition returned invalid JSON"],
  ["OpenRouter ASR 请求失败", "OpenRouter speech recognition request failed"],
  ["OpenRouter ASR 返回非 JSON", "OpenRouter speech recognition returned invalid JSON"],
  ["百炼 qwen3-asr-flash HTTP 请求失败", "Model Studio qwen3-asr-flash HTTP request failed"],
  ["百炼 qwen3-asr-flash 返回非 JSON", "Model Studio qwen3-asr-flash returned invalid JSON"],
  ["百炼实时流建连失败", "Could not connect to the Model Studio realtime stream"],
  ["百炼实时流预录推流失败", "Could not send buffered audio to Model Studio"],
  ["百炼实时流提交失败", "Could not submit the Model Studio realtime stream"],
  ["等待百炼实时流终稿超时", "Timed out waiting for the final Model Studio transcript"],
  ["DeepSeek TTS HTTP 请求失败", "DeepSeek speech synthesis request failed"],
  ["读取 DeepSeek TTS PCM 响应失败", "Could not read the DeepSeek PCM response"],
  ["DeepSeek TTS 返回空音频", "DeepSeek speech synthesis returned empty audio"],
  ["Base64 音频解码失败", "Could not decode Base64 audio"],
  ["下载 TTS 音频 URL 失败", "Could not download synthesized audio"],
  ["读取 OpenRouter chat-audio TTS 响应失败", "Could not read the OpenRouter chat-audio response"],
  ["OpenRouter chat-audio PCM Base64 解码失败", "Could not decode OpenRouter chat-audio Base64 PCM"],
  ["OpenRouter chat-audio TTS 返回空音频", "OpenRouter chat-audio returned empty audio"],

  ["DSH Agent 控制台桥接尚未就绪（请先启动托管 DSH）", "The agent console bridge is not ready. Start managed DSH first."],
  ["非法 DSH profile 名称", "Invalid DSH profile name"],
  ["DSH 地址必须以 http:// 或 https:// 开头", "The DSH URL must begin with http:// or https://."],
  ["指定的 dsh 可执行文件不存在或不可执行", "The selected dsh file is missing or is not executable"],
  ["指定的 dsh 可执行文件不可用", "The selected dsh executable is unavailable"],
  ["移动端内嵌 DeepSeek Harness 由 App 原生宿主自动托管；如需连接外部 DSH，请在设置中填写外部地址", "The native app manages embedded DeepSeek Harness. To connect to another DSH instance, enter its URL in Settings."],
  ["未检测到本机 DeepSeek Harness (`dsh`) 可执行文件；请在设置中输入已有 DSH Web 地址或安装 DeepSeek Harness", "No local dsh executable found. Enter an existing DSH web URL in Settings or install DeepSeek Harness."],
  ["执行 scripts/bootstrap_ohmybeni_dsh.mjs 失败", "Could not run scripts/bootstrap_ohmybeni_dsh.mjs"],
  ["启动 DSH 进程失败", "Could not start the DSH process"],
  ["DSH 启动失败", "DSH failed to start"],
  ["DSH 进程监控异常", "DSH process monitor failed"],
  ["连接 DSH 控制台桥接失败", "Could not connect to the DSH console bridge"],
  ["读取 DSH 控制台响应失败", "Could not read the DSH console response"],
  ["消息为空", "Message is empty."],
  ["无法创建会话", "Could not create a session."],
  ["需要 provider 与 model", "Select a provider and model."],
  ["会话不可用", "Session unavailable."],
  ["需要 sessionId", "A session ID is required."],
  ["未找到当前工作区会话", "Session not found in this workspace."],

  ["未配置 OpenRouter 或 Gemini API Key", "Configure an OpenRouter or Gemini API key."],
  ["Gatekeeper JSON 缺少 action 字段", "Gatekeeper JSON is missing the action field."],
  ["未知 Gatekeeper action", "Unknown gatekeeper action"],
  ["ROS_DOMAIN_ID 必须在 0..=232 范围内", "ROS_DOMAIN_ID must be between 0 and 232."],
  ["移动端精简构建不包含本地 ROS 2 DDS 桥接", "The mobile build does not include a local ROS 2 DDS bridge."],
  ["ROS 2 命名空间仅允许字母、数字、下划线与 `/`", "A ROS 2 namespace can contain only letters, numbers, underscores, and slashes."],
  ["ROS 2 节点名仅允许字母、数字与下划线", "A ROS 2 node name can contain only letters, numbers, and underscores."],
  ["最大线速度映射需在 0.1..=3.0 m/s", "Maximum linear speed must be between 0.1 and 3.0 m/s."],
  ["最大角速度映射需在 0.2..=6.0 rad/s", "Maximum angular speed must be between 0.2 and 6.0 rad/s."],
  ["图像发布上限帧率需在 0.5..=30 FPS", "Maximum image frame rate must be between 0.5 and 30 FPS."],
]);

function diagnosticLabel(message: string): string | undefined {
  const label = messages.get(message);
  if (label !== undefined) return label;
  const pairing = /^尚未配置有效配对凭据（(.+)）$/u.exec(message);
  if (pairing) return `No valid pairing credentials configured (${pairing[1]})`;
  const sample = /^有效人声过短（(\d+)ms），请放慢语速清晰读完一整句再试$/u.exec(message);
  if (sample) return `Too little speech detected (${sample[1]} ms). Speak slowly and read a full sentence.`;
  const http = /^(自定义 ASR|百炼 qwen3-asr-flash) HTTP (.+)$/u.exec(message);
  if (http) return `${http[1] === "自定义 ASR" ? "Custom ASR" : "Model Studio qwen3-asr-flash"} HTTP ${http[2]}`;
  const provider = /^(openrouter|custom|OpenRouter chat-audio) TTS 请求失败 \((.+)\)$/u.exec(message);
  if (provider) return `${provider[1]} TTS request failed (${provider[2]})`;
  const gatekeeper = /^(DeepSeek Gatekeeper|Gemini Native Audio|OpenRouter Gemini Audio) (HTTP 请求失败|读取超时|空响应)$/u.exec(message);
  if (gatekeeper) {
    const reason = gatekeeper[2] === "HTTP 请求失败" ? "HTTP request failed"
      : gatekeeper[2] === "读取超时" ? "response timed out" : "returned an empty response";
    return `${gatekeeper[1]} ${reason}`;
  }
  const timeout = /^(DeepSeek Gatekeeper|Gemini Native Audio|OpenRouter Gemini Audio) 超时 \((\d+)ms\)$/u.exec(message);
  if (timeout) return `${timeout[1]} timed out (${timeout[2]} ms)`;
  return undefined;
}

export function displayDaemonError(message: string): string {
  if (getLanguage() !== "en") return message;
  const exact = diagnosticLabel(message);
  if (exact !== undefined) return exact;

  // anyhow appends subsystem diagnostics after ": ". Keep unrecognized details verbatim.
  const separator = message.indexOf(": ");
  if (separator < 0) return message;
  const label = diagnosticLabel(message.slice(0, separator));
  if (label === undefined) return message;
  const detail = message.slice(separator + 2);
  return `${label}: ${diagnosticLabel(detail) ?? detail}`;
}

export class DaemonRequestError extends Error {
  readonly diagnostic: string;

  constructor(error: unknown) {
    const diagnostic = String(error);
    super(displayDaemonError(diagnostic));
    this.diagnostic = diagnostic;
  }
}
