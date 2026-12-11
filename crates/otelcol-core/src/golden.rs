//! Test support: compare our metrics with upstream golden files (`golden.WriteMetrics` YAML),
//! ignoring timestamps. Both sides are reduced to sorted canonical lines (one per resource
//! property, metric and data point) so a mismatch is reported as a readable line diff.

use crate::metrics_pb::{metric::Data, number_data_point::Value as NV, ResourceMetrics};
use opentelemetry_proto::tonic::common::v1::{any_value::Value, KeyValue};
use std::collections::HashSet;

fn attrs_pb(a: &[KeyValue]) -> String {
    let mut v: Vec<String> = a
        .iter()
        .map(|kv| match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
            Some(Value::StringValue(s)) => format!("{}={s}", kv.key),
            other => format!("{}={other:?}", kv.key),
        })
        .collect();
    v.sort();
    v.join(",")
}

fn f(d: f64) -> String {
    format!("{d:.6}")
}

fn sorted(mut v: Vec<String>) -> String {
    v.sort();
    v.join(",")
}

/// One canonical line per resource schema/scope/entity-ref, metric and data point.
pub fn canon_pb(rms: &[ResourceMetrics]) -> Vec<String> {
    let mut out = vec![];
    for rm in rms {
        let r = rm.resource.as_ref().unwrap();
        let res = attrs_pb(&r.attributes);
        out.push(format!("[{res}] schema={}", rm.schema_url));
        for e in &r.entity_refs {
            out.push(format!("[{res}] entityRef type={} id=[{}] desc=[{}]", e.r#type, sorted(e.id_keys.clone()), sorted(e.description_keys.clone())));
        }
        for sm in &rm.scope_metrics {
            out.push(format!("[{res}] scope={}", sm.scope.as_ref().unwrap().name));
            for m in &sm.metrics {
                let (ty, dps, extra) = match m.data.as_ref().unwrap() {
                    Data::Gauge(g) => ("gauge", &g.data_points, String::new()),
                    Data::Sum(s) => ("sum", &s.data_points, format!("mono={} temp={}", s.is_monotonic, s.aggregation_temporality)),
                    _ => panic!("unexpected metric type"),
                };
                out.push(format!("[{res}] {} unit={} desc={:?} {ty} {extra}", m.name, m.unit, m.description));
                for dp in dps {
                    let v = match dp.value.as_ref().unwrap() {
                        NV::AsInt(i) => format!("i{i}"),
                        NV::AsDouble(d) => format!("d{}", f(*d)),
                    };
                    out.push(format!("[{res}] {} {{{}}} = {v}", m.name, attrs_pb(&dp.attributes)));
                }
            }
        }
    }
    out.sort();
    out
}

fn attrs_yaml(v: Option<&serde_yaml::Value>) -> String {
    let mut a: Vec<String> = v
        .and_then(|v| v.as_sequence())
        .map(|s| s.iter().map(|kv| format!("{}={}", kv["key"].as_str().unwrap(), kv["value"]["stringValue"].as_str().unwrap())).collect())
        .unwrap_or_default();
    a.sort();
    a.join(",")
}

fn strs(v: Option<&serde_yaml::Value>) -> Vec<String> {
    v.and_then(|v| v.as_sequence()).map(|s| s.iter().map(|x| x.as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

/// Canonical lines of an upstream golden YAML document (the file's text).
pub fn canon_yaml(text: &str) -> Vec<String> {
    let doc: serde_yaml::Value = serde_yaml::from_str(text).unwrap();
    let mut out = vec![];
    for rm in doc["resourceMetrics"].as_sequence().unwrap() {
        let res = attrs_yaml(rm["resource"].get("attributes"));
        out.push(format!("[{res}] schema={}", rm["schemaUrl"].as_str().unwrap_or("")));
        for e in rm["resource"].get("entityRefs").and_then(|v| v.as_sequence()).into_iter().flatten() {
            out.push(format!(
                "[{res}] entityRef type={} id=[{}] desc=[{}]",
                e["type"].as_str().unwrap(),
                sorted(strs(e.get("idKeys"))),
                sorted(strs(e.get("descriptionKeys")))
            ));
        }
        for sm in rm["scopeMetrics"].as_sequence().unwrap() {
            out.push(format!("[{res}] scope={}", sm["scope"]["name"].as_str().unwrap()));
            for m in sm["metrics"].as_sequence().unwrap() {
                let name = m["name"].as_str().unwrap();
                let (ty, body) = if m.get("gauge").is_some() { ("gauge", &m["gauge"]) } else { ("sum", &m["sum"]) };
                let extra = if ty == "sum" {
                    format!("mono={} temp={}", body["isMonotonic"].as_bool().unwrap_or(false), body["aggregationTemporality"].as_i64().unwrap())
                } else {
                    String::new()
                };
                out.push(format!("[{res}] {name} unit={} desc={:?} {ty} {extra}", m["unit"].as_str().unwrap_or(""), m["description"].as_str().unwrap_or("")));
                for dp in body["dataPoints"].as_sequence().unwrap() {
                    let v = if let Some(i) = dp.get("asInt") {
                        format!("i{}", i.as_str().map(str::to_string).unwrap_or_else(|| i.as_i64().unwrap().to_string()))
                    } else {
                        format!("d{}", f(dp["asDouble"].as_f64().unwrap()))
                    };
                    out.push(format!("[{res}] {name} {{{}}} = {v}", attrs_yaml(dp.get("attributes"))));
                }
            }
        }
    }
    out.sort();
    out
}

/// Panics with a readable diff unless both line sets are equal. `min_lines` guards against a
/// vacuous comparison (empty golden file).
pub fn assert_same(got: Vec<String>, want: Vec<String>, min_lines: usize) {
    assert!(want.len() >= min_lines, "golden unexpectedly small: {} lines", want.len());
    let g: HashSet<_> = got.iter().collect();
    let w: HashSet<_> = want.iter().collect();
    let missing: Vec<_> = want.iter().filter(|l| !g.contains(l)).collect();
    let extra: Vec<_> = got.iter().filter(|l| !w.contains(l)).collect();
    assert!(
        missing.is_empty() && extra.is_empty() && got.len() == want.len(),
        "\nmissing (in upstream, not ours): {} lines\n{}\nextra (ours, not upstream): {} lines\n{}\n",
        missing.len(),
        missing.iter().take(15).map(|s| s.as_str()).collect::<Vec<_>>().join("\n"),
        extra.len(),
        extra.iter().take(15).map(|s| s.as_str()).collect::<Vec<_>>().join("\n"),
    );
}
