use crate::{allowed, Media};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{cmp::Reverse, future::Future, time::Duration};

fn number(t: &Value, key: &str) -> u64 {
    t[key].as_u64().unwrap_or(0)
}
fn video_rank(t: &Value) -> (u64, u64, u64, u64) {
    (
        number(t, "height"),
        number(t, "fps"),
        number(t, "width"),
        number(t, "bitrate"),
    )
}
fn ranked(formats: &[Value], linux: bool) -> (Vec<usize>, Vec<usize>) {
    let (mut videos, mut audio) = (Vec::new(), Vec::new());
    for (i, t) in formats.iter().enumerate() {
        if t["ext"] != "mp4" {
            continue;
        }
        let video = t["vcodec"].as_str().unwrap_or_default();
        let sound = t["acodec"].as_str().unwrap_or_default();
        let aac = sound.starts_with("mp4a");
        if video == "none" && aac {
            audio.push(i)
        } else if (match video
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "avc1" | "avc3" | "h264" | "hvc1" | "hev1" | "hevc" | "h265" => true,
            "av01" | "vp09" | "vp9" => !linux,
            _ => false,
        }) && (sound == "none" || aac)
            && number(t, "height") > 0
        {
            videos.push(i)
        }
    }
    videos.sort_by_key(|&i| Reverse(video_rank(&formats[i])));
    audio.sort_by_key(|&i| {
        let t = &formats[i];
        Reverse((
            t["default_audio"] == true,
            number(t, "bitrate"),
            number(t, "channels"),
            number(t, "sample_rate"),
        ))
    });
    (videos, audio)
}
fn valid_sample(total: u64, sample: &[u8]) -> bool {
    total >= 32 && sample.len() == 32 && &sample[4..8] == b"ftyp"
}
async fn length(a: &Media, t: &Value) -> Result<u64> {
    let url = t["url"].as_str().context("url")?;
    ensure!(allowed(url));
    let mut res = a
        .media_request(url, t)
        .header("range", "bytes=0-31")
        .send()
        .await
        .context("media request")?;
    ensure!(res.status() == 206, "media HTTP {}", res.status().as_u16());
    let total = res
        .headers()
        .get("content-range")
        .context("range")?
        .to_str()?
        .strip_prefix("bytes 0-31/")
        .context("length")?
        .parse::<u64>()?;
    let mut sample = Vec::with_capacity(32);
    while let Some(chunk) = res.chunk().await.context("media chunk")? {
        ensure!(sample.len() + chunk.len() <= 32, "oversized range");
        sample.extend_from_slice(&chunk);
    }
    ensure!(valid_sample(total, &sample), "invalid media sample");
    Ok(total)
}
type Pick = (usize, u64);

// A muxed video already carries sound. A silent video is eligible only
// alongside a verified audio-only stream from this same video ID.
async fn select<F, Fut>(formats: &[Value], linux: bool, probe: F) -> Option<Vec<Pick>>
where
    F: Fn(usize) -> Fut,
    Fut: Future<Output = Option<u64>>,
{
    let (videos, audio) = ranked(formats, linux);
    eprintln!("candidates video={} audio={}", videos.len(), audio.len());
    let mut audio_pick = None;
    let mut checked = audio.is_empty();
    for i in videos {
        let split = formats[i]["acodec"] == "none";
        if split && checked && audio_pick.is_none() {
            continue;
        }
        let size = if split && !checked {
            let first_audio = async {
                for &j in &audio {
                    if let Some(n) = probe(j).await {
                        return Some((j, n));
                    }
                }
                None
            };
            let (v, sound) = tokio::join!(probe(i), first_audio);
            audio_pick = sound;
            checked = true;
            v
        } else {
            probe(i).await
        };
        let Some(n) = size else { continue };
        if !split {
            return Some(vec![(i, n)]);
        }
        if let Some(sound) = audio_pick {
            return Some(vec![(i, n), sound]);
        }
    }
    None
}

