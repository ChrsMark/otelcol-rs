//! k8sattributes config, upstream-shaped. Anything we do not implement is rejected at
//! startup so a comparison against the upstream processor is never silently skewed.

use anyhow::{bail, Context};
use otelcol_core::config::parse_duration;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub auth_type: Option<String>,
    pub passthrough: bool,
    pub filter: Filter,
    pub pod_association: Vec<Association>,
    pub extract: Extract,
    pub exclude: Exclude,
    pub wait_for_metadata: bool,
    pub wait_for_metadata_timeout: Option<String>,
    /// Accepted for compatibility; the kube watcher has no periodic resync.
    pub watch_sync_period: Option<String>,
    pub pod_delete_grace_period: Option<String>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub node: String,
    pub node_from_env_var: String,
    pub namespace: String,
    pub labels: Vec<serde_yaml::Value>,
    pub fields: Vec<serde_yaml::Value>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Association {
    pub sources: Vec<Source>,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Source {
    pub from: String,
    pub name: String,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Extract {
    pub metadata: Option<Vec<String>>,
    pub labels: Vec<serde_yaml::Value>,
    pub annotations: Vec<serde_yaml::Value>,
    pub otel_annotations: bool,
}

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Exclude {
    /// `None` => upstream default (jaeger-agent, jaeger-collector).
    pub pods: Option<Vec<ExcludePod>>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ExcludePod {
    pub name: String,
}

/// Metadata fields enabled by default upstream. Targets the semconv-v1 behaviour that is the
/// default since v0.145 (`DontEmitV0K8sConventions` + `EmitV1K8sConventions` are beta, i.e. on):
/// the legacy `container.image.tag` is accepted but never emitted; `container.image.tags` is.
const DEFAULT_METADATA: &[&str] = &[
    "k8s.namespace.name",
    "k8s.pod.name",
    "k8s.pod.uid",
    "k8s.pod.start_time",
    "k8s.deployment.name",
    "k8s.node.name",
    "container.image.name",
    "container.image.tags",
];

/// Fields we implement (pod-derived only; no extra informers).
const SUPPORTED: &[&str] = &[
    "k8s.namespace.name",
    "k8s.pod.name",
    "k8s.pod.uid",
    "k8s.pod.start_time",
    "k8s.pod.ip",
    "k8s.pod.hostname",
    "k8s.node.name",
    "k8s.deployment.name",
    "k8s.replicaset.name",
    "k8s.replicaset.uid",
    "k8s.daemonset.name",
    "k8s.daemonset.uid",
    "k8s.statefulset.name",
    "k8s.statefulset.uid",
    "k8s.job.name",
    "k8s.job.uid",
    "k8s.cronjob.name",
    "k8s.container.name",
    "container.id",
    "container.image.name",
    "container.image.tag",
    "container.image.tags",
    "service.name",
    "service.namespace",
    "service.instance.id",
];

/// Fields that are valid upstream but need data we do not watch or a feature gate that is off.
const IGNORED_GATED: &[&str] = &[];

#[derive(Debug, Default, Clone)]
pub struct Rules {
    pub namespace: bool,
    pub pod_name: bool,
    pub pod_uid: bool,
    pub start_time: bool,
    pub pod_ip: bool,
    pub pod_hostname: bool,
    pub node: bool,
    pub deployment_name: bool,
    pub replicaset_name: bool,
    pub replicaset_uid: bool,
    pub daemonset_name: bool,
    pub daemonset_uid: bool,
    pub statefulset_name: bool,
    pub statefulset_uid: bool,
    pub job_name: bool,
    pub job_uid: bool,
    pub cronjob_name: bool,
    pub container_name: bool,
    pub container_id: bool,
    pub image_name: bool,
    /// Legacy `container.image.tag`: accepted, never emitted (v0 conventions are off by default).
    pub image_tag: bool,
    pub image_tags: bool,
    pub service_name: bool,
    pub service_namespace: bool,
    pub service_instance_id: bool,
}

impl Rules {
    pub fn from_fields(fields: &[String]) -> anyhow::Result<Self> {
        let set: HashSet<&str> = fields.iter().map(String::as_str).collect();
        for f in &set {
            if !SUPPORTED.contains(f) && !IGNORED_GATED.contains(f) {
                bail!("extract.metadata field {f:?} is not supported by otelcol-rs k8sattributes");
            }
        }
        let has = |k: &str| set.contains(k);
        Ok(Rules {
            namespace: has("k8s.namespace.name"),
            pod_name: has("k8s.pod.name"),
            pod_uid: has("k8s.pod.uid"),
            start_time: has("k8s.pod.start_time"),
            pod_ip: has("k8s.pod.ip"),
            pod_hostname: has("k8s.pod.hostname"),
            node: has("k8s.node.name"),
            deployment_name: has("k8s.deployment.name"),
            replicaset_name: has("k8s.replicaset.name"),
            replicaset_uid: has("k8s.replicaset.uid"),
            daemonset_name: has("k8s.daemonset.name"),
            daemonset_uid: has("k8s.daemonset.uid"),
            statefulset_name: has("k8s.statefulset.name"),
            statefulset_uid: has("k8s.statefulset.uid"),
            job_name: has("k8s.job.name"),
            job_uid: has("k8s.job.uid"),
            cronjob_name: has("k8s.cronjob.name"),
            container_name: has("k8s.container.name"),
            container_id: has("container.id"),
            image_name: has("container.image.name"),
            image_tag: has("container.image.tag"),
            image_tags: has("container.image.tags"),
            service_name: has("service.name"),
            service_namespace: has("service.namespace"),
            service_instance_id: has("service.instance.id"),
        })
    }

    /// Mirrors upstream `needContainerAttributes`.
    pub fn need_container_attributes(&self) -> bool {
        self.container_name || self.container_id || self.image_name || self.image_tag || self.image_tags || self.service_instance_id
    }
}

/// How a resource is mapped to a pod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdSource {
    PodUid,
    PodIp,
    /// `host.name`, only valid if the value is an IP address.
    HostNameIp,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub rules: Rules,
    /// Empty => upstream "no associations" behaviour.
    pub associations: Vec<Vec<IdSource>>,
    pub has_associations: bool,
    pub node: Option<String>,
    pub namespace: Option<String>,
    pub excludes: Vec<regex::Regex>,
    pub grace: Duration,
    pub wait_timeout: Duration,
}

impl Config {
    pub fn resolve(&self) -> anyhow::Result<Resolved> {
        if self.passthrough {
            bail!("passthrough mode is not supported by otelcol-rs k8sattributes");
        }
        if let Some(a) = &self.auth_type {
            if a != "serviceAccount" && a != "kubeConfig" {
                bail!("auth_type {a:?} is not supported");
            }
        }
        if !self.filter.labels.is_empty() || !self.filter.fields.is_empty() {
            bail!("filter.labels / filter.fields are not supported by otelcol-rs k8sattributes");
        }
        if !self.extract.labels.is_empty() || !self.extract.annotations.is_empty() || self.extract.otel_annotations {
            bail!("extract.labels / extract.annotations / extract.otel_annotations are not supported by otelcol-rs k8sattributes");
        }

        let fields: Vec<String> = match &self.extract.metadata {
            Some(m) => m.clone(),
            None => DEFAULT_METADATA.iter().map(|s| s.to_string()).collect(),
        };
        let rules = Rules::from_fields(&fields)?;

        let mut associations = Vec::new();
        for a in &self.pod_association {
            if a.sources.len() != 1 {
                bail!("pod_association with {} sources is not supported (exactly one source required)", a.sources.len());
            }
            let s = &a.sources[0];
            let parsed = match (s.from.as_str(), s.name.as_str()) {
                ("resource_attribute", "k8s.pod.uid") => vec![IdSource::PodUid],
                ("resource_attribute", "k8s.pod.ip") => vec![IdSource::PodIp],
                ("resource_attribute", "host.name") => vec![IdSource::HostNameIp],
                // No connection context exists in this collector: always skipped, like upstream
                // does when the client info is empty.
                ("connection", _) => vec![],
                (f, n) => bail!("pod_association source {f}/{n} is not supported"),
            };
            associations.push(parsed);
        }

        let node = if !self.filter.node.is_empty() {
            Some(self.filter.node.clone())
        } else if !self.filter.node_from_env_var.is_empty() {
            let v = std::env::var(&self.filter.node_from_env_var)
                .with_context(|| format!("filter.node_from_env_var: {} is not set", self.filter.node_from_env_var))?;
            Some(v)
        } else {
            None
        };

        let exclude_names: Vec<String> = match &self.exclude.pods {
            Some(p) => p.iter().map(|p| p.name.clone()).collect(),
            None => vec!["jaeger-agent".into(), "jaeger-collector".into()],
        };
        let excludes = exclude_names.iter().map(|n| regex::Regex::new(n)).collect::<Result<Vec<_>, _>>()?;

        Ok(Resolved {
            rules,
            has_associations: !self.pod_association.is_empty(),
            associations,
            node,
            namespace: (!self.filter.namespace.is_empty()).then(|| self.filter.namespace.clone()),
            excludes,
            grace: parse_duration(self.pod_delete_grace_period.as_deref().unwrap_or("120s"))?,
            wait_timeout: parse_duration(self.wait_for_metadata_timeout.as_deref().unwrap_or("10s"))?,
        })
    }
}
