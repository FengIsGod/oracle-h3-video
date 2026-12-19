use crate::scripts::Script;
use anyhow::{ensure, Context, Result};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};
use url::Url;
const WEB: &str = "https://www.youtube.com";
const UA:&str="Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
async fn fetch(req: RequestBuilder) -> Result<String> {
    let mut res = req.send().await.context("send")?;
    if !res.status().is_success() {
        let stage = match res.url().path() {
            "/watch" => "watch",
            "/results" => "search",
            "/youtubei/v1/player" => "player",
            _ => "script",
        };
        anyhow::bail!("{stage} HTTP {}", res.status().as_u16());
    }
    let mut buf = Vec::new();
    while let Some(b) = res.chunk().await.context("read")? {
        ensure!(buf.len() + b.len() <= 8 * 1024 * 1024, "size");
        buf.extend(b)
    }
    String::from_utf8(buf).context("encoding")
}
fn embedded(page: &str, label: &str) -> Result<Value> {
    let tail = page.split_once(label).context("missing data")?.1;
    serde_json::Deserializer::from_str(tail)
        .into_iter()
        .next()
        .context("empty")?
        .context("json")
}
fn search(v: &Value, out: &mut Vec<Value>) {
    if out.len() >= 10 {
        return;
    }
    if let Some(x) = v.get("videoRenderer") {
        if let (Some(id), Some(title)) = (
            x["videoId"].as_str(),
            x.pointer("/title/runs/0/text").and_then(Value::as_str),
        ) {
            if super::valid(id) {
                out.push(json!({"id":id,"title":title}))
            }
        }
    } else {
        match v {
            Value::Object(m) => m.values().for_each(|x| search(x, out)),
            Value::Array(a) => a.iter().for_each(|x| search(x, out)),
            _ => (),
        }
    }
}
fn field(s: &str, key: &str) -> Option<String> {
    url::form_urlencoded::parse(s.as_bytes())
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
}
struct Track {
    url: Url,
    sig: Option<String>,
    sp: String,

