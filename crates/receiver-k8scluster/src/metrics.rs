//! Maps the slim cached objects to OTLP metrics: one resource per entity with the same
//! resource attributes, entity references and metrics as the upstream k8s_cluster receiver.

use crate::defs::DEFS;
use crate::slim;
use crate::Stores;
use opentelemetry_proto::tonic::common::v1::{EntityRef, KeyValue};
use opentelemetry_proto::tonic::metrics::v1 as pb;
use opentelemetry_proto::tonic::resource::v1::Resource;
use otelcol_core::builder::{kv, Defs, Num, ResBuilder as CoreBuilder, Scope};
use std::collections::HashSet;
use std::sync::OnceLock;

pub const SCOPE_NAME: &str = "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/k8sclusterreceiver";
pub const SCHEMA_URL: &str = "https://opentelemetry.io/schemas/1.18.0";

pub struct Opts<'a> {
    pub now_nanos: u64,
    pub version: &'a str,
    pub disabled_metrics: &'a HashSet<String>,
    pub disabled_attrs: &'a HashSet<String>,
    pub conditions: &'a [String],
    pub allocatable: &'a [String],
}

fn defs() -> &'static Defs {
    static D: OnceLock<Defs> = OnceLock::new();
    D.get_or_init(|| Defs::new(DEFS))
}

fn scope<'a>(o: &'a Opts) -> Scope<'a> {
    Scope { name: SCOPE_NAME, version: o.version, schema_url: SCHEMA_URL }
}

/// Resource attributes (those not disabled) plus the entity reference over the surviving keys.
fn finish(b: CoreBuilder, o: &Opts, entity: &str, id: &[&str], desc: &[&str], attrs: &[(&str, &str)]) -> Option<pb::ResourceMetrics> {
    let kept: Vec<KeyValue> = attrs.iter().filter(|(k, _)| !o.disabled_attrs.contains(*k)).map(|(k, v)| kv(k, v)).collect();
    let has = |k: &&str| kept.iter().any(|a| a.key == **k);
    let er = EntityRef {
        r#type: entity.into(),
        id_keys: id.iter().filter(|k| has(k)).map(|s| s.to_string()).collect(),
        description_keys: desc.iter().filter(|k| has(k)).map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    b.finish(kept, Some(er), &scope(o))
}

fn builder<'a>(o: &'a Opts) -> CoreBuilder<'a> {
    // Gauges carry no start timestamp in this receiver.
    CoreBuilder::new(defs(), o.disabled_metrics, o.now_nanos, None)
}

fn i(v: i64) -> Num {
    Num::I(v)
}

fn snake(s: &str) -> String {
    // strcase.ToSnake: underscore before an upper-case letter that follows a lower-case letter
    // or digit, or that starts a word after an acronym ("PIDPressure" -> "pid_pressure").
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (idx, &ch) in c.iter().enumerate() {
        if ch.is_uppercase() && idx > 0 {
            let prev = c[idx - 1];
            let next_lower = c.get(idx + 1).is_some_and(|n| n.is_lowercase());
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push('_');
            }
        }
        out.extend(ch.to_lowercase());
    }
    out
}

fn allocatable_unit(t: &str) -> String {
    match t {
        "cpu" => "{cpu}".into(),
        "memory" | "ephemeral-storage" | "storage" => "By".into(),
        "pods" => "{pod}".into(),
        o => format!("{{{o}}}"),
    }
}

