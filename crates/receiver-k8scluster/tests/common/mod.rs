#![allow(dead_code)]
//! Shared fixtures: build slim stores from JSON API objects and run the metric mapping.

use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, ReplicaSet, StatefulSet};
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{Namespace, Node, Pod, ReplicationController, ResourceQuota};
use opentelemetry_proto::tonic::metrics::v1::ResourceMetrics;
use receiver_k8scluster::{metrics, slim, Stores};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashSet;

pub const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/testdata/");

pub fn golden_text(name: &str) -> String {
    std::fs::read_to_string(format!("{DIR}{name}")).unwrap()
}

fn obj<T: DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

/// Insert helpers: keyed by UID like the watcher does.
pub fn add_pod(s: &Stores, v: Value) {
    let p = slim::pod(&obj::<Pod>(v)).unwrap();
    s.pods.lock().unwrap().insert(p.meta.uid.clone(), p);
}
pub fn add_node(s: &Stores, v: Value, allocatable: &[String]) {
    let n = slim::node(&obj::<Node>(v), allocatable).unwrap();
    s.nodes.lock().unwrap().insert(n.meta.uid.clone(), n);
}
pub fn add_namespace(s: &Stores, v: Value) {
    let n = slim::namespace(&obj::<Namespace>(v)).unwrap();
    s.namespaces.lock().unwrap().insert(n.meta.uid.clone(), n);
}
pub fn add_rc(s: &Stores, v: Value) {
    if let Some(r) = slim::replication_controller(&obj::<ReplicationController>(v)) {
        s.replication_controllers.lock().unwrap().insert(r.meta.uid.clone(), r);
    }
}
pub fn add_quota(s: &Stores, v: Value) {
    let q = slim::quota(&obj::<ResourceQuota>(v)).unwrap();
    s.quotas.lock().unwrap().insert(q.meta.uid.clone(), q);
}
pub fn add_deployment(s: &Stores, v: Value) {
    let d = slim::deployment(&obj::<Deployment>(v)).unwrap();
    s.deployments.lock().unwrap().insert(d.meta.uid.clone(), d);
}
pub fn add_replicaset(s: &Stores, v: Value) {
    if let Some(r) = slim::replicaset(&obj::<ReplicaSet>(v)) {
        s.replicasets.lock().unwrap().insert(r.meta.uid.clone(), r);
    }
}
pub fn add_daemonset(s: &Stores, v: Value) {
    let d = slim::daemonset(&obj::<DaemonSet>(v)).unwrap();
    s.daemonsets.lock().unwrap().insert(d.meta.uid.clone(), d);
}
pub fn add_statefulset(s: &Stores, v: Value) {
    if let Some(x) = slim::statefulset(&obj::<StatefulSet>(v)) {
        s.statefulsets.lock().unwrap().insert(x.meta.uid.clone(), x);
    }
}
pub fn add_job(s: &Stores, v: Value) {
    let j = slim::job(&obj::<Job>(v)).unwrap();
    s.jobs.lock().unwrap().insert(j.meta.uid.clone(), j);
}
pub fn add_cronjob(s: &Stores, v: Value) {
    let c = slim::cronjob(&obj::<CronJob>(v)).unwrap();
    s.cronjobs.lock().unwrap().insert(c.meta.uid.clone(), c);
}
pub fn add_hpa(s: &Stores, v: Value) {
    let h = slim::hpa(&obj::<HorizontalPodAutoscaler>(v)).unwrap();
    s.hpas.lock().unwrap().insert(h.meta.uid.clone(), h);
}

pub struct Cfg {
    pub conditions: Vec<String>,
    pub allocatable: Vec<String>,
    pub disabled_metrics: HashSet<String>,
    pub disabled_attrs: HashSet<String>,
}

impl Default for Cfg {
    fn default() -> Self {
        Self { conditions: vec!["Ready".into()], allocatable: vec![], disabled_metrics: HashSet::new(), disabled_attrs: HashSet::new() }
    }
}

pub fn run(s: &Stores, c: &Cfg) -> Vec<ResourceMetrics> {
    metrics::build(
        s,
        &metrics::Opts {
            now_nanos: 2_000_000,
            version: "latest",
            disabled_metrics: &c.disabled_metrics,
            disabled_attrs: &c.disabled_attrs,
            conditions: &c.conditions,
            allocatable: &c.allocatable,
        },
    )
}

pub fn meta(kind: &str, id: &str, ns: Option<&str>) -> Value {
    let mut m = json!({"name": format!("test-{kind}-{id}"), "uid": format!("test-{kind}-{id}-uid")});
    if let Some(ns) = ns {
        m["namespace"] = json!(ns);
    }
    m
}