    meta: Value,
}
fn track(x: &Value) -> Option<Track> {
    if x["drmFamilies"].as_array().is_some_and(|f| !f.is_empty()) || !x["drmTrackType"].is_null() {
        return None;
    }
    let c = x["signatureCipher"].as_str().unwrap_or_default();
    let raw = x["url"]
        .as_str()
        .map(String::from)
        .or_else(|| field(c, "url"))?;
    if !super::allowed(&raw) {
        return None;
    }
    let mime = x["mimeType"].as_str()?;
    let (kind, ext) = mime.split(';').next()?.split_once('/')?;
    if !matches!(kind, "video" | "audio") || !matches!(ext, "mp4" | "webm") {
        return None;
    }
    let mut codecs = mime
        .split("codecs=\"")
        .nth(1)?
        .split('"')
        .next()?
        .split(',')
        .map(str::trim);
    let first = codecs.next()?;
    let (video, audio) = if kind == "audio" {
        ("none", first)
    } else {
        (first, codecs.next().unwrap_or("none"))
    };
    let id = x["itag"].as_u64()?.to_string();
    Some(Track {
        url: Url::parse(&raw).ok()?,
        sig: field(c, "s"),
        sp: field(c, "sp").unwrap_or_else(|| "signature".into()),
        meta: json!({
            "bitrate":x["bitrate"],"fps":x["fps"],"width":x["width"],"height":x["height"],
            "default_audio":x.pointer("/audioTrack/audioIsDefault"),"channels":x["audioChannels"],
            "sample_rate":x["audioSampleRate"].as_str().and_then(|s|s.parse::<u64>().ok()),
            "length":x["contentLength"].as_str().and_then(|s|s.parse::<u64>().ok()),
            "format_id":id,"protocol":"https","ext":ext,"vcodec":video,"acodec":audio
        }),
    })
}
fn tracks(v: &Value) -> Vec<Track> {
    ["adaptiveFormats", "formats"]
        .into_iter()
        .flat_map(|k| v["streamingData"][k].as_array().into_iter().flatten())
        .filter_map(track)
        .collect()
}
fn availability(page: &Value) -> Value {
    let d = &page["streamingData"];
    let formats = d["adaptiveFormats"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    json!({
        "sabr_advertised":d["serverAbrStreamingUrl"].as_str().is_some_and(|s|!s.is_empty()),
        "sabr_supported":false,
        "adaptive_listed":formats.len(),
        "adaptive_direct_candidates":formats.iter().filter_map(track).count(),
        "max_advertised_height":formats.iter().filter_map(|t|t["height"].as_u64()).max()
    })
}
#[derive(Debug)]
pub struct NoSource(pub Value);
impl std::fmt::Display for NoSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no playable source")
    }
}
impl std::error::Error for NoSource {}
#[test]
fn sabr_is_metadata_not_a_direct_candidate() {
    let page = json!({"streamingData":{"serverAbrStreamingUrl":"private","adaptiveFormats":[{"itag":137,"height":1080}],"formats":[{"url":"https://abc.googlevideo.com/media","itag":18,"mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\""}]}});
    let info = availability(&page);
    assert_eq!(info["sabr_advertised"], true);
    assert_eq!(info["adaptive_direct_candidates"], 0);
    assert!(!info.to_string().contains("private"));
    let t = tracks(&page);
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].meta["acodec"], "mp4a.40.2");
}
fn solve(js: Arc<Script>, items: Vec<Track>, web_track: bool) -> Result<Vec<Value>> {
    let mut ns: Vec<_> = items
        .iter()
        .filter_map(|t| field(t.url.query().unwrap_or(""), "n"))
        .collect();
    ns.sort();
    ns.dedup();
    let sigs: std::collections::BTreeSet<_> = items.iter().filter_map(|t| t.sig.clone()).collect();
    let (answers, signatures) = if ns.is_empty() && sigs.is_empty() {
        (HashMap::new(), HashMap::new())
    } else {
        if web_track {
            crate::web_player::transform(&js, ns, sigs.into_iter().collect())?
        } else {
            crate::player::transform(&js.text, ns, sigs.into_iter().collect())?
        }
    };
    let mut out = vec![];
    for mut t in items {
        if let Some(sig) = t.sig {
            t.url
                .query_pairs_mut()
                .append_pair(&t.sp, signatures.get(&sig).context("signature")?);
        }
        if let Some(n) = field(t.url.query().unwrap_or(""), "n").filter(|_| !js.text.is_empty()) {
            let Some(val) = answers.get(&n) else { continue };
            let pairs: Vec<_> = t
                .url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            t.url.query_pairs_mut().clear().extend_pairs(
                pairs
                    .iter()
                    .map(|(k, v)| (k, if k == "n" { val } else { v })),
            );
        }
        t.meta["url"] = json!(t.url.as_str());
        out.push(t.meta)
    }
    ensure!(!out.is_empty(), "no solved urls");
    Ok(out)
}
fn session_header(data: &[u8]) -> Result<(Vec<(&str, &str)>, String)> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    let cookies: Vec<_> = std::str::from_utf8(data)?
        .lines()
        .filter_map(|line| {
            let f: Vec<_> = line.split('\t').collect();
            if f.len() != 7 || f[2] != "/" {
                return None;
            }
            let exp = f[4].parse::<u64>().ok()?;
            (exp == 0 || exp > now).then_some((f[5], f[6]))
        })
        .collect();
    ensure!(!cookies.is_empty(), "cookies expired");
    let header = cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    Ok((cookies, header))
}

