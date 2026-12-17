//! Ultra-compact line-based DSL parser for the streaming visual-motor sub-loop.
//!
//! Each line is a single command with no JSON braces or quotes overhead. Both crisp
//! single/short aliases (`go`, `mv`, `face`, `d`, `h`, `k`, `x`, `up`, `dn`, `g`, `l`, `trk`,
//! `w`, `ok`, `err`) and full readable verbs (`goto`, `wp`, `heading`, `drive`, `head`, `keep`,
//! `stop`, `stand`, `sit`, `gesture`, `led`, `track`, `wait`, `done`, `ask`, `fail`, `note`) are
//! accepted.
//! Adapted from OpenSpaceDive's incremental line-command parser concept (MIT).

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum StreamCommand {
    /// Drive to a fixed global `odom` coordinate `(x, y)` in meters (REP-103), with optional final
    /// chassis heading `yaw_deg` (deg, CCW/left-positive). Tracked at 50 Hz; auto-stops on arrival.
    Go {
        x: f32,
        y: f32,
        yaw_deg: Option<f32>,
    },
    /// Turn chassis in place to a global `odom` heading `yaw_deg` (deg, CCW/left-positive).
    Face { yaw_deg: f32 },
    /// Polar step anchored to the latest attached image's capture pose (`dist_m` in meters,
    /// `turn_deg` right-positive `-left/+right`), converted into a global `odom` target in Rust.
    MoveRel { dist_m: f32, turn_deg: f32 },
    /// Drive chassis (and optionally head/pitch) in normalized `[-1.0, 1.0]` right-positive axes.
    Drive {
        forward: f32,
        turn: f32,
        gimbal_yaw: Option<f32>,
        pitch: Option<f32>,
    },
    /// Move gimbal yaw & pitch in normalized `[-1.0, 1.0]` right-positive axes (keeps current wheel speed).
    Head { gimbal_yaw: f32, pitch: f32 },
    /// Renew the current active velocity lease without changing axes.
    Keep,
    /// Smoothly stop chassis/head motion while staying in the streaming task.
    Stop,
    /// Stand Beni up (`islock = 0`).
    Stand,
    /// Sit/fold Beni down (`islock = 1`).
    Sit,
    /// Play a short expressive companion gesture.
    Gesture { kind: String },
    /// Set the 14-LED ring preset.
    Led { preset: String },
    /// Start tracking a detected target ID, or stop tracking (`start = false`).
    Track { id: Option<u8>, start: bool },
    /// Pause dispatching subsequent lines briefly (`50..=5000 ms`).
    Wait { ms: u64 },
    /// Speak directly to the user over Beni's configured TTS (non-blocking, stays in current phase).
    Say { text: String },
    /// Adopt, replace, or clear the active continuous physical goal (`goal <text>` or `goal clear`).
    Goal { text: Option<String> },
    /// Task finished — speak directly (exclusive mode) and return to watching/idle.
    Done { text: String },
    /// Need clarification or input — emit `stream.ask` and hold motion until DSH replies.
    Ask { text: String },
    /// Task blocked/failed — emit `stream.fail` so DSH speaks to the user.
    Fail { text: String },
    /// Concise mid-task milestone for DSH (`stream.note`, ambient).
    Note { text: String },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ParseOutcome {
    Command(StreamCommand),
    Invalid { line: String, reason: String },
}

impl StreamCommand {
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Fail { .. })
    }

    pub fn is_state_mutating(&self) -> bool {
        match self {
            Self::Stand
            | Self::Sit
            | Self::Track { .. }
            | Self::Goal { .. }
            | Self::Done { .. }
            | Self::Ask { .. }
            | Self::Fail { .. } => true,
            Self::Wait { ms } => *ms >= 1200,
            _ => false,
        }
    }

    /// Motion-lease writes (both global odom targets and local velocity leases).
    pub fn is_steering(&self) -> bool {
        matches!(
            self,
            Self::Go { .. }
                | Self::Face { .. }
                | Self::MoveRel { .. }
                | Self::Drive { .. }
                | Self::Head { .. }
                | Self::Keep
        )
    }

    /// Pose-invariant global odom target commands (tolerates longer model latency than raw velocity).
    pub fn is_global_target(&self) -> bool {
        matches!(self, Self::Go { .. } | Self::Face { .. } | Self::MoveRel { .. })
    }

    /// Commands that physically move Beni (or commit it to moving) and so need a live robot link.
    pub fn requires_robot(&self) -> bool {
        matches!(
            self,
            Self::Goal { text: Some(_) }
                | Self::Go { .. }
                | Self::Face { .. }
                | Self::MoveRel { .. }
                | Self::Drive { .. }
                | Self::Head { .. }
                | Self::Stand
                | Self::Sit
                | Self::Gesture { .. }
                | Self::Track { .. }
        )
    }

    /// Deduplication key for discrete commands (suppressed within a short window).
    pub fn dedupe_key(&self) -> Option<String> {
        match self {
            Self::Stand => Some("stand".into()),
            Self::Sit => Some("sit".into()),
            Self::Gesture { kind } => Some(format!("gesture:{kind}")),
            Self::Track { id, start } => Some(format!("track:{start}:{:?}", id)),
            _ => None,
        }
    }

    /// Compact single-line representation for history folding and UI badges.
    pub fn short_label(&self) -> String {
        match self {
            Self::Go { x, y, yaw_deg } => match yaw_deg {
                Some(yaw) => format!("go {x:.2} {y:.2} {yaw:.0}"),
                None => format!("go {x:.2} {y:.2}"),
            },
            Self::Face { yaw_deg } => format!("face {yaw_deg:.0}"),
            Self::MoveRel { dist_m, turn_deg } => format!("mv {dist_m:.2} {turn_deg:.0}"),
            Self::Drive {
                forward,
                turn,
                gimbal_yaw,
                pitch,
            } => {
                let mut s = format!("d {forward:.2} {turn:.2}");
                if let Some(g) = gimbal_yaw {
                    s.push_str(&format!(" {g:.2}"));
                    if let Some(p) = pitch {
                        s.push_str(&format!(" {p:.2}"));
                    }
                }
                s
            }
            Self::Head { gimbal_yaw, pitch } => format!("h {gimbal_yaw:.2} {pitch:.2}"),
            Self::Keep => "k".into(),
            Self::Stop => "x".into(),
            Self::Stand => "up".into(),
            Self::Sit => "dn".into(),
            Self::Gesture { kind } => format!("g {kind}"),
            Self::Led { preset } => format!("l {preset}"),
            Self::Track { id, start } => {
                if *start {
                    format!("trk {}", id.unwrap_or(1))
                } else {
                    "trk off".into()
                }
            }
            Self::Wait { ms } => format!("w {ms}"),
            Self::Say { text } => format!("s {text}"),
            Self::Goal { text: Some(g) } => format!("goal {g}"),
            Self::Goal { text: None } => "goal clear".into(),
            Self::Done { text } => format!("ok {text}"),
            Self::Ask { text } => format!("ask {text}"),
            Self::Fail { text } => format!("err {text}"),
            Self::Note { text } => format!("note {text}"),
        }
    }

    /// Normalized signature for stuck-breaker detection (ignores `keep` / `note` / `led`).
    pub fn stuck_signature(&self) -> Option<String> {
        match self {
            Self::Keep
            | Self::Say { .. }
            | Self::Goal { .. }
            | Self::Note { .. }
            | Self::Led { .. }
            | Self::Wait { .. } => None,
            Self::Go { x, y, yaw_deg } => {
                let qm = |v: f32| (v * 10.0).round() as i32;
                let qd = yaw_deg.map(|d| (d / 5.0).round() as i32).unwrap_or(999);
                Some(format!("go:{}:{}:{qd}", qm(*x), qm(*y)))
            }
            Self::Face { yaw_deg } => Some(format!("face:{}", (*yaw_deg / 5.0).round() as i32)),
            Self::MoveRel { dist_m, turn_deg } => Some(format!(
                "mv:{}:{}",
                (*dist_m * 10.0).round() as i32,
                (*turn_deg / 5.0).round() as i32
            )),
            Self::Drive {
                forward,
                turn,
                gimbal_yaw,
                pitch,
            } => {
                let q = |v: f32| (v * 10.0).round() as i32;
                Some(format!(
                    "d:{}:{}:{}:{}",
                    q(*forward),
                    q(*turn),
                    q(gimbal_yaw.unwrap_or(0.0)),
                    q(pitch.unwrap_or(0.0))
                ))
            }
            Self::Head { gimbal_yaw, pitch } => {
                let q = |v: f32| (v * 10.0).round() as i32;
                Some(format!("h:{}:{}", q(*gimbal_yaw), q(*pitch)))
            }
            _ => Some(self.short_label()),
        }
    }
}

