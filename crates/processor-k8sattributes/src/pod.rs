//! Slim pod representation and attribute extraction (port of upstream `extractPodAttributes`
//! and `extractPodContainersAttributes`, restricted to pod-derived fields).

use crate::config::Resolved;
use k8s_openapi::api::core::v1::Pod as ApiPod;
use std::sync::OnceLock;

const POD_TEMPLATE_HASH: &str = "pod-template-hash";
const IGNORE_ANNOTATION: &str = "opentelemetry.io/k8s-processor/ignore";
/// Max skew between a Job name's timestamp suffix and the pod creation time (upstream: 1 day).
const CRONJOB_SKEW_MINUTES: i64 = 60 * 24;

#[derive(Debug, Default)]
pub struct Container {
    pub name: String,
    /// Runtime-prefix-stripped container id of the current status, if any.
    pub id: Option<String>,
    pub image_name: Option<String>,
    /// Image tag, kept only when `container.image.tags` is extracted.
    pub image_tag: Option<String>,
    /// Container id, only when `container.id` is extracted (upstream `ContainerStatus.ContainerID`).
    pub status_id: Option<String>,
    pub service_instance_id: Option<String>,
}

#[derive(Debug, Default)]
pub struct Pod {
    pub uid: String,
    pub ip: String,
    pub host_network: bool,
    pub attrs: Vec<(&'static str, String)>,
    pub containers: Vec<Container>,
}

pub use k8s_common::image::parse_image;
use k8s_common::image::strip_runtime_prefix;

/// Deployment name from a ReplicaSet name + pod-template-hash label; empty if not Deployment-managed.
pub fn deployment_from_replicaset(rs: &str, hash: Option<&str>) -> Option<String> {
    let hash = hash.filter(|h| !h.is_empty())?;
    let suffix = format!("-{hash}");
    (!rs.is_empty() && rs.ends_with(&suffix)).then(|| rs[..rs.len() - suffix.len()].to_string())
}

fn cronjob_regex() -> &'static regex::Regex {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"^(.*)-(\d{8})$").unwrap())
}

/// CronJob name from a Job name whose 8-digit suffix (minutes since epoch) is close to pod creation.
pub fn cronjob_from_job(job: &str, pod_created_unix: Option<i64>) -> Option<String> {
    let caps = cronjob_regex().captures(job)?;
    let suffix: i64 = caps[2].parse().ok()?;
    let pod_minutes = pod_created_unix? / 60;
    ((pod_minutes - suffix).abs() <= CRONJOB_SKEW_MINUTES).then(|| caps[1].to_string())
}

