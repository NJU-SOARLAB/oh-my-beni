# Mondo Beni 双目标定 + SLAM 数据采集与三维重建实操手册

本工具链专为 **Windows 电脑端直连录制 + 手机开热点组网** 设计，数据默认落盘在 D 盘仓库或便携版目录的 `captures/` 下（零 C 盘占用）。

---

## 1. 现场组网（手机只开热点，电脑录数据）

1. 手机开启个人热点（优先 **5 GHz**；若 Beni 仅搜到 2.4 GHz 则开 2.4 GHz）。
2. 用 Mondo App 将 Beni 配网连入手机热点，并在手机热点“已连接设备”里查看 Beni 的新 IP（例如 `192.168.43.xxx`）。
3. Windows 电脑也连上同一个手机热点，启动 `OhMyBeni.exe`（在 `dist-windows\OhMyBeni\Launch-OhMyBeni.bat`）。
4. 打开「设置 → 机器人凭据与 IP」，把 `local_ip` 改成 Beni 在热点下的新 IP（密钥无需重导），确认 `启用双目拼接流 (enable_stereo)` 已勾选，点击连接真机。

---

## 2. 打印标定板（测前 1 分钟）

```powershell
python scripts\slam\generate_calib_board.py --type aprilgrid --out captures\boards
```

- 用 A4 纸 **100% 原始比例（关闭“适应页面”）** 打印 `aprilgrid_6x6_24mm_300dpi.png`，贴在平整硬纸板/亚克力板上；
- 用直尺核对底部黑色刻度条是否为 `100.0 mm`（若有缩放，按实测边长传 `--size-mm`）。

---

## 3. 在电脑端录制两组数据

打开 `OhMyBeni` 顶栏 **「遥测与健康」→「SLAM 与双目标定无损录包」**：

### A. 标定数据（约 45–60 秒）
1. 模式选择 **「双目标定（仅双目 + IMU，高带宽）」**（自动请求 `stream_mask=2` 关主摄，全部带宽留给双目 30 fps），标签填 `aprilgrid`。
2. 点 **「开始标定录包」**，确认卡片出现 `SEI 同步帧数增长` 和 `L/R 曝光差 ~20 μs` 后，手持 Beni 缓慢做 6 自由度运动（前后/左右/上下/俯仰/滚转/偏航，让标定板覆盖视野中心和四角，距离 0.4–1.8 m）。
3. 点 **「停止并落盘」**。

### B. SLAM 跑图数据（室内外到处跑）
1. 模式选择 **「SLAM 跑图（双目 + 主摄 + IMU + 轮速）」**（自动请求 `stream_mask=3`），标签填 `corridor-loop1`。
2. 点 **「开始 SLAM 录包」**，用**物理遥控器**控制 Beni 匀速慢跑（建议闭合回环、起步与结束前各静止 2 秒便于 IMU 零偏收敛）。
3. 观察面板 `双目跳号` 和 `传感丢包` 尽量保持接近 0，跑完点 **「停止并落盘」**。

> 录制内容位于 `captures\slam-YYYYMMDD-HHMMSS-<mode>-<label>\`：
> - `stereo.h265` + `stereo_index.jsonl`（原始双目 H.265 + 纳秒级 `CLOCK_MONOTONIC` SEI）
> - `main.h265` + `main_index.jsonl`（云台主摄 960×720@60fps）
> - `sensors.jsonl`（无损 100 Hz 机身 IMU + 50 Hz 云台 IMU + 50 Hz 7 轴轮腿编码器 + ESKF）
> - `meta.json`（完整几何与采集摘要）

---

## 4. 离线解包 → 双目标定 → 生成深度图与点云

### 第一步：无损解包为标准 EuRoC 格式（切出左右目 + 同步 IMU/轮速）

```powershell
# 解包标定数据
python scripts\slam\unpack_slam_dataset.py `
  --input captures\slam-xxxx-calibration-aprilgrid `
  --out datasets\calib_euroc

# 解包 SLAM 跑图数据
python scripts\slam\unpack_slam_dataset.py `
  --input captures\slam-xxxx-slam-corridor-loop1 `
  --out datasets\slam_euroc
```

### 第二步：双目标定（生成内参、外参基线、极线校验图）

```powershell
# 普通镜头（如发现画面桶形畸变极大 / 鱼眼广角，把 --model pinhole 改为 --model fisheye）
python scripts\slam\calibrate_stereo.py `
  --dataset datasets\calib_euroc\mav0 `
  --board aprilgrid --cols 6 --rows 6 --size-mm 24 --spacing 0.3 `
  --model pinhole `
  --out datasets\calib_euroc\stereo_calib.yaml
```

打开生成的 `datasets\calib_euroc\rectified_check.png`，确认左右图同名特征点严格落在同一条绿色水平极线上，且 `RMS Stereo < 0.5 px`。

### 第三步：生成深度图（16-bit mm PNG）与 3D 点云（`.ply`）

```powershell
python scripts\slam\stereo_depth_pointcloud.py `
  --calib datasets\calib_euroc\stereo_calib.yaml `
  --dataset datasets\slam_euroc\mav0 `
  --out datasets\slam_euroc\depth_out `
  --step 10 --max-frames 30 --export-rectified
```

- `depth_out\depth_vis\*.png`：左目 + 伪彩色深度图对比预览；
- `depth_out\depth_mm\*.png`：标准 16-bit 毫米深度图；
- `depth_out\pointclouds\*.ply`：彩色 3D 点云（可用 CloudCompare / MeshLab / Open3D 直接打开）；
- `depth_out\rectified\`：已极线校正好的左右图与 `intrinsics.json`，可直接送给 FoundationStereo / IGEV-Stereo / CREStereo 跑神经网络高精度深度。
