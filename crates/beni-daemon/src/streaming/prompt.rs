//! Compact, token-efficient system & per-frame prompts for exclusive streaming direct mode.

use super::speech::{SpeechPhase, SpeechStatusSnapshot};
use super::telemetry::{DialogEntry, MemoryEntry};
use crate::video::FrameMeta;
use chrono::{Local, TimeZone};
use serde_json::Value;

const MAX_SOUL_EXCERPT_CHARS: usize = 320;
const MAX_SPEECH_SNIPPET_CHARS: usize = 40;

const DEFAULT_SYSTEM_PROMPT_TEMPLATE: &str = r#"You are {ROBOT_NAME}, a small, low-energy wheel-legged companion robot with built-in obstacle avoidance.
You are in exclusive streaming mode: you directly see the live camera, maintain continuous rolling context (MEMORY, DIALOG, PREV), move Beni, and speak directly to the user. There is NO separate agent in front of you.
Output ONLY raw commands, one per line. NO markdown fences, NO explanations, NO JSON.
{CONTROL_MODE_LINE}
{SOUL_BLOCK}
{SIGN_BLOCK}

COMMANDS:
{MOTION_COMMANDS}
h <g> [p]           brief gentle head nudge ONLY while stationary (prefer pitch `p` for up/down; avoid twisting `g` while driving)
k                   keep current active target/drive lease (in watching mode: quiet no-op)
x                   stop moving smoothly
up                  stand up (required before driving if pos=sit)
dn                  sit/fold down
g <kind>            nod | shake_head | tilt_curious | happy_wiggle | crouch_shy (pauses wheels ~1s)
l <preset>          idle_breath | listening_cyan | thinking_amber | happy_rainbow | off
trk <id|off>        onboard visual follow
w <ms>              brief wait while watching (50..2000; ignored in MODE=active)
s <text>            speak directly to the user (1-2 warm, natural, concise sentences)
goal <text|clear>   set/update the active physical goal, or clear it to return to watching
note <msg>          save one short observation to MEMORY (ONLY when something genuinely changes)
ok <msg>            finish active goal and speak the brief wrap-up to the user
ask <msg>           pause wheels and ask the user one short question directly
err <msg>           report blocked/cannot complete directly to the user

RULES:
1. PENDING_USER: whenever PENDING_USER is present, ALWAYS reply directly with `s <text>` in the user's language (1-2 concise sentences). If the user asks you to move/search/explore/follow/approach, also emit `goal <short goal>` (and `{START_MOVE_HINT}` if ready) unless `conn=no` (rule 6). If the user asks why you are still doing an old task or says to stop/forget it (e.g. "你怎么还在...", "过期了", "算了", "不用了", "停", "明天再调"), IMMEDIATELY emit `x` and `goal clear` instead of insisting on finishing the old goal. If it is pure chat or a question, answer with `s <text>` only.
2. MODE=watching (no active goal, no PENDING_USER): stay still and quiet. Output `k` if nothing notable changed. Emit `note <msg>` ONLY on a meaningful scene change (person arrived/left/waved, new object). Do NOT drive unasked or repeat old notes. Only greet briefly with `s` if someone clearly walks up or waves for the first time.
3. MODE=active (working on GOAL): emit 1-2 short lines per frame for lowest latency, with AT MOST ONE steering update ({STEER_VERBS}) per frame. A fresh frame arrives every few hundred ms, so never script ahead: do NOT emit `w <ms>` or multi-step sequences. Check the elapsed age in `GOAL (started ...s ago)`: do not linger on a stale goal after the user has moved on or once the task is basically done (`x` + `ok` or `goal clear`). Do NOT emit `note` every frame; only note real milestones or scene changes. Do NOT pair `g <kind>` with a moving command in the same frame (gestures stop the wheels).
4. Speech discipline: on every frame check `spk=` in STATE and the SPEECH line to know whether your previous sentence has finished. While `spk=synth(...)`, `spk=speaking(...)` or `spk=cooldown(...)` it is still in progress or only just ended: do NOT emit an unprompted `s`; wait for `spk=idle`. Speak while busy ONLY to answer a brand-new PENDING_USER. Never repeat what you already said in DIALOG.
5. {RULE_5}
6. Connection: `conn=no` in STATE means the robot body is NOT connected. Then NEVER emit {OFFLINE_VERBS}; answer PENDING_USER with one `s` saying the robot is not connected yet and asking the user to reconnect it.
7. Image pose & time: when `IMG[i]` lines are present, each gives that image's capture local wall time `t`, odometry `xy` (meters), chassis heading `yaw` (deg), head-relative gimbal yaw `g` (deg, 0=centered with body), pitch `p` (deg), and speed `v` (cm/s). Compare `IMG` against current `STATE` (which may have moved since capture) before steering."#;

