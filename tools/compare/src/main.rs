//! Compares OTLP-JSON-lines dumps from the Go and Rust collectors.
//!
//! usage: otelcol-compare <go.jsonl> <rs.jsonl> [--tolerance 0.05] [--samples 5]
//!
//! Resources are aligned by identity (uid-like attributes, container/volume name; node name for
//! uid-less node resources). Per resource it checks resource attributes, entity refs, schema URL,
//! the metric set, per-metric scope/unit/description/type/temporality/monotonicity, data point
//! attribute sets and values. State metrics must match exactly; kubelet usage/counter metrics are
//! sampled at different instants, so they may differ by `--tolerance` (reported as drift only).
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone)]
struct Metric {
    scope: String,
    unit: String,
    desc: String,
    kind: String,
    points: BTreeMap<String, f64>,
}

#[derive(Default)]
struct Res {
    attrs: BTreeMap<String, String>,
    entity: String,
    schema: String,
    metrics: BTreeMap<String, Metric>,
}

fn attr_val(v: &Value) -> String {
    for k in ["stringValue", "intValue", "boolValue", "doubleValue"] {
        if let Some(x) = v.get(k) {
            return x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string());
        }
    }
    v.to_string()
}

fn attrs(v: Option<&Value>) -> BTreeMap<String, String> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(|kv| (kv["key"].as_str().unwrap_or("").to_string(), attr_val(&kv["value"]))).collect())
        .unwrap_or_default()
}

fn enum_i(v: &Value) -> String {
    match v {
        Value::Null => "0".into(),
        Value::String(s) => match s.as_str() {
            "AGGREGATION_TEMPORALITY_DELTA" => "1".into(),
            "AGGREGATION_TEMPORALITY_CUMULATIVE" => "2".into(),
            s => s.into(),
        },
        o => o.to_string(),
    }
}

fn identity(a: &BTreeMap<String, String>) -> String {
    let mut parts: Vec<String> = a
        .iter()
        .filter(|(k, _)| k.ends_with(".uid") && k.starts_with("k8s.") || *k == "k8s.container.name" || *k == "k8s.volume.name")
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    if !a.keys().any(|k| k.ends_with(".uid")) {
        if let Some(n) = a.get("k8s.node.name") {
            parts.push(format!("k8s.node.name={n}"));
        }
    }
    if parts.is_empty() {
        parts.push(format!("attrs={a:?}"));
    }
    parts.join(",")
}

