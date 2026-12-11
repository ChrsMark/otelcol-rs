//! Slim cached representations of the watched objects: only the fields needed to compute the
//! default metrics (the equivalent of upstream's informer transforms), converted from the
//! full API objects as soon as an event arrives so the full objects are never retained.

use k8s_common::image::{parse_image, strip_runtime_prefix};
use k8s_common::quantity::Quantity;
use k8s_openapi::api::apps::v1::{DaemonSet as ApiDaemonSet, Deployment as ApiDeployment, ReplicaSet as ApiReplicaSet, StatefulSet as ApiStatefulSet};
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler as ApiHpa;
use k8s_openapi::api::batch::v1::{CronJob as ApiCronJob, Job as ApiJob};
use k8s_openapi::api::core::v1::{Namespace as ApiNamespace, Node as ApiNode, Pod as ApiPod, ReplicationController as ApiRc, ResourceQuota as ApiQuota};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity as ApiQuantity;
use kube::ResourceExt;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct Meta {
    pub uid: String,
    pub name: String,
    pub ns: String,
}

fn meta<K: ResourceExt>(o: &K) -> Option<Meta> {
    Some(Meta { uid: o.uid()?, name: o.name_any(), ns: o.namespace().unwrap_or_default() })
}

#[derive(Debug, Clone, Default)]
pub struct Res {
    pub cpu: Option<f64>,
    pub memory: Option<i64>,
    pub storage: Option<i64>,
    pub ephemeral_storage: Option<i64>,
}

fn res(m: &Option<BTreeMap<String, ApiQuantity>>) -> Res {
    let mut r = Res::default();
    for (k, v) in m.iter().flatten() {
        let Some(q) = Quantity::parse(&v.0) else { continue };
        match k.as_str() {
            "cpu" => r.cpu = Some(q.milli_value() as f64 / 1000.0),
            "memory" => r.memory = Some(q.value()),
            "storage" => r.storage = Some(q.value()),
            "ephemeral-storage" => r.ephemeral_storage = Some(q.value()),
            _ => {}
        }
    }
    r
}

#[derive(Debug, Clone)]
pub struct ContainerStatus {
    pub id: String,
    pub restarts: i64,
    pub ready: bool,
}

#[derive(Debug, Clone)]
pub struct Container {
    pub name: String,
    /// (repository, tag); only populated when a status exists, as upstream.
    pub image: Option<(String, String)>,
    pub status: Option<ContainerStatus>,
    pub requests: Res,
    pub limits: Res,
}

#[derive(Debug, Clone)]
pub struct Pod {
    pub meta: Meta,
    pub node: String,
    pub phase: i64,
    pub containers: Vec<Container>,
}

pub fn pod(p: &ApiPod) -> Option<Pod> {
    let m = meta(p)?;
    let spec = p.spec.as_ref();
    let status = p.status.as_ref();
    let phase = match status.and_then(|s| s.phase.as_deref()) {
        Some("Pending") => 1,
        Some("Running") => 2,
        Some("Succeeded") => 3,
        Some("Failed") => 4,
        _ => 5,
    };
    let containers = spec
        .map(|s| &s.containers[..])
        .unwrap_or(&[])
        .iter()
        .map(|c| {
            let cs = status.and_then(|s| s.container_statuses.as_ref()).and_then(|v| v.iter().find(|cs| cs.name == c.name));
            let (rq, lm) = c.resources.as_ref().map(|r| (res(&r.requests), res(&r.limits))).unwrap_or_default();
            Container {
                name: c.name.clone(),
                image: cs.and_then(|_| c.image.as_deref().and_then(parse_image)),
                status: cs.map(|cs| ContainerStatus {
                    id: strip_runtime_prefix(cs.container_id.as_deref().unwrap_or("")),
                    restarts: cs.restart_count as i64,
                    ready: cs.ready,
                }),
                requests: rq,
                limits: lm,
            }
        })
        .collect();
    Some(Pod { meta: m, node: spec.and_then(|s| s.node_name.clone()).unwrap_or_default(), phase, containers })
}

#[derive(Debug, Clone)]
pub struct Node {
    pub meta: Meta,
    /// Condition type -> 1 (True) / 0 (False) / -1 (Unknown).
    pub conditions: Vec<(String, i64)>,
    /// Requested allocatable types only: (type, Value(), MilliValue()).
    pub allocatable: Vec<(String, i64, i64)>,
}

pub fn node(n: &ApiNode, allocatable_types: &[String]) -> Option<Node> {
    let m = meta(n)?;
    let st = n.status.as_ref();
    let conditions = st
        .and_then(|s| s.conditions.as_ref())
        .map(|cs| {
            cs.iter()
                .map(|c| (c.type_.clone(), match c.status.as_str() { "True" => 1, "False" => 0, _ => -1 }))
                .collect()
        })
        .unwrap_or_default();
    let allocatable = allocatable_types
        .iter()
        .filter_map(|t| {
            let q = Quantity::parse(&st?.allocatable.as_ref()?.get(t)?.0)?;
            Some((t.clone(), q.value(), q.milli_value()))
        })
        .collect();
    Some(Node { meta: m, conditions, allocatable })
}

#[derive(Debug, Clone)]
pub struct Namespace {
    pub meta: Meta,
    pub phase: i64,
}

pub fn namespace(n: &ApiNamespace) -> Option<Namespace> {
    let phase = match n.status.as_ref().and_then(|s| s.phase.as_deref()) {
        Some("Active") => 1,
        Some("Terminating") => 0,
        Some("") | None => -1,
        Some(_) => 0,
    };
    Some(Namespace { meta: meta(n)?, phase })
}

