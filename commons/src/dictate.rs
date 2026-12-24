//! Dictation: recorded speech as a WAV, and its text from an OpenAI-compatible transcription
//! endpoint. (The app records; on macOS without an endpoint it uses the on-device recognizer.)

use anyhow::{Context, Result, bail};

use crate::store::Engine;

/// 16-bit PCM mono WAV of `samples` (−1…1) at `rate` Hz.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes()); // bytes per second
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1., 1.) * i16::MAX as f32) as i16).to_le_bytes());
    }
    out
}

/// Interleaved `channels`-channel audio at `from` Hz as mono at `to` Hz (averaged, then linear
/// interpolation: plenty for speech).
pub fn mono(samples: &[f32], channels: usize, from: u32, to: u32) -> Vec<f32> {
    let channels = channels.max(1);
    let m: Vec<f32> = samples.chunks(channels).map(|f| f.iter().sum::<f32>() / f.len() as f32).collect();
    if from == to || m.is_empty() {
        return m;
    }
    let n = (m.len() as u64 * to as u64 / from as u64) as usize;
    (0..n)
        .map(|i| {
            let x = i as f64 * from as f64 / to as f64;
            let (j, f) = (x.floor() as usize, (x - x.floor()) as f32);
            let a = m[j.min(m.len() - 1)];
            let b = m[(j + 1).min(m.len() - 1)];
            a + (b - a) * f
        })
        .collect()
}

/// The text of a WAV, from `POST {base}/audio/transcriptions` (OpenAI's shape).
pub async fn transcribe(engine: &Engine, wav: Vec<u8>, language: Option<&str>) -> Result<String> {
    let Engine::Openai { base, key, model } = engine else { bail!("dictation needs an OpenAI-compatible transcription endpoint") };
    let mut form = reqwest::multipart::Form::new()
        .text("model", model.clone())
        .text("response_format", "json")
        .part("file", reqwest::multipart::Part::bytes(wav).file_name("speech.wav").mime_str("audio/wav")?);
    if let Some(l) = language {
        form = form.text("language", l.to_string());
    }
    let mut req = reqwest::Client::new().post(format!("{}/audio/transcriptions", base.trim_end_matches('/'))).multipart(form);
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let res = req.send().await.context("transcription endpoint")?;
    let status = res.status();
    let body = res.text().await?;
    if !status.is_success() {
        bail!("transcription: {status}: {}", body.chars().take(300).collect::<String>());
    }
    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body));
    Ok(v["text"].as_str().or(v.as_str()).unwrap_or_default().trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_and_resampling() {
        let w = wav(&[0., 1., -1.], 16_000);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 16_000);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), i16::MAX);
        // 48 kHz stereo → 16 kHz mono: a third of the frames.
        let st: Vec<f32> = (0..4800).flat_map(|_| [0.5, 0.5]).collect();
        let m = mono(&st, 2, 48_000, 16_000);
        assert_eq!(m.len(), 1600);
        assert!(m.iter().all(|s| (s - 0.5).abs() < 1e-6));
    }

    /// The multipart request a whisper server expects: model, language, the file.
    #[tokio::test]
    async fn posts_the_openai_shape() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut req = Vec::new();
            let mut buf = vec![0; 1 << 16];
            // Read until the multipart body's closing boundary.
            while !String::from_utf8_lossy(&req).contains("--\r\n") {
                let n = s.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&buf[..n]);
            }
            let body = r#"{"text":" hola mundo "}"#;
            s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            String::from_utf8_lossy(&req).into_owned()
        });
        let e = Engine::Openai { base: format!("http://{addr}/v1"), key: "k".into(), model: "whisper-1".into() };
        let text = transcribe(&e, wav(&[0.; 160], 16_000), Some("es")).await.unwrap();
        let req = server.await.unwrap();
        assert_eq!(text, "hola mundo");
        assert!(req.starts_with("POST /v1/audio/transcriptions"));
        assert!(req.contains("authorization: Bearer k") || req.contains("Authorization: Bearer k"));
        for field in ["name=\"model\"", "whisper-1", "name=\"language\"", "name=\"file\"; filename=\"speech.wav\"", "RIFF"] {
            assert!(req.contains(field), "missing {field}");
        }
    }
}
