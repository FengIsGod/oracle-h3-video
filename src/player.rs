use anyhow::{ensure, Context as _, Result};
use boa_engine::{Context, Source};
use regex::Regex;
use std::collections::HashMap;

// Limit the engine to the player string table and the functions needed by n.
// Unknown layouts fail closed rather than returning a broken media URL.
fn program(js: &str) -> Result<String> {
    let table = js
        .split_once("g.d='")
        .context("table")?
        .1
        .split_once("'.split(\"{\");")
        .context("dictionary")?
        .0;
    ensure!(table.len() < 250000, "dictionary");
    let split = table
        .split('{')
        .position(|x| x == "split")
        .context("split")?;
    let set = table.split('{').position(|x| x == "set").context("set")?;
    let decl = Regex::new(r"(?m)^([\w$]+(?:\.[\w$]+)?)=function\(")?;
    let next = Regex::new(r"\};\n[\w$.]+=function\(")?;
    let funcs: HashMap<_, _> = decl
        .captures_iter(js)
        .filter_map(|c| {
            let tail = &js[c.get(0)?.start()..];
            let end = next
                .find(&tail[..tail.floor_char_boundary(24000.min(tail.len()))])?
                .start();
            Some((c.get(1)?.as_str(), &tail[..end + 2]))
        })
        .collect();
    let (&name, &body) = funcs
        .iter()
        .find(|(_, v)| {
            v.contains("new Date(")
                && v.contains("typeof ")
                && v.contains("catch(")
                && v.matches("g.D[").count() >= 10
        })
        .context("entry")?;
    let flag = Regex::new(r"typeof ([\w$]+)===")?
        .captures(body)
        .context("flag")?;
    let key = Regex::new(r"=c\[g\.d\[\w+\^(\d+)\]\]\(g\.d")?
        .captures(body)
        .context("key")?[1]
        .parse::<usize>()?
        ^ split;
    let call = Regex::new(&format!(
        r"{}\(\w+\^(\d+),\w+\^\d+,c\);e\[g\.d\[\w+\^(\d+)\]",
        regex::escape(name)
    ))?
    .captures(js)
    .context("call")?;
    let arg = call[1].parse::<usize>()? ^ call[2].parse::<usize>()? ^ set;
    let mut code = format!(
        "var g={{D:[]}};g.d='{table}'.split(\"{{\");var {}=1;{body}\n",
        &flag[1]
    );
    let dep = Regex::new(r"(?:return |\bvar \w+=)([\w$.]+)(?:\[g\.d\[0\]\]|\(\w+\^)")?;
    let mut count = 0;
    for (n, f) in &funcs {
        if f.contains("=g.D[")
            && f.contains("]%")
            && body
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '$' && c != '_')
                .any(|t| t == *n)
        {
            code.push_str(f);
            count += 1;
            for c in dep.captures_iter(f) {
                code.push_str(funcs.get(&c[1]).context("helper")?);
            }
        }
    }
    for c in dep.captures_iter(body) {
        if let Some(f) = funcs.get(&c[1]) {
            code.push_str(f)
        }
    }
    ensure!(count > 0 && code.len() < 500000, "helpers");
    code.push_str(&format!(
        "function transform(n){{return {name}({arg},{},n)}}",
        arg ^ key
    ));
    Ok(code)
}
pub fn transform(js: &str, values: Vec<String>) -> Result<HashMap<String, String>> {
    let code = program(js)?;
    let mut cx = Context::default();
    cx.runtime_limits_mut().set_loop_iteration_limit(100000);
    cx.eval(Source::from_bytes(&code)).map_err(|e| {
        eprintln!("player init {e}");
        anyhow::anyhow!("boa init")
    })?;
    let mut result = HashMap::new();
    for n in values {
        let input = format!("transform({})", serde_json::to_string(&n)?);
        let answer = cx.eval(Source::from_bytes(&input)).map_err(|e| {
            eprintln!(
                "player invocation {:?}",
                e.as_native().map(|e| e.kind.to_string())
            );
            anyhow::anyhow!("boa call")
        })?;
        let value = answer
            .as_string()
            .context("output")?
            .to_std_string_escaped();
        ensure!(
            !value.is_empty() && !value.ends_with(&n) && value.len() < 256,
            "bad transform"
        );
        result.insert(n, value);
    }
    Ok(result)
}
#[test]
fn reject_unknown() {
    assert!(program("invalid").is_err());
}
