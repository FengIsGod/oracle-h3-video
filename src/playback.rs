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
    if let Some(n) = t["length"].as_u64().filter(|&n| n > 0) {
        return Ok(n);
    }
    let url = t["url"].as_str().context("url")?;
    ensure!(allowed(url));
    let res = a
        .web
        .get(url)
        .header("range", "bytes=0-0")
        .header(
            "user-agent",
            v["http_headers"]["User-Agent"].as_str().unwrap_or_default(),
        )
        .send()
        .await?;
    if res.status() != 206 {
        eprintln!("media length HTTP {}", res.status().as_u16());
        anyhow::bail!("length unavailable");
    }
    Ok(res
        .headers()
        .get("content-range")
        .context("range")?
        .to_str()?
        .strip_prefix("bytes 0-0/")
        .context("length")?
        .parse()?)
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