fn load(path: &str) -> Result<BTreeMap<String, Res>> {
    let text = std::fs::read_to_string(path).with_context(|| path.to_string())?;
    let mut out: BTreeMap<String, Res> = BTreeMap::new();
    for line in text.lines().filter(|l| l.starts_with('{')) {
        let Ok(doc) = serde_json::from_str::<Value>(line) else { continue }; // partially written line
        for rm in doc["resourceMetrics"].as_array().into_iter().flatten() {
            let ra = attrs(rm["resource"].get("attributes"));
            let id = identity(&ra);
            let res = out.entry(id).or_default();
            res.attrs.extend(ra);
            res.schema = rm["schemaUrl"].as_str().unwrap_or("").to_string();
            let mut refs: Vec<String> = rm["resource"]["entityRefs"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    let l = |k: &str| {
                        let mut v: Vec<&str> = e[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                        v.sort();
                        v.join("+")
                    };
                    format!("{}[id:{};desc:{}]", e["type"].as_str().unwrap_or(""), l("idKeys"), l("descriptionKeys"))
                })
                .collect();
            refs.sort();
            if !refs.is_empty() {
                res.entity = refs.join(" ");
            }
            for sm in rm["scopeMetrics"].as_array().into_iter().flatten() {
                let scope = sm["scope"]["name"].as_str().unwrap_or("").to_string();
                for m in sm["metrics"].as_array().into_iter().flatten() {
                    let name = m["name"].as_str().unwrap_or("").to_string();
                    let (kind, dps) = if let Some(g) = m.get("gauge") {
                        ("gauge".to_string(), &g["dataPoints"])
                    } else if let Some(s) = m.get("sum") {
                        (format!("sum/monotonic={}/temporality={}", s["isMonotonic"].as_bool().unwrap_or(false), enum_i(&s["aggregationTemporality"])), &s["dataPoints"])
                    } else {
                        ("other".to_string(), &Value::Null)
                    };
                    let e = res.metrics.entry(name).or_default();
                    e.scope = scope.clone();
                    e.unit = m["unit"].as_str().unwrap_or("").to_string();
                    e.desc = m["description"].as_str().unwrap_or("").to_string();
                    e.kind = kind;
                    for dp in dps.as_array().into_iter().flatten() {
                        let key = format!("{:?}", attrs(dp.get("attributes")));
                        let v = if let Some(i) = dp.get("asInt") {
                            i.as_str().and_then(|s| s.parse().ok()).or_else(|| i.as_f64()).unwrap_or(f64::NAN)
                        } else {
                            dp["asDouble"].as_f64().unwrap_or(f64::NAN)
                        };
                        e.points.insert(key, v);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn sampled(name: &str) -> bool {
    name.starts_with("container.")
        || ["cpu", "memory", "network", "filesystem", "uptime", "volume"].iter().any(|p| {
            name.strip_prefix("k8s.pod.").or_else(|| name.strip_prefix("k8s.node.")).or_else(|| name.strip_prefix("k8s.volume.")).is_some_and(|r| r.starts_with(p))
        })
}

#[derive(Default)]
struct Report {
    samples: usize,
    cats: BTreeMap<&'static str, (bool, usize, Vec<String>)>, // (fatal, count, samples)
}
impl Report {
    fn add(&mut self, cat: &'static str, fatal: bool, msg: String) {
        let e = self.cats.entry(cat).or_insert((fatal, 0, vec![]));
        e.1 += 1;
        if e.2.len() < self.samples {
            e.2.push(msg);
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut pos = vec![];
    let (mut tol, mut samples) = (0.05f64, 5usize);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--tolerance" => tol = it.next().context("--tolerance value")?.parse()?,
            "--samples" => samples = it.next().context("--samples value")?.parse()?,
            _ => pos.push(a.clone()),
        }
    }
    anyhow::ensure!(pos.len() == 2, "usage: otelcol-compare <go.jsonl> <rs.jsonl> [--tolerance 0.05] [--samples 5]");
    let (go, rs) = (load(&pos[0])?, load(&pos[1])?);
    let mut r = Report { samples, ..Default::default() };

    let ids: BTreeSet<&String> = go.keys().chain(rs.keys()).collect();
    let (mut common, mut points) = (0usize, 0usize);
    for id in ids {
        let (g, s) = match (go.get(id), rs.get(id)) {
            (Some(g), Some(s)) => (g, s),
            (Some(_), None) => { r.add("resource only in go", true, id.clone()); continue }
            (None, Some(_)) => { r.add("resource only in rust", true, id.clone()); continue }
            _ => unreachable!(),
        };
        common += 1;
        let ks: BTreeSet<&String> = g.attrs.keys().chain(s.attrs.keys()).collect();
        for k in ks {
            match (g.attrs.get(k), s.attrs.get(k)) {
                (Some(a), Some(b)) if a != b => r.add("resource attribute value differs", true, format!("{id}: {k}: go={a:?} rust={b:?}")),
                (Some(a), None) => r.add("resource attribute only in go", true, format!("{id}: {k}={a}")),
                (None, Some(b)) => r.add("resource attribute only in rust", true, format!("{id}: {k}={b}")),
                _ => {}
            }
        }
        if g.entity != s.entity {
            r.add("entity refs differ", true, format!("{id}: go={:?} rust={:?}", g.entity, s.entity));
        }
        if g.schema != s.schema {
            r.add("schema url differs", true, format!("{id}: go={:?} rust={:?}", g.schema, s.schema));
        }
        let names: BTreeSet<&String> = g.metrics.keys().chain(s.metrics.keys()).collect();
        for n in names {
            let (gm, sm) = match (g.metrics.get(n), s.metrics.get(n)) {
                (Some(a), Some(b)) => (a, b),
                (Some(_), None) => { r.add("metric only in go", true, format!("{id}: {n}")); continue }
                (None, Some(_)) => { r.add("metric only in rust", true, format!("{id}: {n}")); continue }
                _ => unreachable!(),
            };
            for (what, a, b) in [("scope", &gm.scope, &sm.scope), ("unit", &gm.unit, &sm.unit), ("description", &gm.desc, &sm.desc), ("type", &gm.kind, &sm.kind)] {
                if a != b {
                    r.add("metric metadata differs", true, format!("{n}: {what}: go={a:?} rust={b:?}"));
                }
            }
            let dks: BTreeSet<&String> = gm.points.keys().chain(sm.points.keys()).collect();
            for dk in dks {
                match (gm.points.get(dk), sm.points.get(dk)) {
                    (Some(a), Some(b)) => {
                        points += 1;
                        let same = a == b || (a.is_nan() && b.is_nan());
                        if same { continue }
                        if sampled(n) {
                            let rel = (a - b).abs() / a.abs().max(b.abs()).max(1e-12);
                            if rel > tol && (a - b).abs() > 1.0 {
                                r.add("sampled value drift (not fatal)", false, format!("{id}: {n} {dk}: go={a} rust={b} ({:.1}%)", rel * 100.0));
                            }
                        } else {
                            r.add("state value differs", true, format!("{id}: {n} {dk}: go={a} rust={b}"));
                        }
                    }
                    (Some(_), None) => r.add("data point only in go", true, format!("{id}: {n} {dk}")),
                    (None, Some(_)) => r.add("data point only in rust", true, format!("{id}: {n} {dk}")),
                    _ => {}
                }
            }
        }
    }

    println!("go: {} resources, rust: {} resources, common: {common}, compared data points: {points}", go.len(), rs.len());
    let mut fatal = 0;
    for (cat, (f, n, ex)) in &r.cats {
        println!("{} {cat}: {n}", if *f { "FAIL" } else { "warn" });
        for e in ex {
            println!("    {e}");
        }
        if *f { fatal += n }
    }
    if fatal == 0 {
        println!("PASS");
        Ok(())
    } else {
        println!("FAIL: {fatal} differences");
        std::process::exit(1)
    }
}
