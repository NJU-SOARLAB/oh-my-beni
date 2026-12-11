import { getLanguage, t } from "./i18n";
import labels from "./registry.en.json";

// Generated from the pinned Beni SDK's English protocol and HMS references.
const topicSummaries: Record<string, string> = labels.topics;
const faultDescriptions: Record<string, string> = labels.faults;

export function topicSummary(topic: { topic: string; summary: string }): string {
  return t(topic.summary, topicSummaries[topic.topic] ?? topic.summary);
}

export function faultDescription(fault: { fault_code: number; description: string }): string {
  const hex = "0x" + fault.fault_code.toString(16).toUpperCase().padStart(8, "0");
  return t(fault.description, faultDescriptions[hex] ?? (fault.description === `未知故障码 (${hex})` ? `Unknown fault code (${hex})` : fault.description));
}

const telemetryLabels: Record<string, string> = {
  "7 轴轮腿与云台关节状态": "Seven wheel, leg, and gimbal joint states",
  "机身 6 轴 IMU 与姿态四元数": "Body six-axis IMU and attitude quaternion",
  "云台 IMU 与朝向四元数": "Gimbal IMU and orientation quaternion",
  "电池电量、电压与温度": "Battery charge, voltage, and temperature",
  "前方障碍距离（米）": "Distance to the obstacle ahead (meters)",
  "机体线速度与角速度": "Body linear and angular velocity",
  "融合 3D 里程计位姿与协方差": "Fused 3D odometry pose and covariance",
  "历史里程计轨迹路径": "Odometry path history",
  "动态坐标变换 (odom → base_link → gimbal_link → camera)": "Dynamic frame transforms (odom → base_link → gimbal_link → camera)",
  "主摄实时 JPEG 图像流": "Live JPEG stream from the main camera",
  "双目实时 JPEG 图像流": "Live JPEG stream from the stereo cameras",
  "HMS 故障、链路、调度与定位诊断": "HMS faults, link, scheduler, and localization diagnostics",
  "14 颗 RGBW 眼灯实时像素": "Live values of the 14 RGBW eye LEDs",
  "姿态、高度、安全锁与任务模式 JSON": "Posture, height, safety lock, and mission mode (JSON)",
  "视觉追踪目标列表 JSON": "Visual tracking target list (JSON)",
  "语音交互实时转写事件 JSON": "Live voice transcript events (JSON)",
  "全量机身综合状态摘要 JSON": "Robot status summary (JSON)",
  "底盘速度指令 (linear.x / angular.z)": "Chassis velocity command (linear.x / angular.z)",
  "云台偏航与俯仰指令 (x=yaw, y=pitch)": "Gimbal yaw and pitch command (x=yaw, y=pitch)",
  "姿态切换 (stand/crouch/stowed 或 JSON)": "Change posture (stand/crouch/stowed or JSON)",
  "机身高度指令 (0..31 或 0..1 归一化)": "Set body height (0–31 or normalized 0–1)",
  "跳跃触发 (受安全锁约束)": "Trigger a jump (subject to the safety lock)",
  "任务模式 (manual/spotlight/follow/dock)": "Set mission mode (manual/spotlight/follow/dock)",
  "锁定视觉目标 ID (-1/255 停止追踪)": "Lock onto a visual target ID (-1 or 255 to stop tracking)",
  "相机与预览控制 (preview_on/stereo/off/photo)": "Camera and preview controls (preview_on/stereo/off/photo)",
  "扬声器 TTS 语音播报": "Play synthesized speech on the speaker",
  "打断当前语音播报": "Interrupt speech playback",
  "下发对话/Agent 语义指令": "Send a conversation or agent command",
  "播放机身内置音效 ID (0/1/...)": "Play a built-in sound by ID (0, 1, …)",
  "切换眼灯灯效预设": "Change eye lighting preset",
  "直写 14 颗 RGBW 眼灯像素": "Set the 14 RGBW eye LED pixels directly",
  "执行陪伴动作 (nod/shake_head/...)": "Perform a companion gesture (nod/shake_head/…)",
  "急停锁定 (仅 true 生效，绝不绕过监护恢复)": "Emergency stop (true triggers the stop; guardian approval required to resume)",
  "切换唯一安全锁 (限制跳跃与 >1 m/s)": "Toggle the safety lock (limits jumping and speeds over 1 m/s)",
  "外部 SLAM/动捕位姿注入融合": "Fuse an external SLAM or motion-capture pose",
  "重置里程计原点": "Reset the odometry origin",
  "机身 IMU (100 Hz)": "Body IMU (100 Hz)",
  "云台 IMU (50 Hz)": "Gimbal IMU (50 Hz)",
  "低频摆动": "Low-frequency sway",
  "中频共振": "Mid-frequency resonance",
  "高频电机": "High-frequency motor vibration",
  "高频抖动": "High-frequency jitter"
};

export function telemetryLabel(label: string): string {
  return t(label, telemetryLabels[label] ?? label);
}

// Localize only diagnostic text produced by the IMU analyzer, preserving all measured values.
export function imuDiagnosis(text: string): string {
  if (getLanguage() !== "en") return text;
  return text
    .replace("采样缓冲中", "Buffering samples")
    .replace("平稳", "Stable")
    .replace("轻微震动", "Mild vibration")
    .replace("震动偏高", "High vibration")
    .replace("加速度 RMS", "acceleration RMS")
    .replace("角速度 RMS", "angular velocity RMS")
    .replace("主峰", "Peak")
    .replace("低频机身摆动", "low-frequency body sway")
    .replace("中频腿部/底盘共振", "mid-frequency leg/chassis resonance")
    .replace("高频电机/齿轮抖动", "high-frequency motor/gear vibration")
    .replace("检测到瞬态冲击", "Transient impact detected")
    .replace("波峰因数", "crest factor")
    .replace("采样率低于标称 100 Hz", "Sample rate below nominal 100 Hz")
    .replace(/([XYZ])轴/g, "$1 axis")
    .replace(/（/g, " (").replace(/）/g, ")").replace(/，/g, ", ");
}
