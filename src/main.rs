mod native;
mod playback;
mod player;
mod scripts;
mod web_player;
use anyhow::{ensure, Result};
use bytes::{Buf, Bytes};
use chacha20poly1305::{
    aead::{Aead, OsRng},
    AeadCore, ChaCha20Poly1305 as Cipher, KeyInit,
};
use http::{Request, Response};
use serde_json::{json, Value};
use std::{env, fs, sync::Arc, time::Duration};
use tokio::{io::AsyncWriteExt, sync::Mutex};
mod loopback;
use loopback::Stream;
// Keep range requests on the pool used to verify this playback, without
// reusing CDN connections across independently resolved manifests.
#[derive(Clone)]
struct Media(reqwest::Client);
impl Media {
    fn new() -> Result<Self> {
        Ok(Self(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .read_timeout(Duration::from_secs(30))
                .build()?,
        ))
    }
}
struct State {
    local_jar: Option<Vec<u8>>,
    token: String,
    key: Cipher,
    lock: Mutex<Option<(String, std::time::Instant, Arc<Value>, Media)>>,
    web: reqwest::Client,
    scripts: scripts::Scripts,
}
fn valid(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"-_".contains(&x))
}
fn allowed(link: &str) -> bool {
    url::Url::parse(link).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some_and(|h| {
                [".googlevideo.com", ".ytimg.com", ".youtube.com"]
                    .iter()
                    .any(|d| h.ends_with(d))
            })
    })
}
fn jar(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for line in std::str::from_utf8(data)?.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let fields: Vec<_> = line.split('\t').collect();
        if fields.len() == 7
            && matches!(
                fields[0],
                ".youtube.com" | "youtube.com" | "www.youtube.com"
            )
            && !fields[6].is_empty()
        {
            out.push_str(line);
            out.push('\n')
        }
    }
    ensure!(out.lines().count() > 1);
    Ok(out.into_bytes())
}
impl Media {
    fn media_request(&self, link: &str, v: &Value) -> reqwest::RequestBuilder {
        let mut request = self.0.get(link).header("accept-encoding", "identity");
        if let Some(ua) = v["http_headers"]["User-Agent"].as_str() {
            request = request.header("user-agent", ua);
        }
        request
    }
}
impl State {
    fn read(&self) -> Result<Vec<u8>> {
        if let Some(data) = &self.local_jar {
            return Ok(data.clone());
        }
        let b = fs::read("cookies.enc")?;
        ensure!(b.len() > 12);
        self.key
            .decrypt((&b[..12]).into(), &b[12..])
            .map_err(|_| anyhow::anyhow!("cookie authentication failed"))
    }
    async fn extract(
        &self,
        media: &Media,
        data: &[u8],
        target: &str,
        linux: bool,
    ) -> Result<Value> {
        native::resolve(self, media, data, target, linux)
            .await
            .map_err(|e| {
                eprintln!(
                    "native stage: {}",
                    e.to_string()
                        .split(':')
                        .next()
                        .unwrap_or("unknown")
                        .chars()
                        .take(24)
                        .collect::<String>()
                );
                e
            })
    }
}
async fn reply(s: &mut Stream, status: u16, v: Value) -> Result<()> {
    s.send_response(
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(())?,
    )
    .await?;
    s.send_data(Bytes::from(v.to_string())).await?;
    s.finish().await?;
    Ok(())
}
async fn handle(a: Arc<State>, r: Request<()>, mut s: Stream) -> Result<()> {
    let p = r.uri().path();
    if a.local_jar.is_some() && r.method() != "GET" {
        return reply(&mut s, 405, json!("read only")).await;
    }
    // Consume the request FIN before replying on bodyless streams.
    if r.method() != "PUT"
        && tokio::time::timeout(Duration::from_secs(5), s.recv_data())
            .await??
            .is_some()
    {
        return reply(&mut s, 400, json!("unexpected body")).await;
    }
    if r.headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        != Some(a.token.as_str())
    {
        return reply(&mut s, 401, json!("unauthorized")).await;
    }
    let mut guard = a.lock.lock().await;
    if p == "/v1/session" && r.method() == "GET" {
        let Ok(data) = a.read() else {
            return reply(&mut s, 200, json!({"configured":false,"logged_in":false})).await;
        };
        match native::logged_in(&a.web, &data).await {
            Ok(true) => {
                return reply(&mut s, 200, json!({"configured":true,"logged_in":true})).await
            }
            Ok(false) => {
                *guard = None;
                return reply(&mut s, 200, json!({"configured":true,"logged_in":false})).await;
            }
            Err(_) => {
                *guard = None;
                return reply(&mut s, 502, json!("login check unavailable")).await;
            }
        }
    }
    if p == "/v1/cookies" {
        match r.method().as_str() {
            "DELETE" => {
                if std::path::Path::new("cookies.enc").exists() {
                    fs::remove_file("cookies.enc")?;
                    *guard = None;
                }
            }
            "PUT" => {
                let mut data = vec![];
                while let Some(mut b) =
                    tokio::time::timeout(Duration::from_secs(5), s.recv_data()).await??
                {
                    if data.len() + b.remaining() > 262144 {
                        return reply(&mut s, 413, json!("too large")).await;
                    }
                    data.extend_from_slice(&b.copy_to_bytes(b.remaining()));
                }
                *a.scripts.tv_retry.lock().await = None;
                let Ok(j) = jar(&data) else {
                    return reply(&mut s, 400, json!("invalid jar")).await;
                };
                if a.extract(
                    &Media::new()?,
                    &j,
                    "https://www.youtube.com/watch?v=jNQXAC9IVRw",
                    false,
                )
                .await
                .is_err()
                {
                    return reply(&mut s, 422, json!("probe failed")).await;
                }
                let n = Cipher::generate_nonce(&mut OsRng);
                let mut enc = n.to_vec();
                enc.extend(a.key.encrypt(&n, j.as_slice()).unwrap());
                fs::write("cookies.new", enc)?;
                fs::rename("cookies.new", "cookies.enc")?;
                *guard = None;
            }
            "GET" => (),
            _ => return reply(&mut s, 405, json!("method")).await,
        }
        return reply(&mut s, 200, json!({"configured":a.read().is_ok()})).await;
    }
    if r.method() != "GET" {
        return reply(&mut s, 405, json!("method")).await;
    }
    let Ok(data) = a.read() else {
        return reply(&mut s, 428, json!("cookies required")).await;
    };
    let parts: Vec<_> = p.split('/').collect();
    let target = match parts.as_slice() {
        ["", "v1", "search"] => {
            let q = url::form_urlencoded::parse(r.uri().query().unwrap_or("").as_bytes())
                .find(|(k, _)| k == "q")
                .map(|(_, v)| v.to_string())
                .unwrap_or_default();
            if q.is_empty() || q.len() > 256 {
                return reply(&mut s, 400, json!("invalid query")).await;
            }
            format!("ytsearch10:{q}")
        }
        ["", "v1", "videos", id, ..] if valid(id) => {
            format!("https://www.youtube.com/watch?v={id}")
        }
        _ => return reply(&mut s, 404, json!("unknown route")).await,
    };
    // A new player must prove login again, even for a recently played video.
    if matches!(parts.as_slice(), ["", "v1", "videos", _, "playback"]) {
        *guard = None;
    }
    let (v, media) = match guard.as_ref() {
        Some((k, t, v, media)) if k == &target && t.elapsed() < Duration::from_secs(180) => {
            (v.clone(), media.clone())
        }
        _ => {
            let media = Media::new()?;
            let v = match a
                .extract(
                    &media,
                    &data,
                    &target,
                    r.uri().query() == Some("profile=linux"),
                )
                .await
            {
                Ok(v) => v,
                Err(e)
                    if matches!(e.to_string().as_str(), "cookies expired" | "login required") =>
                {
                    *guard = None;
                    return reply(&mut s, 428, json!("login required")).await;
                }
                Err(e) => {
                    if let Some(native::NoSource(info)) = e.downcast_ref::<native::NoSource>() {
                        return reply(
                            &mut s,
                            422,
                            json!({"error":"no playable source","web_availability":info}),
                        )
                        .await;
                    }
                    return reply(&mut s, 502, json!("extraction failed")).await;
                }
            };
            let v = Arc::new(v);
            if !target.starts_with("ytsearch") {
                *guard = Some((target, std::time::Instant::now(), v.clone(), media.clone()));
            }
            (v, media)
        }
    };
    drop(guard);
    let list = |key: &str| v[key].as_array().into_iter().flatten().collect::<Vec<_>>();
    if p == "/v1/search" {
        return reply(
            &mut s,
            200,
            Value::Array(
                list("entries")
                    .iter()
                    .map(|x| json!({"id":x["id"],"title":x["title"]}))
                    .collect(),
            ),
        )
        .await;
    }
    if matches!(parts.as_slice(), ["", "v1", "videos", _, "playback"]) {
        return reply(&mut s, 200, v["playback"].clone()).await;
    }
    let formats = list("formats");
    let mut request_meta = v.as_ref();
    let link=match parts.as_slice(){
        [_,_,_,_]=>return reply(&mut s,200,json!({"title":v["title"],"duration":v["duration"],"web_availability":v["web_availability"],"formats":formats.iter().map(|x|json!({"id":x["format_id"],"video":x["vcodec"],"audio":x["acodec"],"height":x["height"],"ext":x["ext"],"fps":x["fps"],"bitrate":x["bitrate"],"source":x["source"]})).collect::<Vec<_>>()})).await,
        [_,_,_,_,"streams",id]=>formats.iter().find(|t|t["format_id"].as_str()==Some(*id)).and_then(|t|{request_meta=t;t["url"].as_str()}),
        [_,_,_,_,"thumbnail"]=>v["thumbnail"].as_str(),
        [_,_,_,_,"captions",lang]=>v["subtitles"][*lang].as_array().and_then(|xs|xs.iter().find(|x|x["ext"]=="vtt")).and_then(|x|x["url"].as_str()),
        _=>None};
    let Some(link) = link.filter(|l| allowed(l)) else {
        return reply(&mut s, 404, json!("not found")).await;
    };
    let mut req = media.media_request(link, request_meta);
    if let Some(range) = r.headers().get("range") {
        req = req.header("range", range)
    }
    let Ok(mut upstream) = req.send().await else {
        return reply(&mut s, 502, json!("upstream error")).await;
    };
    if !upstream.status().is_success() {
        return reply(&mut s, 502, json!({"upstream":upstream.status().as_u16()})).await;
    }
    let mut res = Response::builder().status(upstream.status());
    for k in [
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
    ] {
        if let Some(h) = upstream.headers().get(k) {
            res = res.header(k, h)
        }
    }
    s.send_response(res.body(())?).await?;
    while let Some(b) = upstream
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("stream interrupted"))?
    {
        s.send_data(b).await?
    }
    s.finish().await?;
    Ok(())
}
#[tokio::main]
async fn main() -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let token = env::var("TOKEN")?;
    ensure!(token.len() >= 32);

    let args: Vec<_> = env::args().collect();
    if args.len() > 1 {
        let cert = fs::read("cert.der")?;
        let c = reqwest::Client::builder()
            .http3_prior_knowledge()
            .http3_max_idle_timeout(Duration::from_secs(100))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_der(&cert)?)
            .build()?;
        let mut req = c
            .request(
                args[1].parse()?,
                format!(
                    "https://{}{}",
                    env::var("HOST").unwrap_or("127.0.0.1:8443".into()),
                    args[2]
                ),
            )
            .version(http::Version::HTTP_3)
            .bearer_auth(token);
        if args[1] == "PUT" {
            req = req.body(fs::read(&args[3])?)
        }
        if let Ok(range) = env::var("RANGE") {
            req = req.header("range", range)
        }
        let mut res = req.send().await?;
        eprintln!("{:?} {}", res.version(), res.status());
        ensure!(res.version() == http::Version::HTTP_3);
        let mut out = tokio::io::stdout();
        while let Some(b) = res.chunk().await? {
            out.write_all(&b).await?
        }
        out.flush().await?;
        ensure!(res.status().is_success());
        return Ok(());
    }
    let local_jar = if env::var("HTTP_BIND").as_deref() == Ok("127.0.0.1:0") {
        use std::io::Read;
        let mut data = Vec::new();
        std::io::stdin().take(262145).read_to_end(&mut data)?;
        ensure!(data.len() <= 262144);
        Some(jar(&data)?)
    } else {
        None
    };
    let a = Arc::new(State {
        local_jar,
        token: format!("Bearer {token}"),
        key: Cipher::new_from_slice(&hex::decode(env::var("KEY")?)?)
            .map_err(|_| anyhow::anyhow!("invalid key"))?,
        lock: Mutex::new(None),
        scripts: scripts::Scripts::default(),
        web: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .read_timeout(Duration::from_secs(30))
            .build()?,
    });
    if env::var("WARM_PLAYER").as_deref() == Ok("1") && a.read().is_ok() {
        let state = a.clone();
        tokio::spawn(async move {
            if native::warm(&state).await.is_err() {
                eprintln!("WEB warmup unavailable");
            }
        });
    }
    if let Ok(addr) = env::var("HTTP_BIND") {
        return loopback::serve(a, addr.parse()?).await;
    }
    let cert = fs::read("cert.der")?;
    let mut tls = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.into()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(fs::read("key.der")?).into(),
        )?;
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls)?,
    ));
    let mut transport = quinn::TransportConfig::default();
    transport.max_idle_timeout(Some(Duration::from_secs(100).try_into()?));
    cfg.transport_config(Arc::new(transport));
    let ep = quinn::Endpoint::server(
        cfg,
        env::var("BIND")
            .unwrap_or("127.0.0.1:8443".into())
            .parse()?,
    )?;
    while let Some(incoming) = ep.accept().await {
        let a = a.clone();
        tokio::spawn(async move {
            let Ok(conn) = incoming.await else { return };
            let Ok(mut c) = h3::server::Connection::new(h3_quinn::Connection::new(conn)).await
            else {
                return;
            };
            while let Ok(Some(resolver)) = c.accept().await {
                let a = a.clone();
                tokio::spawn(async move {
                    if let Ok((r, s)) = resolver.resolve_request().await {
                        let _ = handle(a, r, Stream::H3(s)).await;
                    }
                });
            }
        });
    }
    Ok(())
}
#[test]
fn checks() {
    assert!(valid("jNQXAC9IVRw"));
    assert!(!valid("../"));
    assert!(!allowed("https://evilgooglevideo.com/"));
    assert!(jar(b"garbage").is_err());
}