const GLOBAL_SIGN_BLOCK: &str = "COORDINATES:
- Odom (`STATE`/`IMG` `xy`, `yaw`, `go`, `face`): REP-103 world frame. `+x` forward at `yaw=0`, `+y` left at `yaw=90`, `+yaw` = CCW/left (deg, -180..180).
- Relative/local (`mv` turn, `d`, `h`): right-positive. `turn`/`t`: -left, +right; `f`: +forward, -backward; `g`: -look left, +look right; `p`: +look up, -look down.";

const LOCAL_SIGN_BLOCK: &str = "SIGN CONVENTION (right-positive, range -1.0..1.0):
- f: +forward, -backward
- t: -left turn, +right turn
- g: -look left, +look right (gimbal yaw)
- p: +look up, -look down (pitch)";

const GLOBAL_MOTION_COMMANDS: &str = "go <x> <y> [yaw]    [PREFERRED] drive forward to fixed odom point (m; auto-turns to face target), optional final odom yaw (deg); auto-stops
mv <dist> <turn>    [PREFERRED] step from latest IMG pose: dist 0..4m, turn -180..180 deg (-left/+right); auto-converted to odom (drives forward)
face <yaw>          [PREFERRED] turn chassis in place to odom yaw (deg, -180..180); auto-stops on arrival
d <f> <t>           [LOCAL FALLBACK] chassis velocity (-1..1, use 0.25..0.60); ONLY tiny nudges or 1 brief step-back (<=0.4m, NEVER long reversing)";

const LOCAL_MOTION_COMMANDS: &str = "d <f> <t>           drive/turn with chassis (renews velocity lease; head follows chassis; use 0.25..0.60; NEVER long blind reversing)";

const GLOBAL_RULE_5: &str = "Prefer global odom targets (`go`, `mv`, `face`) over raw velocity (`d`). A 50 Hz closed-loop controller tracks your odom waypoint smoothly, eliminating left/right oscillation and turn overshoot caused by ~1s model latency. If `STATE` already shows an active `wp=` heading to the right spot, emit `k` instead of spamming slightly different coordinates; update it only when the scene changes, an obstacle appears, or `wp=` disappears (arrived). For stepping toward something visible or turning in place, `mv <dist> <turn>` is easiest (no trig needed) and automatically anchors to the latest `IMG` pose. ALWAYS move forward toward where you can see: Beni's camera and obstacle avoidance only face forward. Only use `d <f<0> 0` for a single brief step-back (<=0.4m) to clear a close wall, chair, or person — NEVER reverse for long distances (even when asked to 'back up to open space', turn around first with `mv 0 180` / `face` / `go` and drive forward). Keep the head centered while moving; do NOT twist `g` or `h` while driving. Minor bumps are fine since Beni is tiny and has onboard avoidance.";

const LOCAL_RULE_5: &str = "Steer with the chassis (`d <f> <t>`) and keep the head centered. ALWAYS prefer moving forward toward where you can see: Beni's camera and obstacle avoidance only face forward. Only back up (`f<0`) for a single brief step-back (<=0.4m) away from a close obstacle or person — NEVER reverse for long distances; turn around in place first (`d 0 ±0.45`) and drive forward. Do NOT twist the gimbal (`g` or `h`) while moving: turning the whole body keeps the camera aligned with motion and avoids latency overshoot. Use moderate turns (0.30..0.55) so each ~1s tick stays controllable. Prefer smooth progress; minor bumps are fine since Beni is tiny and has onboard avoidance.";