impl fmt::Display for StreamCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.short_label())
    }
}

/// Incremental streaming line parser that buffers partial tokens across SSE deltas.
#[derive(Debug, Default)]
pub struct StreamCommandParser {
    buf: String,
    in_fence: bool,
}

impl StreamCommandParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &str) -> Vec<ParseOutcome> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let raw_line: String = self.buf.drain(..=pos).collect();
            self.process_line(&raw_line, &mut out);
        }
        out
    }

    pub fn finish(&mut self) -> Vec<ParseOutcome> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let tail = std::mem::take(&mut self.buf);
            self.process_line(&tail, &mut out);
        }
        out
    }

    fn process_line(&mut self, raw: &str, out: &mut Vec<ParseOutcome>) {
        let trimmed = raw.trim().trim_end_matches('\r').trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.starts_with("```") {
            self.in_fence = !self.in_fence;
            return;
        }
        if trimmed.starts_with('#') || trimmed.starts_with("//") {
            return;
        }
        for segment in split_glued_segments(trimmed) {
            let seg = segment.trim();
            if seg.is_empty() {
                continue;
            }
            match parse_single_command(seg) {
                Ok(cmd) => out.push(ParseOutcome::Command(cmd)),
                Err(reason) => out.push(ParseOutcome::Invalid {
                    line: seg.to_string(),
                    reason,
                }),
            }
        }
    }
}

