use crate::{allowed, State};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

fn ranked(v: &Value) -> (Vec<&Value>, Vec<&Value>) {
    let mut videos = Vec::new();
    let mut audio = Vec::new();
    for t in v["formats"].as_array().into_iter().flatten() {
        if t["ext"] != "mp4" {
            continue;
        }
        if t["vcodec"] == "none" && t["acodec"].as_str().is_some_and(|s| s.starts_with("mp4a")) {
            audio.push(t);
        } else if t["vcodec"].as_str().is_some_and(|s| s.starts_with("avc1"))
            && t["height"]
                .as_u64()
                .is_some_and(|n| (1..=1080).contains(&n))
        {
            videos.push(t);
        }
    }
    let number = |t: &Value, key: &str| t[key].as_u64().unwrap_or(0);
    videos.sort_by_key(|t| {
        std::cmp::Reverse((number(t, "height"), number(t, "fps"), number(t, "bitrate")))
    });
    audio.sort_by_key(|t| std::cmp::Reverse((t["default_audio"] == true, number(t, "bitrate"))));
    if audio.is_empty() {
        videos.retain(|t| t["acodec"] != "none");
    }
    (videos, audio)
}
async fn length(a: &State, v: &Value, t: &Value) -> Result<u64> {
    let url = t["url"].as_str().context("url")?;
    ensure!(allowed(url));
    let mut res = a
        .media_request(url, v)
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
    ensure!(valid_sample(total, &sample), "invalid MP4 sample");
    Ok(total)
}
fn valid_sample(total: u64, sample: &[u8]) -> bool {
    total >= 32 && sample.len() == 32 && &sample[4..8] == b"ftyp"
}
#[test]
fn reject_unplayable_media() {
    let mut b = [0; 32];
    assert!(!valid_sample(100, &b));
    b[4..8].copy_from_slice(b"ftyp");
    assert!(valid_sample(100, &b));
    assert!(!valid_sample(100, &b[..12]));
    assert!(!valid_sample(10, &b));
}
async fn probe(a: &State, v: &Value, t: &Value, audio: bool) -> Option<Value> {
    let n = tokio::time::timeout(std::time::Duration::from_secs(4), length(a, v, t))
        .await
        .ok()?
        .ok()?;
    Some(json!({"id":t["format_id"],"length":n,"audio":audio}))
}
async fn first_audio(a: &State, v: &Value, tracks: &[&Value]) -> Option<Value> {
    for t in tracks.iter().take(3) {
        if let Some(verified) = probe(a, v, t, true).await {
            return Some(verified);
        }
    }
    None
}
pub async fn manifest(a: &State, v: &Value) -> Result<Value> {
    let (videos, audio) = ranked(v);
    let mut verified_audio = None;
    let mut tried_audio = false;
    for t in videos {
        let split = t["acodec"] == "none";
        if split && tried_audio && verified_audio.is_none() {
            continue;
        }
        let video = if split && !tried_audio {
            let (video, sound) = tokio::join!(probe(a, v, t, false), first_audio(a, v, &audio));
            verified_audio = sound;
            tried_audio = true;
            video
        } else {
            probe(a, v, t, false).await
        };
        let Some(video) = video else { continue };
        let mut tracks = vec![video];
        if split {
            let Some(sound) = verified_audio.as_ref() else {
                continue;
            };
            tracks.push(sound.clone());
        }
        return Ok(
            json!({"title":v["title"],"height":t["height"],"duration":v["duration"],"tracks":tracks}),
        );
    }
    anyhow::bail!("no verified AVC/AAC tracks")
}
#[test]
fn rank_split_and_fallback() {
    let mut v = json!({"formats":[
        {"ext":"mp4","vcodec":"avc1","height":360,"acodec":"mp4a"},
        {"ext":"mp4","vcodec":"avc1","height":720,"acodec":"none"},
        {"ext":"mp4","vcodec":"avc1","height":1080,"acodec":"none"},
        {"ext":"mp4","vcodec":"avc1","height":2160,"acodec":"none"}
    ]});
    assert_eq!(ranked(&v).0.len(), 1);
    for (rate, default) in [(192000, false), (64000, true), (128000, true)] {
        v["formats"].as_array_mut().unwrap().push(json!({"ext":"mp4","vcodec":"none","acodec":"mp4a.40.2","bitrate":rate,"default_audio":default}));
    }
    let (video, audio) = ranked(&v);
    assert_eq!(
        video
            .iter()
            .map(|t| t["height"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1080, 720, 360]
    );
    assert_eq!(audio[0]["bitrate"], 128000);
}
