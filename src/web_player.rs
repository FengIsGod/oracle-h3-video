// WEB uses the upstream EJS distribution, with no filesystem, module loader,
// host functions or network bindings in the embedded JavaScript context.
use anyhow::{ensure, Context as _, Result};
use rquickjs::{Context, Runtime};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

type Answers = HashMap<String, String>;
const BUNDLE: &str = concat!(
    // EJS 0.9.0 only clones plain identifier and string-literal AST nodes.
    // QuickJS has no browser structuredClone global.
    "globalThis.structuredClone ??= value => JSON.parse(JSON.stringify(value));\n",
    include_str!("../vendor/ejs/lib.min.js"),
    "\nfunction require(name){return (lib.lib??lib)[name]}\n",
    include_str!("../vendor/ejs/core.min.js"),
    "\n"
);
fn evaluate(input: String) -> Result<Value> {
    let rt = Runtime::new().context("web runtime")?;
    rt.set_memory_limit(288 * 1024 * 1024);
    rt.set_max_stack_size(1024 * 1024);
    let start = Instant::now();
    rt.set_interrupt_handler(Some(Box::new(move || {
        start.elapsed() > Duration::from_secs(20)
    })));
    let ctx = Context::full(&rt).context("web context")?;
    let out = ctx.with(|cx| -> Result<String> {
        cx.eval::<(), _>(BUNDLE).context("web bundle")?;
        cx.globals().set("inputJson", input).context("web input")?;
        cx.eval::<String, _>("JSON.stringify(jsc.default(JSON.parse(inputJson)))")
            .map_err(|_| {
                let exc = cx.catch();
                let message = exc
                    .as_exception()
                    .and_then(|e| e.message())
                    .unwrap_or_default();
                let category = if message.contains("memory") {
                    "memory"
                } else if message.contains("stack") {
                    "stack"
                } else if start.elapsed() >= Duration::from_secs(20) {
                    "deadline"
                } else {
                    "runtime"
                };
                anyhow::anyhow!("web evaluation {category}")
            })
    })?;
    Ok(serde_json::from_str(&out)?)
}
// Limit peak memory even when a playback starts during background warmup.
static ENGINE: std::sync::Mutex<()> = std::sync::Mutex::new(());
pub fn prepare(script: &crate::scripts::Script) -> Result<()> {
    let _guard = ENGINE
        .lock()
        .map_err(|_| anyhow::anyhow!("web runtime unavailable"))?;
    if script.prepared.get().is_some() {
        return Ok(());
    }
    let mut output = evaluate(
        json!({"type":"player","player":script.text,"output_preprocessed":true,"requests":[]})
            .to_string(),
    )?;
    let Value::String(source) = output["preprocessed_player"].take() else {
        anyhow::bail!("missing prepared player")
    };
    ensure!(!source.is_empty() && source.len() <= 8 * 1024 * 1024);
    let _ = script.prepared.set(source);
    Ok(())
}
pub fn transform(
    script: &crate::scripts::Script,
    ns: Vec<String>,
    sigs: Vec<String>,
) -> Result<(Answers, Answers)> {
    let _guard = ENGINE
        .lock()
        .map_err(|_| anyhow::anyhow!("web runtime unavailable"))?;
    let mut input = match script.prepared.get() {
        Some(source) => json!({"type":"preprocessed","preprocessed_player":source}),
        None => json!({"type":"player","player":script.text,"output_preprocessed":true}),
    };
    input["requests"] = json!([{"type":"n","challenges":ns},{"type":"sig","challenges":sigs}]);
    let mut output = evaluate(input.to_string())?;
    let out = &output["responses"];
    let read = |idx: usize, values: Vec<String>| -> Result<Answers> {
        let mut map = Answers::new();
        for value in values {
            let answer = out[idx]["data"][&value]
                .as_str()
                .context("web missing output")?;
            ensure!(
                !answer.is_empty()
                    && answer.len() < 1024
                    && (idx != 0 || !answer.ends_with(&value)),
                "web invalid output"
            );
            map.insert(value, answer.into());
        }
        Ok(map)
    };
    let answers = (read(0, ns)?, read(1, sigs)?);
    if let Value::String(source) = output["preprocessed_player"].take() {
        if source.len() <= 8 * 1024 * 1024 {
            let _ = script.prepared.set(source);
        }
    }
    Ok(answers)
}
#[test]
fn malformed_input_cannot_produce_tracks() {
    assert!(evaluate(r#"{"type":"player","player":"invalid","requests":[]}"#.into()).is_err());
}

#[test]
fn clone_web_ast_nodes() {
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    ctx.with(|cx| {
        cx.eval::<(), _>(BUNDLE).unwrap();
        assert!(cx
            .eval::<bool, _>(
                r#"
          const a = {type:"Identifier",name:"a",loc:{line:5}};
          const b = structuredClone(a);
          b.loc.line=6;
          a.loc.line===5 && b.name===a.name
        "#
            )
            .unwrap());
    });
}
