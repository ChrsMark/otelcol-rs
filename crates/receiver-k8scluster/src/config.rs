//! k8s_cluster config, upstream-shaped. Options we do not implement are rejected at startup
//! so a comparison against the upstream receiver is never silently skewed.

use crate::defs::DEFS;
use anyhow::bail;
use otelcol_core::config::parse_duration;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

#[derive(Debug, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub auth_type: Option<String>,
    pub collection_interval: Option<String>,
    pub node_conditions_to_report: Option<Vec<String>>,
    pub allocatable_types_to_report: Vec<String>,
    pub distribution: Option<String>,
    pub metadata_exporters: Vec<String>,
    /// Accepted for compatibility: metadata (entity events) collection is not implemented.
    pub metadata_collection_interval: Option<String>,
    pub namespaces: Vec<String>,
    pub namespace: String,
    pub metrics: BTreeMap<String, Toggle>,
    pub resource_attributes: BTreeMap<String, Toggle>,
    pub k8s_leader_elector: Option<String>,
    pub collect_sidecar_container_metrics: bool,
    pub collect_all_init_container_metrics: bool,
    pub collect_ephemeral_container_metrics: bool,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Toggle {
    pub enabled: bool,
}

/// Resource attributes enabled by default upstream.
const DEFAULT_ATTRS: &[&str] = &[
    "container.id", "container.image.name", "container.image.tag", "k8s.container.name",
    "k8s.cronjob.name", "k8s.cronjob.uid", "k8s.daemonset.name", "k8s.daemonset.uid",
    "k8s.deployment.name", "k8s.deployment.uid", "k8s.hpa.name", "k8s.hpa.uid",
    "k8s.job.name", "k8s.job.uid", "k8s.namespace.name", "k8s.namespace.uid",
    "k8s.node.name", "k8s.node.uid", "k8s.pod.name", "k8s.pod.uid",
    "k8s.replicaset.name", "k8s.replicaset.uid", "k8s.replicationcontroller.name",
    "k8s.replicationcontroller.uid", "k8s.resourcequota.name", "k8s.resourcequota.uid",
    "k8s.statefulset.name", "k8s.statefulset.uid",
];

#[derive(Debug, Clone)]
pub struct Resolved {
    pub interval: Duration,
    pub conditions: Vec<String>,
    pub allocatable: Vec<String>,
    pub namespaces: Vec<String>,
    pub disabled_metrics: HashSet<String>,
    pub disabled_attrs: HashSet<String>,
}

impl Config {
    pub fn resolve(&self) -> anyhow::Result<Resolved> {
        if let Some(a) = &self.auth_type {
            if a != "serviceAccount" && a != "kubeConfig" {
                bail!("auth_type {a:?} is not supported");
            }
        }
        if let Some(d) = &self.distribution {
            if d != "kubernetes" {
                bail!("distribution {d:?} is not supported (kubernetes only)");
            }
        }
        if !self.metadata_exporters.is_empty() {
            bail!("metadata_exporters (entity events) are not supported by otelcol-rs k8s_cluster");
        }
        if !self.namespace.is_empty() {
            bail!("`namespace` is no longer supported upstream; use `namespaces`");
        }
        if self.k8s_leader_elector.is_some() {
            bail!("k8s_leader_elector is not supported by otelcol-rs k8s_cluster");
        }
        if self.collect_sidecar_container_metrics || self.collect_all_init_container_metrics || self.collect_ephemeral_container_metrics {
            bail!("collect_*_container_metrics options are not supported by otelcol-rs k8s_cluster");
        }

        let mut disabled_metrics = HashSet::new();
        for (name, t) in &self.metrics {
            let known = DEFS.iter().any(|d| d.name == name);
            match (known, t.enabled) {
                (true, false) => {
                    disabled_metrics.insert(name.clone());
                }
                (false, true) => bail!("metric {name} is not supported by otelcol-rs k8s_cluster (default metrics only)"),
                _ => {}
            }
        }
        let mut disabled_attrs = HashSet::new();
        for (name, t) in &self.resource_attributes {
            let known = DEFAULT_ATTRS.contains(&name.as_str());
            match (known, t.enabled) {
                (true, false) => {
                    disabled_attrs.insert(name.clone());
                }
                (false, true) => bail!("resource attribute {name} is not supported by otelcol-rs k8s_cluster (default attributes only)"),
                _ => {}
            }
        }

        Ok(Resolved {
            interval: parse_duration(self.collection_interval.as_deref().unwrap_or("10s"))?,
            conditions: self.node_conditions_to_report.clone().unwrap_or_else(|| vec!["Ready".into()]),
            allocatable: self.allocatable_types_to_report.clone(),
            namespaces: self.namespaces.clone(),
            disabled_metrics,
            disabled_attrs,
        })
    }
}