fn is_known_verb(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "go" | "goto"
            | "wp"
            | "to"
            | "face"
            | "heading"
            | "yaw"
            | "mv"
            | "rel"
            | "step"
            | "d"
            | "drive"
            | "h"
            | "head"
            | "k"
            | "keep"
            | "x"
            | "stop"
            | "up"
            | "stand"
            | "dn"
            | "sit"
            | "g"
            | "gesture"
            | "l"
            | "led"
            | "trk"
            | "track"
            | "w"
            | "wait"
            | "s"
            | "say"
            | "speak"
            | "goal"
            | "ok"
            | "done"
            | "ask"
            | "err"
            | "fail"
            | "note"
    )
}

fn is_text_verb(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "s" | "say" | "speak" | "goal" | "ok" | "done" | "ask" | "err" | "fail" | "note"
    )
}

/// Split lines where a model occasionally glues two commands onto one line, e.g.
/// `note "found" d 0.4 0` or `d 0.3 0; ok "done"`, while keeping unquoted text intact.
fn split_glued_segments(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = line.as_bytes();
    let mut start = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
                // Check if closing quote is followed by whitespace + known verb (or ';')
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b';' {
                    parts.push(&line[start..=i]);
                    start = j + 1;
                    i = start;
                    continue;
                }
                if j > i + 1 && j < bytes.len() {
                    let mut k = j;
                    while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                        k += 1;
                    }
                    if k > j
                        && (k == bytes.len() || bytes[k].is_ascii_whitespace())
                        && is_known_verb(&line[j..k])
                    {
                        parts.push(&line[start..=i]);
                        start = j;
                        i = j;
                        continue;
                    }
                }
            }
            i += 1;
            continue;
        }

        if b == b'"' || b == b'\'' {
            // Only enter quote mode when preceded by start/whitespace (keeps apostrophes in English prose).
            let at_word_start = i == start || bytes[i - 1].is_ascii_whitespace();
            if at_word_start {
                quote = Some(b);
            }
            i += 1;
            continue;
        }

        if b == b';' {
            // Don't split semicolons inside unquoted text commands unless followed by a known verb.
            let head_verb = line[start..i].split_whitespace().next().unwrap_or("");
            let rest = line[i + 1..].trim_start();
            let next_verb = rest.split_whitespace().next().unwrap_or("");
            if !is_text_verb(head_verb) || is_known_verb(next_verb) {
                parts.push(&line[start..i]);
                start = i + 1;
                i = start;
                continue;
            }
        }
        i += 1;
    }
    if start <= line.len() {
        parts.push(&line[start..]);
    }
    parts
}

