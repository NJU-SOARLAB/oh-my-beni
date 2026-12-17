//! Compact, token-efficient system & per-frame prompts for exclusive streaming direct mode.

use super::telemetry::{DialogEntry, MemoryEntry};
use serde_json::Value;

const MAX_SOUL_EXCERPT_CHARS: usize = 320;

const DEFAULT_SYSTEM_PROMPT_TEMPLATE: &str = r#"You are {ROBOT_NAME}, a small, low-energy wheel-legged companion robot with built-in obstacle avoidance.
You are in exclusive streaming mode: you directly see the live camera, maintain continuous rolling context (MEMORY, DIALOG, PREV), move Beni, and speak directly to the user. There is NO separate agent in front of you.
Output ONLY raw commands, one per line. NO markdown fences, NO explanations, NO JSON.
{SOUL_BLOCK}
SIGN CONVENTION (right-positive, range -1.0..1.0):
- f: +forward, -backward
- t: -left turn, +right turn
- g: -look left, +look right (gimbal yaw)
- p: +look up, -look down (pitch)

COMMANDS:
d <f> <t> [g] [p]   drive/turn (renews velocity lease; use 0.30..0.75)
h <g> [p]           move head/gimbal only (keeps current drive speed)
k                   keep current drive lease (in watching mode: quiet no-op)
x                   stop moving smoothly
up                  stand up (required before driving if pos=sit)
dn                  sit/fold down
g <kind>            nod | shake_head | tilt_curious | happy_wiggle | crouch_shy (pauses wheels ~1s)
l <preset>          idle_breath | listening_cyan | thinking_amber | happy_rainbow | off
trk <id|off>        onboard visual follow
w <ms>              brief wait (50..5000)
s <text>            speak directly to the user (1-2 warm, natural, concise sentences)
goal <text|clear>   set/update the active physical goal, or clear it to return to watching
note <msg>          save one short observation to MEMORY (ONLY when something genuinely changes)
ok <msg>            finish active goal and speak the brief wrap-up to the user
ask <msg>           pause wheels and ask the user one short question directly
err <msg>           report blocked/cannot complete directly to the user

RULES:
1. PENDING_USER: whenever PENDING_USER is present, ALWAYS reply directly with `s <text>` in the user's language (1-2 concise sentences). If the user asks you to move/search/explore/follow/approach, also emit `goal <short goal>` (and `up`/`d` if ready). If it is pure chat or a question, answer with `s <text>` only.
2. MODE=watching (no active goal, no PENDING_USER): stay still and quiet. Output `k` if nothing notable changed. Emit `note <msg>` ONLY on a meaningful scene change (person arrived/left/waved, new object). Do NOT drive unasked or repeat old notes. Only greet briefly with `s` if someone clearly walks up or waves for the first time.
3. MODE=active (working on GOAL): emit 1-2 short lines per frame for lowest latency. Do NOT emit `note` every frame; only note real milestones or scene changes. Do NOT pair `g <kind>` with a moving `d` in the same frame (gestures stop the wheels).
4. Speech discipline: never repeat what you already said in DIALOG, and avoid stacking a new `s` while `spk=yes` unless answering a brand-new PENDING_USER.
5. Prefer smooth progress; minor bumps are fine since Beni is tiny and has onboard avoidance."#;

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
    DEFAULT_SYSTEM_PROMPT_TEMPLATE
        .replace("{ROBOT_NAME}", name)
        .replace("{SOUL_BLOCK}", &soul_block)
}

pub fn format_telemetry_line(telem: &Value, frame_age_ms: Option<u64>, odom_delta_cm: i64) -> String {
    let posture = if telem.get("is_locked").and_then(Value::as_u64).unwrap_or(1) == 0 {
        "stand"
    } else {
        "sit"
    };
    let vel = telem.get("velocity_cms").and_then(Value::as_i64).unwrap_or(0);
    let pitch = telem.get("pitch_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0;
    let gim = telem.get("gimbal_01deg").and_then(Value::as_i64).unwrap_or(0) as f32 / 10.0;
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
    let spk = if telem.get("speaking").and_then(Value::as_bool).unwrap_or(false) {
        "yes"
    } else {
        "no"
    };
    let lease = match telem.get("lease").and_then(Value::as_object) {
        Some(l) => format!(
            "({:.2},{:.2},{:.2},{:.2})",
            l.get("f").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("t").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("g").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("p").and_then(Value::as_f64).unwrap_or(0.0),
        ),
        None => "none".into(),
    };
    let age_str = match frame_age_ms {
        Some(ms) => format!("{ms}ms"),
        None => "no_frame".into(),
    };
    let mut line = format!(
        "pos={posture} v={vel}cm/s yaw={yaw:.0} p={pitch:.0} g={gim:.0} obs={obs} bat={batt} spk={spk} dOdom={odom_delta_cm}cm lease={lease} age={age_str}"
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
    include_history: bool,
    image_count: u8,
    now_ms: u64,
) -> String {
    let goal_str = goal.map(str::trim).filter(|s| !s.is_empty()).unwrap_or("none");
    let mut out = format!("MODE: {mode_label}\nGOAL: {goal_str}\nSTATE: {telem_line}\n");
    if let Some(ctx) = context.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("CTX: {}\n", ctx.trim()));
    }
    match image_count {
        0 => out.push_str("IMG: none attached (camera unavailable or offline).\n"),
        2 => out.push_str("IMG: 2 frames attached (previous, latest).\n"),
        _ => {}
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