// Only accept a positive flag in a parsed YouTube configuration object.
// Other scripts, recommendations and user-generated text are not login evidence.
fn login_flag(html: &str) -> Result<bool> {
    html.split("ytcfg.set(")
        .skip(1)
        .filter_map(|tail| {
            let config = serde_json::Deserializer::from_str(tail)
                .into_iter::<Value>()
                .next()?
                .ok()?;
            config.get("LOGGED_IN")?.as_bool()
        })
        .next()
        .context("missing login flag")
}
pub async fn logged_in(web: &Client, data: &[u8]) -> Result<bool> {
    let Ok((_, header)) = session_header(data) else {
        return Ok(false);
    };
    let html = fetch(
        web.get("https://www.youtube.com/watch?v=jNQXAC9IVRw")
            .header("cookie", header)
            .header("user-agent", UA),
    )
    .await?;
    login_flag(&html)
}
#[test]
fn require_explicit_login() {
    assert!(login_flag(r#"ytcfg.set({"LOGGED_IN":true});"#).unwrap());
    assert!(!login_flag(r#"ytcfg.set({"LOGGED_IN":false});"#).unwrap());
    assert!(login_flag(r#"{"LOGGED_IN":true}"#).is_err());
    assert!(login_flag(r#"ytcfg.set({"LOGGED_IN":"true"});"#).is_err());
    assert!(session_header(b".youtube.com\tTRUE\t/\tTRUE\t1\tTEST\tvalue").is_err());
}
fn revision(html: &str) -> Result<&str> {
    let version = html
        .split_once("/s/player/")
        .context("version")?
        .1
        .split('/')
        .next()
        .context("version")?;
    ensure!(
        version.len() == 8 && version.bytes().all(|b| b.is_ascii_hexdigit()),
        "version"
    );

    Ok(version)
}
async fn web_script(state: &super::State, version: &str) -> Result<Arc<Script>> {
    state
        .scripts
        .web
        .get(
            version,
            fetch(state.web.get(format!(
                "{WEB}/s/player/{version}/tv-player-ias.vflset/tv-player-ias.js"
            ))),
        )
        .await
}
pub async fn warm(state: &super::State) -> Result<()> {
    // Read only public script metadata, without sending the account session.
    let start = Instant::now();
    let html = fetch(
        state
            .web
            .get("https://www.youtube.com/watch?v=jNQXAC9IVRw")
            .header("user-agent", UA),
    )
    .await?;
    let script = web_script(state, revision(&html)?).await?;
    drop(html);
    tokio::task::spawn_blocking(move || crate::web_player::prepare(&script)).await??;
    eprintln!("WEB warm_ms={}", start.elapsed().as_millis());
    Ok(())
}
#[test]
fn restrict_player_version() {
    assert_eq!(revision("/s/player/1234abcd/test").unwrap(), "1234abcd");
    assert!(revision("/s/player/../unknown").is_err());
}
pub async fn resolve(
    state: &super::State,
    data: &[u8],
    target: &str,
    linux: bool,
) -> Result<Value> {
    let web = &state.web;
    let (cookies, header) = session_header(data)?;
    let get = |u: &str| {
        web.get(u)
            .header("cookie", &header)
            .header("user-agent", UA)
    };
    if let Some(q) = target.strip_prefix("ytsearch10:") {
        let html =
            fetch(get("https://www.youtube.com/results").query(&[("search_query", q)])).await?;
        ensure!(login_flag(&html)?, "login required");
        let mut entries = vec![];
        search(&embedded(&html, "ytInitialData = ")?, &mut entries);
        return Ok(json!({"entries":entries}));
    }
    let id = target
        .strip_prefix("https://www.youtube.com/watch?v=")
        .context("target")?;
    ensure!(super::valid(id), "id");
    let started = Instant::now();
    let html = fetch(get(target)).await?;
    ensure!(login_flag(&html)?, "login required");
    let page = embedded(&html, "ytInitialPlayerResponse = ")?;
    let web_received = Instant::now();
    let watch_ms = started.elapsed().as_millis();
    let version = revision(&html)?;
    let d = &page["videoDetails"];
    let mut subtitles = json!({});
    for cap in page
        .pointer("/captions/playerCaptionsTracklistRenderer/captionTracks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(lang), Some(link)) = (cap["languageCode"].as_str(), cap["baseUrl"].as_str()) {
            if cap["kind"] != "asr" {
                subtitles[lang] = json!([{"ext":"vtt","url":format!("{link}&fmt=vtt")}]);
            }
        }
    }
    let mut base = json!({"web_availability":availability(&page),"title":d["title"],"duration":d["lengthSeconds"].as_str().and_then(|s|s.parse::<u64>().ok()),"thumbnail":format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),"subtitles":subtitles});
    let web_items =
        if page["playabilityStatus"]["status"] == "OK" && page["videoDetails"]["videoId"] == id {
            tracks(&page)
        } else {
            vec![]
        };
    let web_available = !web_items.is_empty();
    let tv = async {
        if web_available
            && state
                .scripts
                .tv_retry
                .lock()
                .await
                .is_some_and(|t| t > Instant::now())
        {
            anyhow::bail!("cooldown");
        }
        let wait = Duration::from_secs(30);
        let result = tokio::time::timeout(wait, tv_tracks(state, id, version, &header, &cookies))
            .await
            .context("TV deadline")
            .and_then(|r| r);
        if let Err(e) = &result {
            if matches!(e.to_string().as_str(), "player HTTP 403") {
                *state.scripts.tv_retry.lock().await =
                    Some(Instant::now() + Duration::from_secs(120));
            }
        }
        let (script, items, delay) = result?;
        let received = Instant::now();
        let rows = candidate(state, script, items, false).await?;
        ready("TV", received, delay, rows).await
    };
    let web_page = async {
        ensure!(web_available, "no WEB tracks");
        let script = web_script(state, version).await?;
        let rows = candidate(state, script, web_items, true).await?;
        ready("WEB", web_received, crate::availability::delay(&page), rows).await
    };
    let (tv, web_result) = tokio::join!(tv, web_page);
    let mut formats = Vec::new();
    for (name, result) in [("TV", tv), ("WEB", web_result)] {
        match result {
            Ok(rows) => formats.extend(rows),
            Err(e) => eprintln!(
                "{name} unavailable: {:.35}",
                e.to_string().split(':').next().unwrap_or_default()
            ),
        }
    }
    base["formats"] = Value::Array(formats);
    base["http_headers"] = json!({"User-Agent":UA});
    let playback = crate::playback::manifest(state, &mut base, linux)
        .await
        .map_err(|_| NoSource(base["web_availability"].clone()))?;
    eprintln!(
        "selected {} height={} tracks={} watch_ms={watch_ms} total_ms={}",
        playback["tracks"][0]["source"],
        playback["height"],
        playback["tracks"].as_array().map_or(0, Vec::len),
        started.elapsed().as_millis()
    );
    base["playback"] = playback;
    Ok(base)
}
async fn ready(
    source: &str,
    received: Instant,
    delay: Duration,
    rows: Vec<Value>,
) -> Result<Vec<Value>> {
    let remaining = delay.saturating_sub(received.elapsed());
    eprintln!(
        "{source} available_ms={} remaining_ms={}",
        delay.as_millis(),
        remaining.as_millis()
    );
    ensure!(
        remaining <= Duration::from_secs(60),
        "availability exceeds request budget"
    );
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    Ok(rows)
}
async fn candidate(
    state: &super::State,
    script: Arc<Script>,
    items: Vec<Track>,
    is_web: bool,
) -> Result<Vec<Value>> {
    ensure!(!items.is_empty(), "no direct media");
    let cached = script.prepared.get().is_some();
    let start = Instant::now();
    let solved = tokio::task::spawn_blocking(move || solve(script, items, is_web))
        .await
        .context("join")?;
    if solved.is_err() {
        let slot = if is_web {
            &state.scripts.web
        } else {
            &state.scripts.tv
        };
        slot.clear().await;
    }
    let mut result = solved?;
    for t in &mut result {
        t["source"] = json!(if is_web { "WEB" } else { "TV" });
        t["http_headers"] = json!({"User-Agent":if is_web{UA}else{MEDIA_UA}});
    }
    if is_web {
        eprintln!(
            "WEB prepared_hit={cached} solve_ms={}",
            start.elapsed().as_millis()
        );
    }
    Ok(result)
}
const MEDIA_UA: &str = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version";
async fn tv_tracks(
    state: &super::State,
    id: &str,
    version: &str,
    header: &str,
    cookies: &[(&str, &str)],
) -> Result<(Arc<Script>, Vec<Track>, Duration)> {
    let web = &state.web;
    let js = state
        .scripts
        .tv
        .get(
            version,
            fetch(web.get(format!(
                "{WEB}/s/player/{version}/player_ias_tcl.vflset/en_US/base.js"
            ))),
        )
        .await?;
    let sts = js
        .text
        .split_once("signatureTimestamp:")
        .and_then(|(_, s)| {
            s.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u64>()
                .ok()
        })
        .context("timestamp")?;
    let mut req = web
        .post(format!("{WEB}/youtubei/v1/player"))
        .header("cookie", header)
        .header("origin", WEB)
        .header("x-youtube-client-name", "7")
        .header("x-youtube-client-version", "5.20260707")
        .header("user-agent", MEDIA_UA)
        .header("content-type", "application/json");
    if let Some((_, sid)) = cookies
        .iter()
        .find(|(k, _)| *k == "SAPISID" || *k == "__Secure-3PAPISID")
    {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let hash = hex::encode(Sha1::digest(format!("{now} {sid} {WEB}")));
        req = req
            .header("authorization", format!("SAPISIDHASH {now}_{hash}"))
            .header("x-origin", WEB);
    }
    let body = json!({"videoId":id,"context":{"client":{"clientName":"TVHTML5","clientVersion":"5.20260707","userAgent":MEDIA_UA}},"playbackContext":{"contentPlaybackContext":{"signatureTimestamp":sts}}});

    let player: Value =
        serde_json::from_str(&fetch(req.body(body.to_string())).await?).context("player json")?;
    ensure!(
        player["playabilityStatus"]["status"] == "OK" && player["videoDetails"]["videoId"] == id,
        "TV unavailable"
    );
    Ok((js, tracks(&player), crate::availability::delay(&player)))
}
#[test]
fn test_embedded() {
    assert_eq!(
        embedded("var x = {\"a\":42};more", "x = ").unwrap()["a"],
        42
    );
}