/// Returns `None` if the pod must be ignored (annotation or exclude list).
pub fn from_api(pod: &ApiPod, cfg: &Resolved) -> Option<Pod> {
    let r = &cfg.rules;
    let meta = &pod.metadata;
    let name = meta.name.clone().unwrap_or_default();
    let ns = meta.namespace.clone().unwrap_or_default();
    let uid = meta.uid.clone().unwrap_or_default();

    if let Some(v) = meta.annotations.as_ref().and_then(|a| a.get(IGNORE_ANNOTATION)) {
        if v.trim().eq_ignore_ascii_case("true") {
            return None;
        }
    }
    if cfg.excludes.iter().any(|re| re.is_match(&name)) {
        return None;
    }

    let spec = pod.spec.as_ref();
    let status = pod.status.as_ref();
    let labels = meta.labels.as_ref();
    let created = meta
        .creation_timestamp
        .as_ref()
        .and_then(|t| serde_json::to_value(t).ok())
        .and_then(|v| v.as_str().map(str::to_string));
    let created_unix = created.as_deref().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()).map(|d| d.timestamp());

    let mut attrs: Vec<(&'static str, String)> = Vec::with_capacity(10);
    let mut service_name = String::new();
    if r.pod_name {
        attrs.push(("k8s.pod.name", name.clone()));
    }
    if r.service_name {
        service_name = name.clone();
    }
    if r.pod_hostname {
        attrs.push(("k8s.pod.hostname", spec.and_then(|s| s.hostname.clone()).unwrap_or_default()));
    }
    let ip = status.and_then(|s| s.pod_ip.clone()).unwrap_or_default();
    if r.pod_ip {
        attrs.push(("k8s.pod.ip", ip.clone()));
    }
    if r.namespace {
        attrs.push(("k8s.namespace.name", ns.clone()));
    }
    if r.service_namespace {
        attrs.push(("service.namespace", ns.clone()));
    }
    if r.start_time {
        if let Some(c) = &created {
            attrs.push(("k8s.pod.start_time", c.clone()));
        }
    }
    if r.pod_uid {
        attrs.push(("k8s.pod.uid", uid.clone()));
    }

    for o in meta.owner_references.iter().flatten() {
        match o.kind.as_str() {
            "ReplicaSet" => {
                if r.replicaset_uid {
                    attrs.push(("k8s.replicaset.uid", o.uid.clone()));
                }
                if r.replicaset_name {
                    attrs.push(("k8s.replicaset.name", o.name.clone()));
                }
                if r.service_name {
                    service_name = o.name.clone();
                }
                if r.deployment_name || r.service_name {
                    let hash = labels.and_then(|l| l.get(POD_TEMPLATE_HASH)).map(String::as_str);
                    if let Some(d) = deployment_from_replicaset(&o.name, hash) {
                        if r.deployment_name {
                            attrs.push(("k8s.deployment.name", d.clone()));
                        }
                        if r.service_name {
                            service_name = d; // deployment name wins over replicaset name
                        }
                    }
                }
            }
            "DaemonSet" => {
                if r.daemonset_uid {
                    attrs.push(("k8s.daemonset.uid", o.uid.clone()));
                }
                if r.daemonset_name {
                    attrs.push(("k8s.daemonset.name", o.name.clone()));
                }
                if r.service_name {
                    service_name = o.name.clone();
                }
            }
            "StatefulSet" => {
                if r.statefulset_uid {
                    attrs.push(("k8s.statefulset.uid", o.uid.clone()));
                }
                if r.statefulset_name {
                    attrs.push(("k8s.statefulset.name", o.name.clone()));
                }
                if r.service_name {
                    service_name = o.name.clone();
                }
            }
            "Job" => {
                if r.job_uid {
                    attrs.push(("k8s.job.uid", o.uid.clone()));
                }
                if r.job_name {
                    attrs.push(("k8s.job.name", o.name.clone()));
                }
                if r.service_name {
                    service_name = o.name.clone();
                }
                if r.cronjob_name || r.service_name {
                    if let Some(c) = cronjob_from_job(&o.name, created_unix) {
                        if r.cronjob_name {
                            attrs.push(("k8s.cronjob.name", c.clone()));
                        }
                        if r.service_name {
                            service_name = c; // cronjob name wins over job name
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if r.node {
        attrs.push(("k8s.node.name", spec.and_then(|s| s.node_name.clone()).unwrap_or_default()));
    }
    if r.service_name {
        // app.kubernetes.io/instance has a higher precedence than app.kubernetes.io/name
        for l in ["app.kubernetes.io/name", "app.kubernetes.io/instance"] {
            if let Some(v) = labels.and_then(|m| m.get(l)) {
                service_name = v.clone();
            }
        }
        attrs.push(("service.name", service_name));
    }

    let containers = if r.need_container_attributes() { containers(pod, cfg, &name, &ns) } else { Vec::new() };
    Some(Pod { uid, ip, host_network: spec.and_then(|s| s.host_network).unwrap_or(false), attrs, containers })
}

fn containers(pod: &ApiPod, cfg: &Resolved, pod_name: &str, ns: &str) -> Vec<Container> {
    let r = &cfg.rules;
    let mut out: Vec<Container> = Vec::new();
    let find = |out: &mut Vec<Container>, name: &str| -> usize {
        match out.iter().position(|c| c.name == name) {
            Some(i) => i,
            None => {
                out.push(Container { name: name.to_string(), ..Default::default() });
                out.len() - 1
            }
        }
    };
    if r.image_name || r.image_tag || r.image_tags {
        if let Some(spec) = &pod.spec {
            for c in spec.containers.iter().chain(spec.init_containers.iter().flatten()) {
                let i = find(&mut out, &c.name);
                if let Some((repo, tag)) = c.image.as_deref().and_then(parse_image) {
                    if r.image_name {
                        out[i].image_name = Some(repo);
                    }
                    if r.image_tags {
                        out[i].image_tag = Some(tag);
                    }
                }
            }
        }
    }
    if let Some(st) = &pod.status {
        for s in st.container_statuses.iter().flatten().chain(st.init_container_statuses.iter().flatten()) {
            let i = find(&mut out, &s.name);
            if r.service_instance_id {
                out[i].service_instance_id = Some(format!("{ns}.{pod_name}.{}", s.name));
            }
            let id = strip_runtime_prefix(s.container_id.as_deref().unwrap_or(""));
            if r.container_id {
                out[i].status_id = Some(id.clone());
            }
            out[i].id = Some(id);
        }
    }
    out
}