fn parse_axis(tok: &str, name: &str) -> Result<f32, String> {
    let cleaned = tok.trim_end_matches(',');
    let val: f32 = cleaned
        .parse()
        .map_err(|_| format!("invalid {name} value `{tok}`"))?;
    if !val.is_finite() {
        return Err(format!("non-finite {name} value `{tok}`"));
    }
    Ok(val.clamp(-1.0, 1.0))
}

fn parse_scalar(tok: &str, name: &str, unit_suffixes: &[&str]) -> Result<f32, String> {
    let mut cleaned = tok.trim().trim_start_matches('(').trim_end_matches([',', ')']);
    for suf in unit_suffixes {
        if cleaned.len() > suf.len() && cleaned[cleaned.len() - suf.len()..].eq_ignore_ascii_case(suf) {
            cleaned = &cleaned[..cleaned.len() - suf.len()];
            break;
        }
    }
    let val: f32 = cleaned
        .parse()
        .map_err(|_| format!("invalid {name} value `{tok}`"))?;
    if !val.is_finite() {
        return Err(format!("non-finite {name} value `{tok}`"));
    }
    Ok(val)
}

fn wrap_deg(deg: f32) -> f32 {
    let mut d = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if d <= -180.0 {
        d += 360.0;
    }
    d
}

fn unquote_rest(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 {
        let bytes = t.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            let inner = &t[1..t.len() - 1];
            return inner
                .replace("\\\"", "\"")
                .replace("\\'", "'")
                .replace("\\n", " ")
                .replace("\\\\", "\\")
                .trim()
                .to_string();
        }
    }
    t.to_string()
}