pub async fn manifest(a: &Media, v: &mut Value, linux: bool) -> Result<Value> {
    let formats = v["formats"].as_array().context("formats")?;
    let picks = select(formats, linux, |i| {
        let t = &formats[i];
        async move {
            let start = std::time::Instant::now();
            let result = tokio::time::timeout(Duration::from_secs(4), length(a, t))
                .await
                .context("timeout")
                .and_then(|r| r);
            // Never log error chains: reqwest errors may include signed URLs.
            eprintln!(
                "probe source={} itag={} ms={} result={}",
                t["source"],
                t["format_id"],
                start.elapsed().as_millis(),
                match &result {
                    Ok(_) => "ok".to_string(),
                    Err(e) => e.to_string(),
                }
            );
            result.ok()
        }
    })
    .await
    .context("no playable source")?;
    let video = &formats[picks[0].0];
    let mut tracks = vec![];
    for &(i, n) in &picks {
        let t = &formats[i];
        tracks.push(
            json!({"id":t["format_id"],"length":n,"audio":t["vcodec"]=="none",
            "ext":t["ext"],"video_codec":t["vcodec"],"audio_codec":t["acodec"],
            "bitrate":t["bitrate"],"source":t["source"]}),
        );
    }
    let result = json!({"title":v["title"],"duration":v["duration"],"width":video["width"],"height":video["height"],"fps":video["fps"],
        "tracks":tracks,"web_availability":v["web_availability"]});
    // Two clients can offer the same itag or multiple language variants.
    // Resolve the public numeric ID to the exact URL and UA that passed.
    let chosen = picks
        .iter()
        .map(|&(i, _)| formats[i].clone())
        .collect::<Vec<_>>();
    let mut seen = std::collections::HashSet::new();
    let all = std::mem::take(v["formats"].as_array_mut().unwrap());
    v["formats"] = Value::Array(
        chosen
            .into_iter()
            .chain(all)
            .filter(|t| seen.insert(t["format_id"].as_str().unwrap_or_default().to_owned()))
            .collect(),
    );
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Vec<Value> {
        vec![
            json!({"source":"WEB","ext":"mp4","height":360,"vcodec":"avc1","acodec":"mp4a"}),
            json!({"source":"TV","ext":"mp4","height":1080,"vcodec":"avc1","acodec":"none"}),
            json!({"source":"WEB","ext":"webm","height":2160,"vcodec":"vp09","acodec":"none"}),
            json!({"source":"TV","ext":"webm","acodec":"opus","vcodec":"none","bitrate":160000,"default_audio":true}),
            json!({"source":"WEB","ext":"mp4","acodec":"mp4a","vcodec":"none","bitrate":128000,"default_audio":true}),
            json!({"source":"TV","ext":"mp4","acodec":"mp4a","vcodec":"none","bitrate":192000,"default_audio":false}),
        ]
    }
    #[tokio::test]
    async fn highest_compatible_video_and_default_audio_across_sources() {
        let mut f = fixture();
        assert_eq!(
            select(&f, true, |_| async { Some(32) }).await,
            Some(vec![(1, 32), (4, 32)])
        );
        f.push(json!({"ext":"mp4","height":1080,"fps":60,"vcodec":"avc1","acodec":"none"}));
        f.push(json!({"ext":"mp4","height":2160,"fps":60,"vcodec":"avc1","acodec":"none"}));
        f.push(json!({"ext":"mp4","acodec":"mp4a","vcodec":"none","bitrate":160000,"default_audio":true}));
        assert_eq!(
            select(&f, true, |_| async { Some(32) }).await,
            Some(vec![(7, 32), (8, 32)])
        );
    }
    #[tokio::test]
    async fn failure_falls_back_without_silent_or_duplicate_audio() {
        let mut f = fixture();
        assert_eq!(
            select(&f, true, |i| async move { (i != 4).then_some(32) }).await,
            Some(vec![(1, 32), (5, 32)])
        );
        assert_eq!(
            select(&f, true, |i| async move { (i != 1).then_some(32) }).await,
            Some(vec![(0, 32)])
        );
        assert_eq!(
            select(&f, true, |i| async move { (i < 3).then_some(32) }).await,
            Some(vec![(0, 32)])
        );
        assert_eq!(select(&f[1..3], true, |_| async { Some(32) }).await, None);
        f[0]["height"] = json!(1080);
        f[0]["fps"] = json!(60);
        assert_eq!(
            select(&f, true, |_| async { Some(32) }).await,
            Some(vec![(0, 32)])
        );
    }
    #[tokio::test]
    async fn codec_profiles_and_fallback() {
        let mut f = fixture();
        for (codec, height) in [("hev1.1", 2160), ("hvc1.2", 4320), ("av01.0", 8640)] {
            f.push(json!({"ext":"mp4","height":height,"vcodec":codec,"acodec":"none"}));
        }
        assert_eq!(ranked(&f, true).0, vec![7, 6, 1, 0]);
        assert_eq!(ranked(&f, false).0[0], 8);
        assert_eq!(
            select(&f, true, |i| async move { (i != 7).then_some(32) }).await,
            Some(vec![(6, 32), (4, 32)])
        );
    }
    #[test]
    fn validate_container() {
        let mut buf = [0; 32];
        assert!(!valid_sample(100, &buf));
        buf[4..8].copy_from_slice(b"ftyp");
        assert!(valid_sample(100, &buf));
        assert!(!valid_sample(100, &buf[..8]));
        assert!(!valid_sample(10, &buf));
    }
}