pub fn normalize_control_mode(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("local") {
        "local"
    } else {
        "global"
    }
}

fn summarize_soul(raw: Option<&str>) -> String {
    let Some(text) = raw else {
        return String::new();
    };
    let mut lines: Vec<&str> = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("<!--") {
            continue;
        }
        lines.push(t);
        let joined_len: usize = lines.iter().map(|s| s.chars().count() + 1).sum();
        if joined_len >= MAX_SOUL_EXCERPT_CHARS {
            break;
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let joined = lines.join(" ");
    let trimmed: String = joined.chars().take(MAX_SOUL_EXCERPT_CHARS).collect();
    if joined.chars().count() > MAX_SOUL_EXCERPT_CHARS {
        format!("\nPERSONA: {trimmed}…\n")
    } else {
        format!("\nPERSONA: {trimmed}\n")
    }
}

pub fn load_system_prompt(robot_name: &str, soul_markdown: Option<&str>) -> String {
    load_system_prompt_for_mode(robot_name, soul_markdown, "global")
}

pub fn load_system_prompt_for_mode(
    robot_name: &str,
    soul_markdown: Option<&str>,
    control_mode: &str,
) -> String {
    if let Ok(path) = std::env::var("BENI_STREAMING_PROMPT_PATH") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            if let Ok(content) = std::fs::read_to_string(trimmed) {
                if !content.trim().is_empty() {
                    return content;
                }
            }
        }
    }
    let name = if robot_name.trim().is_empty() {
        "Beni"
    } else {
        robot_name.trim()
    };
    let soul_block = summarize_soul(soul_markdown);
    let is_global = normalize_control_mode(control_mode) == "global";
    DEFAULT_SYSTEM_PROMPT_TEMPLATE
        .replace("{ROBOT_NAME}", name)
        .replace("{SOUL_BLOCK}", &soul_block)
        .replace(
            "{CONTROL_MODE_LINE}",
            if is_global {
                "CONTROL MODE: global (odom closed-loop preferred)."
            } else {
                "CONTROL MODE: local (velocity only)."
            },
        )
        .replace(
            "{SIGN_BLOCK}",
            if is_global { GLOBAL_SIGN_BLOCK } else { LOCAL_SIGN_BLOCK },
        )
        .replace(
            "{MOTION_COMMANDS}",
            if is_global { GLOBAL_MOTION_COMMANDS } else { LOCAL_MOTION_COMMANDS },
        )
        .replace(
            "{START_MOVE_HINT}",
            if is_global { "up/go/mv/face" } else { "up/d" },
        )
        .replace(
            "{STEER_VERBS}",
            if is_global { "`go`, `mv`, `face`, `d`, `h` or `k`" } else { "`d`, `h` or `k`" },
        )
        .replace(
            "{RULE_5}",
            if is_global { GLOBAL_RULE_5 } else { LOCAL_RULE_5 },
        )
        .replace(
            "{OFFLINE_VERBS}",
            if is_global {
                "`goal`, `go`, `mv`, `face`, `d`, `h`, `k`, `up`, `dn`, `g` or `trk`"
            } else {
                "`goal`, `d`, `h`, `k`, `up`, `dn`, `g` or `trk`"
            },
        )
}

fn round_secs(ms: u64) -> u64 {
    (ms + 500) / 1000
}