pub fn build(s: &Stores, o: &Opts) -> Vec<pb::ResourceMetrics> {
    let mut out = Vec::new();

    for p in s.pods.lock().unwrap().values() {
        let m = &p.meta;
        let mut b = builder(o);
        b.rec("k8s.pod.phase", vec![], i(p.phase));
        out.extend(finish(
            b, o, "k8s.pod", &["k8s.pod.uid"], &["k8s.pod.name"],
            &[("k8s.pod.uid", &m.uid), ("k8s.pod.name", &m.name), ("k8s.namespace.name", &m.ns), ("k8s.node.name", &p.node)],
        ));
        for c in &p.containers {
            let mut b = builder(o);
            for (r, pre) in [(&c.requests, "request"), (&c.limits, "limit")] {
                if let Some(v) = r.cpu {
                    b.rec(&format!("k8s.container.cpu_{pre}"), vec![], Num::D(v));
                }
                if let Some(v) = r.memory {
                    b.rec(&format!("k8s.container.memory_{pre}"), vec![], i(v));
                }
                if let Some(v) = r.storage {
                    b.rec(&format!("k8s.container.storage_{pre}"), vec![], i(v));
                }
                if let Some(v) = r.ephemeral_storage {
                    b.rec(&format!("k8s.container.ephemeralstorage_{pre}"), vec![], i(v));
                }
            }
            if let Some(st) = &c.status {
                b.rec("k8s.container.restarts", vec![], i(st.restarts));
                b.rec("k8s.container.ready", vec![], i(st.ready as i64));
            }
            let id = c.status.as_ref().map(|s| s.id.as_str()).unwrap_or("");
            let mut attrs = vec![("container.id", id), ("k8s.container.name", c.name.as_str())];
            if let Some((repo, tag)) = &c.image {
                attrs.push(("container.image.name", repo));
                attrs.push(("container.image.tag", tag));
            }
            attrs.extend([("k8s.pod.uid", m.uid.as_str()), ("k8s.pod.name", m.name.as_str()), ("k8s.namespace.name", m.ns.as_str()), ("k8s.node.name", p.node.as_str())]);
            out.extend(finish(
                b, o, "k8s.container", &["container.id"], &["k8s.container.name", "container.image.name", "container.image.tag"], &attrs,
            ));
        }
    }

    for n in s.nodes.lock().unwrap().values() {
        // Node condition / allocatable metrics are emitted on a hand-built resource upstream
        // (no entity reference, no definition-table metrics).
        let mut metrics = Vec::new();
        for t in o.conditions {
            let v = n.conditions.iter().find(|(ct, _)| ct == t).map(|(_, v)| *v).unwrap_or(-1);
            metrics.push(gauge(
                &format!("k8s.node.condition_{}", snake(t)),
                &format!("{t} condition status of the node (true=1, false=0, unknown=-1)"),
                "",
                pb::number_data_point::Value::AsInt(v),
                o.now_nanos,
            ));
        }
        for t in o.allocatable {
            let Some((_, value, milli)) = n.allocatable.iter().find(|(a, _, _)| a == t) else { continue };
            let v = if t == "cpu" { pb::number_data_point::Value::AsDouble(*milli as f64 / 1000.0) } else { pb::number_data_point::Value::AsInt(*value) };
            metrics.push(gauge(&format!("k8s.node.allocatable_{}", snake(t)), &format!("Amount of {t} allocatable on the node"), &allocatable_unit(t), v, o.now_nanos));
        }
        if metrics.is_empty() {
            continue;
        }
        let attrs: Vec<KeyValue> = [("k8s.node.uid", n.meta.uid.as_str()), ("k8s.node.name", n.meta.name.as_str())]
            .iter()
            .filter(|(k, _)| !o.disabled_attrs.contains(*k))
            .map(|(k, v)| kv(k, v))
            .collect();
        out.push(pb::ResourceMetrics {
            resource: Some(Resource { attributes: attrs, ..Default::default() }),
            scope_metrics: vec![pb::ScopeMetrics {
                scope: Some(opentelemetry_proto::tonic::common::v1::InstrumentationScope { name: SCOPE_NAME.into(), version: o.version.into(), ..Default::default() }),
                metrics,
                ..Default::default()
            }],
            schema_url: SCHEMA_URL.into(),
        });
    }

    for n in s.namespaces.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.namespace.phase", vec![], i(n.phase));
        out.extend(finish(b, o, "k8s.namespace", &["k8s.namespace.uid"], &["k8s.namespace.name"], &[("k8s.namespace.uid", &n.meta.uid), ("k8s.namespace.name", &n.meta.name)]));
    }

    for r in s.replication_controllers.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.replication_controller.desired", vec![], i(r.desired));
        b.rec("k8s.replication_controller.available", vec![], i(r.available));
        out.extend(finish(
            b, o, "k8s.replicationcontroller", &["k8s.replicationcontroller.uid"], &["k8s.replicationcontroller.name"],
            &[("k8s.replicationcontroller.uid", &r.meta.uid), ("k8s.replicationcontroller.name", &r.meta.name), ("k8s.namespace.name", &r.meta.ns)],
        ));
    }

    for q in s.quotas.lock().unwrap().values() {
        let mut b = builder(o);
        for (k, v) in &q.hard {
            b.rec("k8s.resource_quota.hard_limit", vec![kv("resource", k)], i(*v));
        }
        for (k, v) in &q.used {
            b.rec("k8s.resource_quota.used", vec![kv("resource", k)], i(*v));
        }
        out.extend(finish(
            b, o, "k8s.resourcequota", &["k8s.resourcequota.uid"], &["k8s.resourcequota.name"],
            &[("k8s.resourcequota.uid", &q.meta.uid), ("k8s.resourcequota.name", &q.meta.name), ("k8s.namespace.name", &q.meta.ns)],
        ));
    }

    for d in s.deployments.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.deployment.desired", vec![], i(d.desired));
        b.rec("k8s.deployment.available", vec![], i(d.available));
        out.extend(finish(
            b, o, "k8s.deployment", &["k8s.deployment.uid"], &["k8s.deployment.name"],
            &[("k8s.deployment.uid", &d.meta.uid), ("k8s.deployment.name", &d.meta.name), ("k8s.namespace.name", &d.meta.ns)],
        ));
    }

    for r in s.replicasets.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.replicaset.desired", vec![], i(r.desired));
        b.rec("k8s.replicaset.available", vec![], i(r.available));
        out.extend(finish(
            b, o, "k8s.replicaset", &["k8s.replicaset.uid"], &["k8s.replicaset.name"],
            &[("k8s.replicaset.uid", &r.meta.uid), ("k8s.replicaset.name", &r.meta.name), ("k8s.namespace.name", &r.meta.ns)],
        ));
    }

    for d in s.daemonsets.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.daemonset.current_scheduled_nodes", vec![], i(d.current_scheduled));
        b.rec("k8s.daemonset.desired_scheduled_nodes", vec![], i(d.desired_scheduled));
        b.rec("k8s.daemonset.misscheduled_nodes", vec![], i(d.misscheduled));
        b.rec("k8s.daemonset.ready_nodes", vec![], i(d.ready));
        out.extend(finish(
            b, o, "k8s.daemonset", &["k8s.daemonset.uid"], &["k8s.daemonset.name"],
            &[("k8s.daemonset.uid", &d.meta.uid), ("k8s.daemonset.name", &d.meta.name), ("k8s.namespace.name", &d.meta.ns)],
        ));
    }

    for st in s.statefulsets.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.statefulset.desired_pods", vec![], i(st.desired));
        b.rec("k8s.statefulset.ready_pods", vec![], i(st.ready));
        b.rec("k8s.statefulset.current_pods", vec![], i(st.current));
        b.rec("k8s.statefulset.updated_pods", vec![], i(st.updated));
        out.extend(finish(
            b, o, "k8s.statefulset", &["k8s.statefulset.uid"], &["k8s.statefulset.name"],
            &[("k8s.statefulset.uid", &st.meta.uid), ("k8s.statefulset.name", &st.meta.name), ("k8s.namespace.name", &st.meta.ns)],
        ));
    }

    for j in s.jobs.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.job.active_pods", vec![], i(j.active));
        b.rec("k8s.job.failed_pods", vec![], i(j.failed));
        b.rec("k8s.job.successful_pods", vec![], i(j.succeeded));
        if let Some(v) = j.completions {
            b.rec("k8s.job.desired_successful_pods", vec![], i(v));
        }
        if let Some(v) = j.parallelism {
            b.rec("k8s.job.max_parallel_pods", vec![], i(v));
        }
        out.extend(finish(
            b, o, "k8s.job", &["k8s.job.uid"], &["k8s.job.name"],
            &[("k8s.job.uid", &j.meta.uid), ("k8s.job.name", &j.meta.name), ("k8s.namespace.name", &j.meta.ns)],
        ));
    }

    for c in s.cronjobs.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.cronjob.active_jobs", vec![], i(c.active_jobs));
        out.extend(finish(
            b, o, "k8s.cronjob", &["k8s.cronjob.uid"], &["k8s.cronjob.name"],
            &[("k8s.cronjob.uid", &c.meta.uid), ("k8s.cronjob.name", &c.meta.name), ("k8s.namespace.name", &c.meta.ns)],
        ));
    }

    for h in s.hpas.lock().unwrap().values() {
        let mut b = builder(o);
        b.rec("k8s.hpa.max_replicas", vec![], i(h.max));
        b.rec("k8s.hpa.min_replicas", vec![], i(h.min));
        b.rec("k8s.hpa.current_replicas", vec![], i(h.current));
        b.rec("k8s.hpa.desired_replicas", vec![], i(h.desired));
        out.extend(finish(
            b, o, "k8s.hpa", &["k8s.hpa.uid"], &["k8s.hpa.name"],
            &[("k8s.hpa.uid", &h.meta.uid), ("k8s.hpa.name", &h.meta.name), ("k8s.namespace.name", &h.meta.ns)],
        ));
    }

    out
}

fn gauge(name: &str, desc: &str, unit: &str, v: pb::number_data_point::Value, now: u64) -> pb::Metric {
    pb::Metric {
        name: name.into(),
        description: desc.into(),
        unit: unit.into(),
        data: Some(pb::metric::Data::Gauge(pb::Gauge {
            data_points: vec![pb::NumberDataPoint { time_unix_nano: now, value: Some(v), ..Default::default() }],
        })),
        ..Default::default()
    }
}

#[allow(unused)]
fn _assert_types(_: &slim::Pod) {}