/// ReplicaSet / ReplicationController: skipped upstream when `spec.replicas` is unset.
#[derive(Debug, Clone)]
pub struct Replicated {
    pub meta: Meta,
    pub desired: i64,
    pub available: i64,
}

pub fn replicaset(r: &ApiReplicaSet) -> Option<Replicated> {
    Some(Replicated {
        meta: meta(r)?,
        desired: r.spec.replicas? as i64,
        available: r.status.as_ref().and_then(|s| s.available_replicas).unwrap_or(0) as i64,
    })
}

pub fn replication_controller(r: &ApiRc) -> Option<Replicated> {
    Some(Replicated {
        meta: meta(r)?,
        desired: r.spec.as_ref()?.replicas? as i64,
        available: r.status.as_ref().and_then(|s| s.available_replicas).unwrap_or(0) as i64,
    })
}

#[derive(Debug, Clone)]
pub struct Deployment {
    pub meta: Meta,
    pub desired: i64,
    pub available: i64,
}

pub fn deployment(d: &ApiDeployment) -> Option<Deployment> {
    Some(Deployment {
        meta: meta(d)?,
        // The API server defaults spec.replicas to 1.
        desired: d.spec.replicas.unwrap_or(1) as i64,
        available: d.status.as_ref().and_then(|s| s.available_replicas).unwrap_or(0) as i64,
    })
}

#[derive(Debug, Clone)]
pub struct DaemonSet {
    pub meta: Meta,
    pub current_scheduled: i64,
    pub desired_scheduled: i64,
    pub misscheduled: i64,
    pub ready: i64,
}

pub fn daemonset(d: &ApiDaemonSet) -> Option<DaemonSet> {
    let s = d.status.as_ref();
    Some(DaemonSet {
        meta: meta(d)?,
        current_scheduled: s.map(|s| s.current_number_scheduled).unwrap_or(0) as i64,
        desired_scheduled: s.map(|s| s.desired_number_scheduled).unwrap_or(0) as i64,
        misscheduled: s.map(|s| s.number_misscheduled).unwrap_or(0) as i64,
        ready: s.map(|s| s.number_ready).unwrap_or(0) as i64,
    })
}

#[derive(Debug, Clone)]
pub struct StatefulSet {
    pub meta: Meta,
    pub desired: i64,
    pub ready: i64,
    pub current: i64,
    pub updated: i64,
}

/// Skipped upstream when `spec.replicas` is unset.
pub fn statefulset(s: &ApiStatefulSet) -> Option<StatefulSet> {
    let st = s.status.as_ref();
    Some(StatefulSet {
        meta: meta(s)?,
        desired: s.spec.replicas? as i64,
        ready: st.and_then(|s| s.ready_replicas).unwrap_or(0) as i64,
        current: st.and_then(|s| s.current_replicas).unwrap_or(0) as i64,
        updated: st.and_then(|s| s.updated_replicas).unwrap_or(0) as i64,
    })
}

#[derive(Debug, Clone)]
pub struct Job {
    pub meta: Meta,
    pub active: i64,
    pub failed: i64,
    pub succeeded: i64,
    pub completions: Option<i64>,
    pub parallelism: Option<i64>,
}

pub fn job(j: &ApiJob) -> Option<Job> {
    let st = j.status.as_ref();
    Some(Job {
        meta: meta(j)?,
        active: st.and_then(|s| s.active).unwrap_or(0) as i64,
        failed: st.and_then(|s| s.failed).unwrap_or(0) as i64,
        succeeded: st.and_then(|s| s.succeeded).unwrap_or(0) as i64,
        completions: j.spec.as_ref().and_then(|s| s.completions).map(i64::from),
        parallelism: j.spec.as_ref().and_then(|s| s.parallelism).map(i64::from),
    })
}

#[derive(Debug, Clone)]
pub struct CronJob {
    pub meta: Meta,
    pub active_jobs: i64,
}

pub fn cronjob(c: &ApiCronJob) -> Option<CronJob> {
    Some(CronJob { meta: meta(c)?, active_jobs: c.status.as_ref().and_then(|s| s.active.as_ref()).map(|a| a.len()).unwrap_or(0) as i64 })
}

#[derive(Debug, Clone)]
pub struct Hpa {
    pub meta: Meta,
    pub max: i64,
    pub min: i64,
    pub current: i64,
    pub desired: i64,
}

pub fn hpa(h: &ApiHpa) -> Option<Hpa> {
    let spec = &h.spec;
    let st = h.status.as_ref();
    Some(Hpa {
        meta: meta(h)?,
        max: spec.max_replicas as i64,
        min: spec.min_replicas.unwrap_or(1) as i64, // API default
        current: st.and_then(|s| s.current_replicas).unwrap_or(0) as i64,
        desired: st.map(|s| s.desired_replicas).unwrap_or(0) as i64,
    })
}

#[derive(Debug, Clone)]
pub struct Quota {
    pub meta: Meta,
    /// (resource, value) where cpu-suffixed resources use MilliValue(), as upstream.
    pub hard: Vec<(String, i64)>,
    pub used: Vec<(String, i64)>,
}

pub fn quota(q: &ApiQuota) -> Option<Quota> {
    let conv = |m: Option<&BTreeMap<String, ApiQuantity>>| -> Vec<(String, i64)> {
        m.into_iter()
            .flatten()
            .filter_map(|(k, v)| {
                let q = Quantity::parse(&v.0)?;
                Some((k.clone(), if k.ends_with(".cpu") { q.milli_value() } else { q.value() }))
            })
            .collect()
    };
    let st = q.status.as_ref();
    Some(Quota { meta: meta(q)?, hard: conv(st.and_then(|s| s.hard.as_ref())), used: conv(st.and_then(|s| s.used.as_ref())) })
}
