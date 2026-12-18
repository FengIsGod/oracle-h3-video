use anyhow::{ensure, Context as _, Result};
use boa_engine::{Context, Source};
use regex::Regex;
use std::collections::{HashMap, HashSet};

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
    let numeric_call = Regex::new(r"([\w$.]+)\(\d+,\d+,")?;
    let mut included = HashSet::new();
    for (n, f) in &funcs {
        if !f.contains("=g.D[")
            || !f.contains("]%")
            || !body
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '$' && c != '_')
                .any(|t| t == *n)
        {
            continue;
        }
        code.push_str(f);
        for c in dep.captures_iter(f) {
            let helper = funcs.get(&c[1]).context("helper")?;
            code.push_str(helper);
            for m in numeric_call.captures_iter(helper.as_ref()) {
                if let Some(&sub) = funcs.get(&m[1]) {
                    if included.insert(sub) {
                        code.push_str(sub);
                    }
                }
            }
        }
    }
    for c in dep.captures_iter(body) {
        if let Some(f) = funcs.get(&c[1]) {
            code.push_str(f)
        }
    }
    let key_for_n = key;
    // Port of EJS 0.9.0 nsig.ts extractArray / findXorValue / findArgs.
    // Match the URL factory by its set("alr","yes") call, not its minified name.
    let index = |key: &str| table.split('{').position(|v| v == key).context("pool");
    let (alr, yes) = (index("alr")?, index("yes")?);
    let pattern = Regex::new(
        r"new ([\w$.]+)\(c,!0\);\w+\[g\.d\[\w+\^(\d+)\]\]\(g\.d\[\w+\^(\d+)\],g\.d\[\w+\^(\d+)\]\)",
    )?;
    let (factory, source, ctor, key) = funcs
        .iter()
        .find_map(|(name, f)| {
            if !f.contains("(c,!0);") {
                return None;
            }
            let m = pattern.captures(f)?;
            let key = m[2].parse::<usize>().ok()? ^ set;
            (key ^ m[3].parse::<usize>().ok()? == alr && key ^ m[4].parse::<usize>().ok()? == yes)
                .then(|| (*name, *f, m[1].to_string(), key))
        })
        .context("url factory")?;
    let args = Regex::new(&format!(r"{}\((\d+),(\d+),", regex::escape(factory)))?
        .captures_iter(js)
        .find_map(|m| {
            let a = m[1].parse::<usize>().ok()?;
            let b = m[2].parse::<usize>().ok()?;
            (a ^ b == key).then_some((a, b))
        })
        .context("url args")?;
    let sig_call = Regex::new(r"f&&\(\w+=([\w$]+)\(")?;
    let sig = sig_call.captures(source).context("signature entry")?;
    let root = funcs.get(&sig[1]).context("sig helper")?;
    code.push_str(source);
    code.push_str(root);
    let subcalls = Regex::new(r"([\w$]+)\((?:\w+\^|\d+,\s*\w+\^)\d+,")?;
    let object = Regex::new(r"([\w$]+)\[g\.d\[\w+\^\d+\]\]\(\w+,\d+\)")?;
    for m in subcalls.captures_iter(root) {
        if let Some(f) = funcs.get(&m[1]) {
            code.push_str(f);
            for k in object.captures_iter(f) {
                let label = format!("{}={{", &k[1]);
                if let Some((_, tail)) = js.split_once(&label) {
                    if let Some((obj, _)) = tail.split_once("};") {
                        if obj.len() < 1024 && obj.contains(":function(") {
                            code.push_str(&format!("var {label}{obj}}};"));
                        }
                    }
                }
            }
        }
    }
    ensure!(code.len() < 500000, "helpers");
    // The adapter has no network, file or host capabilities.
    code.push_str(&format!(r#"
{ctor}=function(){{this.params=Object.create(null)}};
{ctor}.prototype.set=function(k,v){{this.params[k]=v}};
{ctor}.prototype.get=function(k){{return this.params[k]}};
function transform(n,sig){{
 const url={factory}({},{},"https://youtube.com/watch?v=yt-dlp-wins","s",sig?encodeURIComponent(sig):undefined);
 if(sig)return decodeURIComponent(url.get("s"));
 url.set("n",n);
 url.set("n",{name}({arg},{},url.get("n")));
 return url.get("n");
}}"#,args.0,args.1,arg^key_for_n));
    Ok(code)
}
pub fn transform(
    js: &str,
    values: Vec<String>,
    sigs: Vec<String>,
) -> Result<(HashMap<String, String>, HashMap<String, String>)> {
    let code = program(js)?;
    let mut cx = Context::default();
    cx.runtime_limits_mut().set_loop_iteration_limit(100000);
    cx.eval(Source::from_bytes(&code))
        .map_err(|_| anyhow::anyhow!("boa init"))?;
    let mut run = |values: Vec<String>, sig: bool| -> Result<HashMap<String, String>> {
        let mut result = HashMap::new();
        for n in values {
            let arg = serde_json::to_string(&n)?;
            let input = if sig {
                format!("transform(null,{arg})")
            } else {
                format!("transform({arg},null)")
            };
            let answer = cx
                .eval(Source::from_bytes(&input))
                .map_err(|_| anyhow::anyhow!("boa call"))?;
            let value = answer
                .as_string()
                .context("output")?
                .to_std_string_escaped();
            ensure!(
                !value.is_empty() && (sig || !value.ends_with(&n)) && value.len() < 1024,
                "bad transform"
            );
            result.insert(n, value);
        }
        Ok(result)
    };
    Ok((run(values, false)?, run(sigs, true)?))
}
#[test]
fn reject_unknown() {
    assert!(program("invalid").is_err());
}
