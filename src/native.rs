use anyhow::{ensure, Context, Result};
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use url::Url;
use ytdlp_ejs::{JsChallengeOutput, JsChallengeResponse, RuntimeType};
const WEB: &str = "https://www.youtube.com";
const UA:&str="Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
async fn fetch(req: RequestBuilder) -> Result<String> {
    let mut res = req
        .send()
        .await
        .context("send")?
        .error_for_status()
        .context("http")?;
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
fn tracks(v: &Value) -> Vec<Track> {
    ["adaptiveFormats","formats"].into_iter().flat_map(|k|v["streamingData"][k].as_array().into_iter().flatten()).filter_map(|x|{
let c=x["signatureCipher"].as_str().unwrap_or_default();
let raw=x["url"].as_str().map(String::from).or_else(||field(c,"url"))?;
if !super::allowed(&raw){return None}
let mime=x["mimeType"].as_str()?;
let codec=mime.split('"').nth(1).unwrap_or("unknown");
let audio=mime.starts_with("audio/");
Some(Track{url:Url::parse(&raw).ok()?,sig:field(c,"s"),sp:field(c,"sp").unwrap_or("signature".into()),meta:json!({"format_id":x["itag"].to_string(),"protocol":"https","height":x["height"],"ext":if mime.contains("mp4"){"mp4"}else{"webm"},"vcodec":if audio{"none"}else{codec},"acodec":if audio||codec.contains(','){codec}else{"none"}})})
}).collect()
}
fn solve(js: String, items: Vec<Track>) -> Result<Vec<Value>> {
    let mut queries = vec![];
    for t in &items {
        if let Some(s) = &t.sig {
            queries.push(format!("sig:{s}"))
        }
        if let Some(n) = field(t.url.query().unwrap_or(""), "n").filter(|_| !js.is_empty()) {
            queries.push(format!("n:{n}"))
        }
    }
    queries.sort();
    queries.dedup();
    let mut answers = HashMap::new();
    if !queries.is_empty() && !js.is_empty() {
        let JsChallengeOutput::Result { responses, .. } =
            ytdlp_ejs::run(js.clone(), RuntimeType::Boa, queries).context("boa")?
        else {
            anyhow::bail!("player parse")
        };
        for r in responses {
            if let JsChallengeResponse::Result { data } = r {
                answers.extend(data)
            }
        }
    }
    let mut out = vec![];
    for mut t in items {
        if let Some(s) = t.sig {
            let Some(val) = answers.get(&s) else { continue };
            t.url.query_pairs_mut().append_pair(&t.sp, val);
        }
        if let Some(n) = field(t.url.query().unwrap_or(""), "n").filter(|_| !js.is_empty()) {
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
pub async fn resolve(web: &Client, data: &[u8], target: &str) -> Result<Value> {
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
    let get = |u: &str| {
        web.get(u)
            .header("cookie", &header)
            .header("user-agent", UA)
    };
    if let Some(q) = target.strip_prefix("ytsearch10:") {
        let html =
            fetch(get("https://www.youtube.com/results").query(&[("search_query", q)])).await?;
        let mut entries = vec![];
        search(&embedded(&html, "ytInitialData = ")?, &mut entries);
        return Ok(json!({"entries":entries}));
    }
    let id = target
        .strip_prefix("https://www.youtube.com/watch?v=")
        .context("target")?;
    ensure!(super::valid(id), "id");
    let html = fetch(get(target)).await?;
    let page = embedded(&html, "ytInitialPlayerResponse = ")?;
    const MEDIA_UA: &str = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/Version";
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
    let js = fetch(web.get(format!(
        "{WEB}/s/player/{version}/player_ias_tcl.vflset/en_US/base.js"
    )))
    .await?;
    let sts = js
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
        .header("cookie", &header)
        .header("origin", WEB)
        .header("x-youtube-client-name", "7")
        .header("x-youtube-client-version", "5.20260707")
        .header("user-agent", MEDIA_UA)
        .header("content-type", "application/json");
    if let Some((_, sid)) = cookies
        .iter()
        .find(|(k, _)| *k == "SAPISID" || *k == "__Secure-3PAPISID")
    {
        let hash = hex::encode(Sha1::digest(format!("{now} {sid} {WEB}")));
        req = req
            .header("authorization", format!("SAPISIDHASH {now}_{hash}"))
            .header("x-origin", WEB);
    }
    let body = json!({"videoId":id,"context":{"client":{"clientName":"TVHTML5","clientVersion":"5.20260707","userAgent":MEDIA_UA}},"playbackContext":{"contentPlaybackContext":{"signatureTimestamp":sts}}});
    let player: Value =
        serde_json::from_str(&fetch(req.body(body.to_string())).await?).context("player json")?;
    let mut items = tracks(&player);
    eprintln!(
        "native tracks={} status={}",
        items.len(),
        player["playabilityStatus"]["status"]
    );
    let ua = if items.is_empty() {
        items = tracks(&page);
        UA
    } else {
        MEDIA_UA
    };
    eprintln!(
        "ciphered tracks={}",
        items.iter().filter(|t| t.sig.is_some()).count()
    );
    let js = if std::env::var("ENABLE_BOA").as_deref() == Ok("1") {
        js
    } else {
        items.retain(|t| t.sig.is_none());
        String::new()
    };
    ensure!(!items.is_empty(), "no direct media");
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
    let mut result = json!({"title":d["title"],"duration":d["lengthSeconds"].as_str().and_then(|s|s.parse::<u64>().ok()),"thumbnail":format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),"subtitles":subtitles,"http_headers":{"User-Agent":ua}});
    drop(html);
    drop(page);
    drop(player);
    result["formats"] = Value::Array(
        tokio::task::spawn_blocking(move || solve(js, items))
            .await
            .context("join")??,
    );
    Ok(result)
}
#[test]
fn test_embedded() {
    assert_eq!(
        embedded("var x = {\"a\":42};more", "x = ").unwrap()["a"],
        42
    );
}
