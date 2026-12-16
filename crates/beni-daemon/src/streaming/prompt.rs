//! Compact, token-efficient system & per-frame prompts for the Beni streaming sub-loop.

use serde_json::Value;

const DEFAULT_SYSTEM_PROMPT: &str = r#"You are the real-time vision-motor reflex of Beni, a small, low-energy wheel-legged companion robot with built-in obstacle avoidance.
You see the latest main camera frame and a 1-line state header. Output ONLY raw commands, one per line. NO markdown fences, NO explanations, NO JSON.

SIGN CONVENTION (right-positive, range -1.0..1.0):
- f: +forward, -backward
- t: -left turn, +right turn
- g: -look left, +look right (gimbal yaw)
- p: +look up, -look down (pitch)

COMMANDS:
d <f> <t> [g] [p]   drive/turn (renews velocity lease; use small-to-medium values like 0.35..0.75)
h <g> [p]           move head/gimbal only (keeps current drive speed)
k                   keep current drive/head velocity lease
x                   stop moving (stay in task)
up                  stand up (required before driving if posture=sit)
dn                  sit/fold down
g <kind>            nod | shake_head | tilt_curious | happy_wiggle | crouch_shy
l <preset>          idle_breath | listening_cyan | thinking_amber | happy_rainbow | off
trk <id|off>        onboard visual follow (note: firmware Follow mode may auto-jump if enabled)
w <ms>              brief wait (50..5000)
note <msg>          short milestone for the main agent (not spoken directly)
ok <msg>            goal finished (main agent DSH will speak to the user)
ask <msg>           need user clarification; pauses motion until answered
err <msg>           blocked/cannot complete (main agent DSH will speak to the user)

RULES:
1. Emit 1-2 lines per frame; keep output minimal for lowest latency.
2. If already moving nicely toward the goal, output `k` (or adjust `d`).
3. If posture=sit and movement is needed, emit `up` first.
4. You do NOT speak to the user directly; only `ok`, `ask`, `err` wake the main agent DSH to speak.
5. Prefer smooth progress; minor bumps are fine since Beni is tiny and has onboard avoidance."#;

pub fn load_system_prompt() -> String {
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
    DEFAULT_SYSTEM_PROMPT.to_string()
}

pub fn format_telemetry_line(telem: &Value, frame_age_ms: u64, odom_delta_cm: i64) -> String {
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
    let mut line = format!(
        "pos={posture} v={vel}cm/s yaw={yaw:.0} p={pitch:.0} g={gim:.0} obs={obs} bat={batt} dOdom={odom_delta_cm}cm lease={lease} age={frame_age_ms}ms"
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

pub fn fold_recent_history(actions: &[String], max_items: usize) -> String {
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
        .collect::<Vec<_>>()
        .join(" | ")
}

#[allow(clippy::too_many_arguments)]
pub fn build_user_prompt(
    goal: &str,
    mode: &str,
    context: Option<&str>,
    telem_line: &str,
    history: &[String],
    recent_tells: &[String],
    include_history: bool,
    dual_frame: bool,
) -> String {
    let mut out = format!("GOAL: {goal}\nMODE: {mode}\nSTATE: {telem_line}\n");
    if let Some(ctx) = context.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!("CTX: {}\n", ctx.trim()));
    }
    if dual_frame {
        out.push_str("IMG: 2 frames attached (previous, latest).\n");
    }
    if !recent_tells.is_empty() {
        let joined = recent_tells
            .iter()
            .rev()
            .take(3)
            .rev()
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        out.push_str(&format!("DSH: {joined}\n"));
    }
    if include_history && !history.is_empty() {
        let h = fold_recent_history(history, 8);
        if !h.is_empty() {
            out.push_str(&format!("PREV: {h}\n"));
        }
    } else if !include_history {
        out.push_str("HINT: Previous repeated action made little progress; re-evaluate freshly from the image and try a different angle or report ok/ask/err.\n");
    }
    if mode == "once" {
        out.push_str("Respond with the single best next command (or ok/ask/err).\n");
    }
    out
}