pub fn parse_single_command(line: &str) -> Result<StreamCommand, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("empty command".into());
    }
    let split_idx = trimmed
        .find(|c: char| c.is_whitespace())
        .unwrap_or(trimmed.len());
    let verb = trimmed[..split_idx].to_ascii_lowercase();
    let rest = trimmed[split_idx..].trim();

    match verb.as_str() {
        "go" | "goto" | "wp" | "to" => {
            let toks: Vec<&str> = rest
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .collect();
            if toks.len() < 2 {
                return Err("go requires <x_m> <y_m> [yaw_deg]".into());
            }
            let x = parse_scalar(toks[0], "x", &["m"])?;
            let y = parse_scalar(toks[1], "y", &["m"])?;
            if x.abs() > 200.0 || y.abs() > 200.0 {
                return Err(format!("go coordinate out of range ({x}, {y})"));
            }
            let yaw_deg = if toks.len() >= 3 {
                Some(wrap_deg(parse_scalar(toks[2], "yaw", &["deg", "°"])?))
            } else {
                None
            };
            Ok(StreamCommand::Go { x, y, yaw_deg })
        }
        "face" | "heading" | "yaw" => {
            let first = rest.split_whitespace().next().unwrap_or("");
            if first.is_empty() {
                return Err("face requires <yaw_deg>".into());
            }
            let yaw_deg = wrap_deg(parse_scalar(first, "yaw", &["deg", "°"])?);
            Ok(StreamCommand::Face { yaw_deg })
        }
        "mv" | "rel" | "step" => {
            let toks: Vec<&str> = rest
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .collect();
            if toks.is_empty() {
                return Err("mv requires <dist_m> [turn_deg]".into());
            }
            let dist_m = parse_scalar(toks[0], "dist", &["m"])?.clamp(-2.0, 4.0);
            let turn_deg = if toks.len() >= 2 {
                wrap_deg(parse_scalar(toks[1], "turn", &["deg", "°"])?)
            } else {
                0.0
            };
            Ok(StreamCommand::MoveRel { dist_m, turn_deg })
        }
        "d" | "drive" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.len() < 2 {
                return Err("drive requires at least <forward> <turn>".into());
            }
            let forward = parse_axis(toks[0], "forward")?;
            let turn = parse_axis(toks[1], "turn")?;
            let gimbal_yaw = if toks.len() >= 3 {
                Some(parse_axis(toks[2], "gimbal_yaw")?)
            } else {
                None
            };
            let pitch = if toks.len() >= 4 {
                Some(parse_axis(toks[3], "pitch")?)
            } else {
                None
            };
            Ok(StreamCommand::Drive {
                forward,
                turn,
                gimbal_yaw,
                pitch,
            })
        }
        "h" | "head" => {
            let toks: Vec<&str> = rest.split_whitespace().collect();
            if toks.is_empty() {
                return Err("head requires <gimbal_yaw> [pitch]".into());
            }
            let gimbal_yaw = parse_axis(toks[0], "gimbal_yaw")?;
            let pitch = if toks.len() >= 2 {
                parse_axis(toks[1], "pitch")?
            } else {
                0.0
            };
            Ok(StreamCommand::Head { gimbal_yaw, pitch })
        }
        "k" | "keep" => Ok(StreamCommand::Keep),
        "x" | "stop" => Ok(StreamCommand::Stop),
        "up" | "stand" => Ok(StreamCommand::Stand),
        "dn" | "sit" => Ok(StreamCommand::Sit),
        "g" | "gesture" => {
            let raw_kind = unquote_rest(rest).to_ascii_lowercase();
            let kind = match raw_kind.as_str() {
                "" | "nod" => "nod",
                "shake" | "shake_head" | "no" => "shake_head",
                "tilt" | "tilt_curious" | "curious" => "tilt_curious",
                "wiggle" | "happy" | "happy_wiggle" => "happy_wiggle",
                "crouch" | "shy" | "crouch_shy" => "crouch_shy",
                other => return Err(format!("unknown gesture `{other}`")),
            };
            Ok(StreamCommand::Gesture {
                kind: kind.to_string(),
            })
        }
        "l" | "led" => {
            let raw = unquote_rest(rest).to_ascii_lowercase();
            let preset = match raw.as_str() {
                "idle" | "idle_breath" => "idle_breath",
                "listen" | "listening" | "listening_cyan" | "cyan" => "listening_cyan",
                "think" | "thinking" | "thinking_amber" | "amber" => "thinking_amber",
                "speak" | "speaking" | "speaking_wave" => "speaking_wave",
                "happy" | "rainbow" | "happy_rainbow" => "happy_rainbow",
                "alert" | "red" | "alert_red" => "alert_red",
                "off" => "off",
                other if !other.is_empty() && other.len() <= 32 => other,
                _ => return Err("led requires a preset name".into()),
            };
            Ok(StreamCommand::Led {
                preset: preset.to_string(),
            })
        }
        "trk" | "track" => {
            let arg = unquote_rest(rest).to_ascii_lowercase();
            if arg.is_empty() || arg == "off" || arg == "stop" || arg == "0" || arg == "none" {
                return Ok(StreamCommand::Track {
                    id: None,
                    start: false,
                });
            }
            let first = arg.split_whitespace().next().unwrap_or("");
            let id: u8 = first
                .parse()
                .map_err(|_| format!("invalid track target id `{first}`"))?;
            Ok(StreamCommand::Track {
                id: Some(id),
                start: true,
            })
        }
        "w" | "wait" => {
            let first = rest.split_whitespace().next().unwrap_or("");
            let ms: u64 = first
                .parse()
                .map_err(|_| format!("invalid wait ms `{first}`"))?;
            Ok(StreamCommand::Wait {
                ms: ms.clamp(50, 5000),
            })
        }
        "s" | "say" | "speak" => {
            let text = unquote_rest(rest);
            if text.is_empty() {
                return Err("say requires text".into());
            }
            Ok(StreamCommand::Say { text })
        }
        "goal" => {
            let raw = unquote_rest(rest);
            let lower = raw.to_ascii_lowercase();
            if raw.is_empty() || matches!(lower.as_str(), "clear" | "none" | "off" | "done" | "stop")
            {
                Ok(StreamCommand::Goal { text: None })
            } else {
                Ok(StreamCommand::Goal { text: Some(raw) })
            }
        }
        "ok" | "done" => Ok(StreamCommand::Done {
            text: unquote_rest(rest),
        }),
        "ask" => Ok(StreamCommand::Ask {
            text: unquote_rest(rest),
        }),
        "err" | "fail" => Ok(StreamCommand::Fail {
            text: unquote_rest(rest),
        }),
        "note" => Ok(StreamCommand::Note {
            text: unquote_rest(rest),
        }),
        _ => Err(format!("unknown verb `{verb}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compact_aliases_and_clamps() {
        let mut p = StreamCommandParser::new();
        let out = p.push("d 1.5 -0.4\nh -2.0 0.5\nk\nx\nup\ndn\nw 99999\n");
        let cmds: Vec<StreamCommand> = out
            .into_iter()
            .map(|o| match o {
                ParseOutcome::Command(c) => c,
                ParseOutcome::Invalid { line, reason } => panic!("unexpected invalid `{line}`: {reason}"),
            })
            .collect();
        assert_eq!(
            cmds,
            vec![
                StreamCommand::Drive {
                    forward: 1.0,
                    turn: -0.4,
                    gimbal_yaw: None,
                    pitch: None
                },
                StreamCommand::Head {
                    gimbal_yaw: -1.0,
                    pitch: 0.5
                },
                StreamCommand::Keep,
                StreamCommand::Stop,
                StreamCommand::Stand,
                StreamCommand::Sit,
                StreamCommand::Wait { ms: 5000 },
            ]
        );
    }

    #[test]
    fn handles_chunked_lines_fences_and_glued_quotes() {
        let mut p = StreamCommandParser::new();
        assert!(p.push("```text\nnote \"see").is_empty());
        let first = p.push(" red cup\" d 0.4 0.1\nok 找到了红杯子\n```");
        assert_eq!(first.len(), 3);
        assert_eq!(
            first[0],
            ParseOutcome::Command(StreamCommand::Note {
                text: "see red cup".into()
            })
        );
        assert_eq!(
            first[1],
            ParseOutcome::Command(StreamCommand::Drive {
                forward: 0.4,
                turn: 0.1,
                gimbal_yaw: None,
                pitch: None
            })
        );
        assert_eq!(
            first[2],
            ParseOutcome::Command(StreamCommand::Done {
                text: "找到了红杯子".into()
            })
        );
    }

    #[test]
    fn rejects_invalid_verbs_and_nan_inf() {
        assert!(parse_single_command("fly 1 0").is_err());
        assert!(parse_single_command("d NaN 0").is_err());
        assert!(parse_single_command("d inf 0").is_err());
        assert!(parse_single_command("d 0.5").is_err());
        assert!(parse_single_command("g backflip").is_err());
    }

    #[test]
    fn handles_apostrophes_and_semicolon_splitting() {
        let mut p = StreamCommandParser::new();
        let mut out = p.push("ask I can't see the door; which way?\nd 0.2 0; x");
        out.extend(p.finish());
        assert_eq!(
            out[0],
            ParseOutcome::Command(StreamCommand::Ask {
                text: "I can't see the door; which way?".into()
            })
        );
        assert_eq!(
            out[1],
            ParseOutcome::Command(StreamCommand::Drive {
                forward: 0.2,
                turn: 0.0,
                gimbal_yaw: None,
                pitch: None
            })
        );
        assert_eq!(out[2], ParseOutcome::Command(StreamCommand::Stop));
    }

    #[test]
    fn parses_global_odom_and_relative_step_commands() {
        assert_eq!(
            parse_single_command("go 1.25 -0.40 270").unwrap(),
            StreamCommand::Go { x: 1.25, y: -0.40, yaw_deg: Some(-90.0) }
        );
        assert_eq!(
            parse_single_command("wp (0.5m, 0.8m)").unwrap(),
            StreamCommand::Go { x: 0.5, y: 0.8, yaw_deg: None }
        );
        assert_eq!(
            parse_single_command("face -180deg").unwrap(),
            StreamCommand::Face { yaw_deg: 180.0 }
        );
        assert_eq!(
            parse_single_command("mv 1.2m -35deg").unwrap(),
            StreamCommand::MoveRel { dist_m: 1.2, turn_deg: -35.0 }
        );
        assert_eq!(
            parse_single_command("mv 9.0").unwrap(),
            StreamCommand::MoveRel { dist_m: 4.0, turn_deg: 0.0 }
        );
        assert!(parse_single_command("go 1.0").is_err());
        assert!(parse_single_command("go 500 0").is_err());
        assert!(parse_single_command("face").is_err());
        assert!(parse_single_command("mv").is_err());
        assert!(StreamCommand::Go { x: 1.0, y: 0.0, yaw_deg: None }.is_global_target());
        assert!(StreamCommand::MoveRel { dist_m: 1.0, turn_deg: 0.0 }.requires_robot());
        assert!(!StreamCommand::Drive { forward: 0.3, turn: 0.0, gimbal_yaw: None, pitch: None }.is_global_target());
    }
}