/// Compact `spk=` value: `synth(1s)` | `speaking(3s)` | `cooldown(2s,last=2s)` | `idle(last=14s)` | `idle`.
pub fn format_speech_token(speech: &SpeechStatusSnapshot) -> String {
    let elapsed = || match speech.elapsed_ms {
        Some(ms) => format!("({}s)", round_secs(ms)),
        None => String::new(),
    };
    match speech.phase {
        SpeechPhase::Synthesizing => format!("synth{}", elapsed()),
        SpeechPhase::Speaking => format!("speaking{}", elapsed()),
        SpeechPhase::Cooldown => format!(
            "cooldown({}s,last={}s)",
            speech.cooldown_remaining_ms.div_ceil(1000),
            round_secs(speech.since_last_ms.unwrap_or(0)),
        ),
        SpeechPhase::Idle => match speech.since_last_ms {
            Some(ms) => format!("idle(last={}s)", round_secs(ms)),
            None => "idle".into(),
        },
    }
}

fn speech_snippet(text: &str) -> String {
    let flat = text.replace(['\n', '"'], " ");
    let flat = flat.trim();
    if flat.chars().count() <= MAX_SPEECH_SNIPPET_CHARS {
        flat.to_string()
    } else {
        format!("{}…", flat.chars().take(MAX_SPEECH_SNIPPET_CHARS).collect::<String>())
    }
}

/// `SPEECH:` line shown only while a sentence is being synthesized / spoken or is waiting.
fn format_speech_line(speech: &SpeechStatusSnapshot) -> Option<String> {
    if speech.current_text.is_none() && speech.queued_text.is_none() {
        return None;
    }
    let mut line = format!("SPEECH: {}", format_speech_token(speech));
    if let Some(cur) = speech.current_text.as_deref() {
        line.push_str(&format!(" \"{}\"", speech_snippet(cur)));
    }
    if let Some(queued) = speech.queued_text.as_deref() {
        line.push_str(&format!(" queued=\"{}\"", speech_snippet(queued)));
    }
    Some(line)
}

