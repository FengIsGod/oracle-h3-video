// resolve() is serialized by State::lock. Retain at most one revision per
// variant. This cache never holds account data, media URLs or track results.
use anyhow::Result;
use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
#[derive(Default)]
pub struct Scripts {
    pub web: Slot,
    pub tv: Slot,
    pub tv_retry: Mutex<Option<Instant>>,
}
pub struct Script {
    version: String,
    created: Instant,
    pub text: String,
    pub prepared: OnceLock<String>,
}
#[derive(Default)]
pub struct Slot(Mutex<Option<Arc<Script>>>);
impl Slot {
    pub async fn get(
        &self,
        version: &str,
        download: impl Future<Output = Result<String>>,
    ) -> Result<Arc<Script>> {
        let mut current = self.0.lock().await;
        if let Some(script) = current
            .as_ref()
            .filter(|s| s.version == version && s.created.elapsed() < Duration::from_secs(6 * 3600))
        {
            return Ok(script.clone());
        }
        let text = download.await?;
        let script = Arc::new(Script {
            version: version.into(),
            created: Instant::now(),
            text,
            prepared: OnceLock::new(),
        });
        *current = Some(script.clone());
        Ok(script)
    }
    pub async fn clear(&self) {
        *self.0.lock().await = None;
    }
}
use std::future::Future;
#[tokio::test]
async fn reuse_only_the_same_revision() {
    let cache = Slot::default();
    let a = cache
        .get("v1", async { Ok("script".into()) })
        .await
        .unwrap();
    let b = cache
        .get("v1", async { panic!("cache miss") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&a, &b));
    let c = cache.get("v2", async { Ok("new".into()) }).await.unwrap();
    assert!(!Arc::ptr_eq(&b, &c));
    cache.clear().await;
    assert!(cache
        .get("v2", async { anyhow::bail!("offline") })
        .await
        .is_err());
}
