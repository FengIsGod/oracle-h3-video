use crate::{allowed, State};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

fn choose<'a>(v: &'a Value) -> Option<(&'a Value, Option<&'a Value>)> {
    let tracks = v["formats"].as_array()?;
    let video = tracks.iter().filter(|t| {
        t["ext"] == "mp4"
            && t["vcodec"].as_str().is_some_and(|s| s.starts_with("avc1"))
            && t["height"].as_u64().is_some_and(|n| n <= 1080)
    });
    let audio = tracks.iter().find(|t| {
        t["vcodec"] == "none" && t["acodec"].as_str().is_some_and(|s| s.starts_with("mp4a"))
    });
    let best = video
        .filter(|t| audio.is_some() || t["acodec"] != "none")
        .max_by_key(|t| t["height"].as_u64())?;
    Some((
        best,
        if best["acodec"] == "none" {
            audio
        } else {
            None
        },
    ))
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
pub async fn manifest(a: &State, v: &Value) -> Result<Value> {
    let (video, audio) = choose(v).context("no AVC/AAC")?;
    let mut tracks =
        vec![json!({"id":video["format_id"],"length":length(a,v,video).await?,"audio":false})];
    if let Some(t) = audio {
        tracks.push(json!({"id":t["format_id"],"length":length(a,v,t).await?,"audio":true}));
    }
    Ok(
        json!({"title":v["title"],"height":video["height"],"duration":v["duration"],"tracks":tracks}),
    )
}
#[test]
fn requires_audio() {
    let mut v = json!({"formats":[{"ext":"mp4","vcodec":"avc1","height":720,"acodec":"none"}]});
    assert!(choose(&v).is_none());
    v["formats"]
        .as_array_mut()
        .unwrap()
        .push(json!({"vcodec":"none","acodec":"mp4a.40.2"}));
    assert!(choose(&v).unwrap().1.is_some());
}