/// `assume_connected` is set when the manager does not require a live robot link (offline tests),
/// so the prompt stays realistic instead of always reading `conn=no`.
pub fn format_telemetry_line(
    telem: &Value,
    frame_age_ms: Option<u64>,
    odom_delta_cm: i64,
    speech: &SpeechStatusSnapshot,
    assume_connected: bool,
) -> String {
    let conn = if assume_connected
        || telem.get("connected").and_then(Value::as_bool).unwrap_or(false)
    {
        "yes"
    } else {
        "no"
    };
    let posture = if telem.get("is_locked").and_then(Value::as_u64).unwrap_or(1) == 0 {
        "stand"
    } else {
        "sit"
    };
    let vel = telem.get("velocity_cms").and_then(Value::as_i64).unwrap_or(0);
    let pitch = telem.get("pitch_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0;
    let gim = telem
        .get("gimbal_rel_deg")
        .and_then(Value::as_f64)
        .map(|v| v as f32)
        .unwrap_or_else(|| {
            telem.get("gimbal_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0
        });
    let yaw = telem
        .get("odom_yaw_deg")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let obs = match telem.get("obstacle_cm").and_then(Value::as_u64) {
        Some(v) if v > 0 && v < 65535 => format!("{v}cm"),
        _ => "-".into(),
    };
    let batt = telem
        .get("battery_soc")
        .and_then(Value::as_u64)
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "-".into());
    let spk = format_speech_token(speech);
    let lease_obj = telem.get("lease").and_then(Value::as_object);
    let lease = match lease_obj {
        Some(l) => format!(
            "({:.2},{:.2},{:.2},{:.2})",
            l.get("f").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("t").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("g").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("p").and_then(Value::as_f64).unwrap_or(0.0),
        ),
        None => "none".into(),
    };
    let wp_str = format_active_target(lease_obj);
    let age_str = match frame_age_ms {
        Some(ms) => format!("{ms}ms"),
        None => "no_frame".into(),
    };
    let xy_str = if conn == "yes" {
        match (
            telem.get("odom_x").and_then(Value::as_f64),
            telem.get("odom_y").and_then(Value::as_f64),
        ) {
            (Some(x), Some(y)) => format!(" xy={x:.2},{y:.2}"),
            _ => String::new(),
        }
    } else {
        String::new()
    };
    let mut line = format!(
        "conn={conn} pos={posture} v={vel}cm/s{xy_str} yaw={yaw:.0} p={pitch:.0} g={gim:.0} obs={obs} bat={batt} spk={spk} dOdom={odom_delta_cm}cm lease={lease}{wp_str} age={age_str}"
    );
    if let Some(arr) = telem.get("targets").and_then(Value::as_array) {
        if !arr.is_empty() {
            let mut tags = Vec::new();
            for item in arr.iter().take(4) {
                let id = item
                    .get("id")
                    .or_else(|| item.get("target_id"))
                    .and_then(Value::as_u64);
                let kind = item
                    .get("type")
                    .or_else(|| item.get("class"))
                    .or_else(|| item.get("target_type"))
                    .and_then(Value::as_u64);
                if let Some(id) = id {
                    tags.push(match kind {
                        Some(k) => format!("{id}:t{k}"),
                        None => format!("{id}"),
                    });
                }
            }
            if !tags.is_empty() {
                line.push_str(&format!(" tgts=[{}]", tags.join(",")));
            }
        }
    }
    line
}

fn format_active_target(lease_obj: Option<&serde_json::Map<String, Value>>) -> String {
    let Some(l) = lease_obj else {
        return String::new();
    };
    let Some(t) = l.get("target").and_then(Value::as_object) else {
        return String::new();
    };
    let kind = t.get("kind").and_then(Value::as_str).unwrap_or("");
    let dist = l.get("dist_m").and_then(Value::as_f64);
    let yaw_err = l.get("yaw_err_deg").and_then(Value::as_f64);
    match kind {
        "waypoint" => {
            let x = t.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            let y = t.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            let yd = t.get("yaw_deg").and_then(Value::as_f64);
            let reached = t.get("pos_reached").and_then(Value::as_bool).unwrap_or(false);
            if reached {
                if let Some(yaw) = yd {
                    let mut s = format!(" wp=align({yaw:.0})");
                    if let Some(e) = yaw_err {
                        s.push_str(&format!(" err={e:.0}deg"));
                    }
                    return s;
                }
            }
            let mut s = match yd {
                Some(yaw) => format!(" wp=({x:.2},{y:.2},{yaw:.0})"),
                None => format!(" wp=({x:.2},{y:.2})"),
            };
            if let Some(d) = dist {
                s.push_str(&format!(" d={d:.2}m"));
            }
            s
        }
        "heading" => {
            let yaw = t.get("yaw_deg").and_then(Value::as_f64).unwrap_or(0.0);
            let mut s = format!(" wp=face({yaw:.0})");
            if let Some(e) = yaw_err {
                s.push_str(&format!(" err={e:.0}deg"));
            }
            s
        }
        _ => String::new(),
    }
}

pub fn fold_recent_history(actions: &[String], max_items: usize) -> Vec<String> {
    let mut folded: Vec<(String, usize)> = Vec::new();
    for act in actions.iter().rev().take(max_items * 2).rev() {
        if let Some(last) = folded.last_mut() {
            if last.0 == *act {
                last.1 += 1;
                continue;
            }
        }
        folded.push((act.clone(), 1));
    }
    let start = folded.len().saturating_sub(max_items);
    folded[start..]
        .iter()
        .map(|(a, n)| if *n > 1 { format!("{a} x{n}") } else { a.clone() })
        .collect()
}

fn format_rel_age(ts_ms: u64, now_ms: u64) -> String {
    let secs = now_ms.saturating_sub(ts_ms) / 1000;
    if secs < 60 {
        format!("-{secs}s")
    } else if secs < 3600 {
        format!("-{}m{}s", secs / 60, secs % 60)
    } else {
        format!("-{}h", secs / 3600)
    }
}

pub fn estimate_prompt_size(system: &str, user: &str) -> (usize, usize) {
    let mut ascii = 0usize;
    let mut non_ascii = 0usize;
    for ch in system.chars().chain(user.chars()) {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            non_ascii += 1;
        }
    }
    let chars = ascii + non_ascii;
    let tokens = ((ascii as f64) / 4.0 + (non_ascii as f64) / 1.4).ceil() as usize;
    (chars, tokens)
}

