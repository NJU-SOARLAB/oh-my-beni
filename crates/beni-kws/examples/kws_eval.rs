use beni_kws::KwsEngine;
use std::path::PathBuf;

fn load_wav_16k(path: &std::path::Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("read wav");
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let len = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        if id == b"data" {
            let body = &bytes[pos + 8..(pos + 8 + len).min(bytes.len())];
            return body
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect();
        }
        pos += 8 + len + (len & 1);
    }
    bytes[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
        .collect()
}

fn eval_file(engine: &std::sync::Arc<KwsEngine>, path: &std::path::Path, robot_name: &str) {
    let pcm = load_wav_16k(path);
    let mut kws = engine.create_kws_stream(robot_name, &[]).expect("kws stream");
    let mut vad = engine.create_neural_vad(0.45, 0.20).expect("neural vad");

    let mut vad_spans: Vec<(f32, f32)> = Vec::new();
    let mut in_speech = false;
    let mut start_s = 0.0f32;
    let mut hits: Vec<String> = Vec::new();
    let mut idle_silence = 0usize;

    for (idx, chunk) in pcm.chunks(160).enumerate() {
        let t = idx as f32 * 0.01;
        let energy = (chunk.iter().map(|s| s * s).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
        let ns = vad.process(chunk);
        let voiced = ns && energy >= 0.008;
        if voiced && !in_speech {
            in_speech = true;
            start_s = t;
            idle_silence = 0;
        } else if !voiced && in_speech {
            in_speech = false;
            vad_spans.push((start_s, t));
        } else if !in_speech {
            idle_silence += 1;
            if idle_silence == 150 {
                kws.reset();
            }
        }
        if let Some(hit) = kws.accept_pcm(chunk) {
            let tag = if hit.high_confidence { "HC" } else { "BARE" };
            hits.push(format!("{tag}:{}@{t:.2}s", hit.keyword));
        }
    }
    if in_speech {
        vad_spans.push((start_s, pcm.len() as f32 / 16000.0));
    }
    for i in 0..40 {
        let t = pcm.len() as f32 / 16000.0 + i as f32 * 0.01;
        if let Some(hit) = kws.accept_pcm(&[0.0f32; 160]) {
            let tag = if hit.high_confidence { "HC" } else { "BARE" };
            hits.push(format!("{tag}:{}@{t:.2}s", hit.keyword));
        }
    }
    println!(
        "{:45} [{}] dur={:.2}s VAD={} hits={:?}",
        path.file_name().unwrap().to_string_lossy(),
        robot_name,
        pcm.len() as f32 / 16000.0,
        vad_spans.len(),
        hits
    );
}

fn main() {
    let mut args = std::env::args().skip(1);
    let robot_name = args.next().unwrap_or_else(|| "Beni".into());
    let engine = KwsEngine::load_auto(None);
    for p in args {
        eval_file(&engine, &PathBuf::from(p), &robot_name);
    }
}