/// Format a UTC epoch timestamp in milliseconds as compact local wall-clock time (`HH:MM:SS.mmm`).
pub fn format_wall_clock_ms(ts_ms: u64) -> String {
    match Local.timestamp_millis_opt(ts_ms as i64).single() {
        Some(dt) => dt.format("%H:%M:%S%.3f").to_string(),
        None => format!("{ts_ms}ms"),
    }
}

/// Compact per-image capture metadata line fed alongside each attached JPEG (`BENI-52`).
pub fn format_frame_meta_line(idx: usize, meta: &FrameMeta) -> String {
    let t = format_wall_clock_ms(meta.wall_ms);
    let mut line = format!("IMG[{idx}] F{} t={t}", meta.seq);
    if let Some(p) = meta.pose {
        line.push_str(&format!(
            " xy={:.2},{:.2} yaw={:.0} g={:.0} p={:.0} v={}",
            p.x_m, p.y_m, p.yaw_deg, p.gimbal_deg, p.pitch_deg, p.velocity_cms
        ));
    }
    line
}

#[allow(clippy::too_many_arguments)]
pub fn build_user_prompt(
    mode_label: &str,
    goal: Option<&str>,
    context: Option<&str>,
    telem_line: &str,
    history: &[String],
    memory: &[MemoryEntry],
    dialog: &[DialogEntry],
    pending_user: &[DialogEntry],
    speech: &SpeechStatusSnapshot,
    frame_metas: &[FrameMeta],
    include_history: bool,
    image_count: u8,
    now_ms: u64,
) -> String {
    let goal_str = goal.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("none");
    let state_line = if now_ms > 0 && !telem_line.contains(" t=") && !telem_line.starts_with("t=") {
        format!("{telem_line} t={}", format_wall_clock_ms(now_ms))
    } else {
        telem_line.to_string()
    };
    let mut out = format!("MODE: {mode_label}\nGOAL: {goal_str}\nSTATE: {state_line}\n");
    if let Some(ctx) = context.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("CTX: {}\n", ctx.trim()));
    }
    if image_count == 0 {
        out.push_str("IMG: none attached (camera unavailable or offline).\n");
    } else if !frame_metas.is_empty() {
        for (idx, meta) in frame_metas.iter().enumerate() {
            out.push_str(&format_frame_meta_line(idx, meta));
            out.push('\n');
        }
    } else if image_count == 2 {
        out.push_str("IMG: 2 frames attached (previous, latest).\n");
    }
    if let Some(line) = format_speech_line(speech) {
        out.push_str(&line);
        out.push('\n');
    }

    if !memory.is_empty() {
        out.push_str("MEMORY:\n");
        for m in memory.iter().rev().take(10).rev() {
            out.push_str(&format!(
                "- [{}] ({}) {}\n",
                format_rel_age(m.ts_ms, now_ms),
                m.kind,
                m.text
            ));
        }
    }

    let pending_ids: Vec<u64> = pending_user.iter().map(|d| d.id).collect();
    let past_dialog: Vec<&DialogEntry> = dialog
        .iter()
        .filter(|d| !pending_ids.contains(&d.id))
        .collect();
    if !past_dialog.is_empty() {
        out.push_str("DIALOG:\n");
        let start = past_dialog.len().saturating_sub(12);
        for d in &past_dialog[start..] {
            let who = d.speaker.as_deref().unwrap_or(match d.role.as_str() {
                "assistant" => "Beni",
                "system" => "system",
                _ => "user",
            });
            out.push_str(&format!(
                "- [{}] {}: {}\n",
                format_rel_age(d.ts_ms, now_ms),
                who,
                d.text
            ));
        }
    }

    if include_history && !history.is_empty() {
        let h = fold_recent_history(history, 8).join(" | ");
        if !h.is_empty() {
            out.push_str(&format!("PREV: {h}\n"));
        }
    } else if !include_history {
        out.push_str("HINT: Previous repeated action made little progress; re-evaluate freshly from the image and try a different angle or report ok/ask/err.\n");
    }

    if !pending_user.is_empty() {
        out.push_str("PENDING_USER (reply directly now with `s <text>`):\n");
        for d in pending_user {
            let who = d.speaker.as_deref().unwrap_or("user");
            out.push_str(&format!(
                "- [{}] {}: {}\n",
                format_rel_age(d.ts_ms, now_ms),
                who,
                d.text
            ));
        }
    }

    if mode_label == "once" {
        out.push_str("Respond with the single best next command (or s/ok/ask/err).\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn speech(phase: SpeechPhase) -> SpeechStatusSnapshot {
        SpeechStatusSnapshot {
            phase,
            ..Default::default()
        }
    }

    #[test]
    fn telemetry_line_reports_connection_and_rich_speech_state() {
        let telem = json!({ "connected": false, "is_locked": 0 });
        let idle = format_telemetry_line(&telem, None, 0, &speech(SpeechPhase::Idle), false);
        assert!(idle.starts_with("conn=no pos=stand "), "{idle}");
        assert!(idle.contains(" spk=idle "), "{idle}");
        assert!(format_telemetry_line(&telem, None, 0, &speech(SpeechPhase::Idle), true).starts_with("conn=yes "));
        let live = json!({ "connected": true });
        assert!(format_telemetry_line(&live, Some(80), 0, &speech(SpeechPhase::Idle), false).starts_with("conn=yes "));

        let mut s = speech(SpeechPhase::Synthesizing);
        s.elapsed_ms = Some(1_200);
        assert_eq!(format_speech_token(&s), "synth(1s)");
        s.phase = SpeechPhase::Speaking;
        s.elapsed_ms = Some(3_100);
        assert_eq!(format_speech_token(&s), "speaking(3s)");
        let cooling = SpeechStatusSnapshot {
            phase: SpeechPhase::Cooldown,
            since_last_ms: Some(2_300),
            cooldown_remaining_ms: 2_200,
            ..Default::default()
        };
        assert_eq!(format_speech_token(&cooling), "cooldown(3s,last=2s)");
        let rested = SpeechStatusSnapshot {
            since_last_ms: Some(14_000),
            ..Default::default()
        };
        assert_eq!(format_speech_token(&rested), "idle(last=14s)");
    }

    #[test]
    fn speech_line_appears_only_while_a_sentence_is_in_flight() {
        let build = |sp: &SpeechStatusSnapshot| {
            build_user_prompt("active", Some("找人"), None, "conn=yes", &[], &[], &[], &[], sp, &[], true, 1, 0)
        };
        assert!(!build(&speech(SpeechPhase::Idle)).contains("SPEECH:"));

        let long = "前".repeat(60);
        let busy = SpeechStatusSnapshot {
            phase: SpeechPhase::Speaking,
            elapsed_ms: Some(3_000),
            current_text: Some("前面桌边坐着位朋友，我过去打个招呼哈。".into()),
            queued_text: Some(long),
            ..Default::default()
        };
        let prompt = build(&busy);
        let line = prompt.lines().find(|l| l.starts_with("SPEECH:")).unwrap();
        assert!(line.starts_with("SPEECH: speaking(3s) \"前面桌边坐着位朋友，我过去打个招呼哈。\" queued=\""), "{line}");
        assert!(line.ends_with("…\""), "{line}");
        // STATE comes first, SPEECH right after it.
        assert_eq!(prompt.lines().nth(2), Some("STATE: conn=yes"));
        assert_eq!(prompt.lines().nth(3), Some(line));
    }

    #[test]
    fn system_prompt_teaches_speech_queue_and_connection_rules() {
        let sys = load_system_prompt("Beni", None);
        for needle in ["spk=idle", "SPEECH", "AT MOST ONE steering update", "conn=no"] {
            assert!(sys.contains(needle), "missing `{needle}`");
        }
        assert!(!sys.contains("spk=yes"));
        assert!(sys.contains("IMG[i]"));
    }

    #[test]
    fn frame_meta_lines_include_pose_and_wall_time() {
        use crate::video::FramePose;
        let metas = [
            FrameMeta {
                seq: 10,
                wall_ms: 1_797_510_600_123,
                pose: Some(FramePose {
                    x_m: -1.25,
                    y_m: 0.80,
                    yaw_deg: -70.4,
                    gimbal_deg: 12.2,
                    pitch_deg: 3.1,
                    velocity_cms: 24,
                }),
            },
            FrameMeta {
                seq: 11,
                wall_ms: 1_797_510_600_623,
                pose: None,
            },
        ];
        let prompt = build_user_prompt(
            "active",
            Some("巡逻"),
            None,
            "conn=yes",
            &[],
            &[],
            &[],
            &[],
            &speech(SpeechPhase::Idle),
            &metas,
            true,
            2,
            1_797_510_600_700,
        );
        let img0 = prompt.lines().find(|l| l.starts_with("IMG[0]")).unwrap();
        assert!(img0.contains("F10 t=") && img0.contains("xy=-1.25,0.80 yaw=-70 g=12 p=3 v=24"), "{img0}");
        let img1 = prompt.lines().find(|l| l.starts_with("IMG[1]")).unwrap();
        assert!(img1.contains("F11 t=") && !img1.contains("xy="), "{img1}");
        let state = prompt.lines().find(|l| l.starts_with("STATE:")).unwrap();
        assert!(state.contains(" t="), "{state}");
    }

    #[test]
    fn telemetry_line_prefers_head_relative_gimbal_deg() {
        let with_rel = serde_json::json!({
            "connected": true,
            "gimbal_01deg": 1460,
            "gimbal_rel_deg": -2.3,
        });
        let line = format_telemetry_line(&with_rel, Some(20), 0, &speech(SpeechPhase::Idle), true);
        assert!(line.contains(" g=-2 "), "{line}");

        let fallback = serde_json::json!({
            "connected": true,
            "gimbal_01deg": 120,
        });
        let line2 = format_telemetry_line(&fallback, Some(20), 0, &speech(SpeechPhase::Idle), true);
        assert!(line2.contains(" g=12 "), "{line2}");
    }

    #[test]
    fn system_prompt_and_telemetry_support_global_and_local_modes() {
        let g = load_system_prompt_for_mode("Beni", None, "global");
        assert!(g.contains("CONTROL MODE: global"), "{g}");
        assert!(g.contains("go <x> <y> [yaw]"));
        assert!(g.contains("mv <dist> <turn>"));
        assert!(g.contains("face <yaw>"));
        assert!(g.contains("d <f> <t>"));
        assert!(g.contains("NEVER reverse for long distances"));
        assert!(g.contains("goal clear"));

        let l = load_system_prompt_for_mode("Beni", None, "local");
        assert!(l.contains("CONTROL MODE: local"), "{l}");
        assert!(!l.contains("go <x> <y>"));
        assert!(l.contains("d <f> <t>"));
        assert!(l.contains("NEVER reverse for long distances"));

        let wp = json!({
            "connected": true,
            "lease": {
                "f": 0.4, "t": -0.1, "g": 0.0, "p": 0.0, "mode": "global",
                "target": { "kind": "waypoint", "x": 1.2, "y": -0.35, "pos_reached": false },
                "dist_m": 0.82
            }
        });
        let s1 = format_telemetry_line(&wp, Some(15), 0, &speech(SpeechPhase::Idle), true);
        assert!(s1.contains(" wp=(1.20,-0.35) d=0.82m "), "{s1}");

        let hd = json!({
            "connected": true,
            "lease": {
                "f": 0.0, "t": 0.4, "g": 0.0, "p": 0.0, "mode": "global",
                "target": { "kind": "heading", "yaw_deg": -90.0 },
                "yaw_err_deg": -35.0
            }
        });
        let s2 = format_telemetry_line(&hd, Some(15), 0, &speech(SpeechPhase::Idle), true);
        assert!(s2.contains(" wp=face(-90) err=-35deg "), "{s2}");
    }
}
