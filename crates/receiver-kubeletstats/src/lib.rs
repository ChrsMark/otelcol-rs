//! kubeletstats receiver: scrapes the kubelet `/stats/summary` endpoint and emits the same
//! default-enabled metrics as the upstream OpenTelemetry `kubeletstatsreceiver`.

mod build;
mod cpu;
mod defs;
pub mod summary;

pub use build::{build, Options, SCOPE_NAME, SCHEMA_URL};
pub use cpu::CpuUsageCalculator;

use anyhow::{bail, Context};
use async_trait::async_trait;
use otelcol_core::{config::parse_duration, Metrics, Receiver};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::warn;

const SA_TOKEN: &str = "/var/run/secrets/kubernetes.io/serviceaccount/token";
const SA_CA: &str = "/var/run/secrets/kubernetes.io/serviceaccount/ca.crt";

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    pub collection_interval: String,
    /// "tls" (upstream default), "serviceAccount" or "none".
    pub auth_type: String,
    pub endpoint: String,
    pub insecure_skip_verify: bool,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub metric_groups: Vec<String>,
    /// Accepted for config compatibility; only used upstream by the node-utilization metrics.
    pub node: String,
    pub collect_all_network_interfaces: AllInterfaces,
    pub metrics: BTreeMap<String, MetricToggle>,
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(default)]
pub struct AllInterfaces {
    pub pod: bool,
    pub node: bool,
}

#[derive(Debug, Deserialize, Clone)]
pub struct MetricToggle {
    pub enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            collection_interval: "10s".into(),
            auth_type: "tls".into(),
            endpoint: String::new(),
            insecure_skip_verify: false,
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            metric_groups: vec!["container".into(), "pod".into(), "node".into()],
            node: String::new(),
            collect_all_network_interfaces: AllInterfaces::default(),
            metrics: BTreeMap::new(),
        }
    }
}

pub struct KubeletStats {
    cfg: Config,
    groups: HashSet<String>,
    disabled: HashSet<String>,
    url: String,
    client: reqwest::Client,
    bearer_from_sa: bool,
}

impl KubeletStats {
    pub fn from_value(v: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let cfg: Config = match v {
            Some(v) => serde_yaml::from_value(v.clone()).context("kubeletstats config")?,
            None => Config::default(),
        };
        Self::new(cfg)
    }

    pub fn new(cfg: Config) -> anyhow::Result<Self> {
        let groups: HashSet<String> = cfg.metric_groups.iter().cloned().collect();
        for g in &groups {
            if !["container", "pod", "node", "volume"].contains(&g.as_str()) {
                bail!("invalid entry in metric_groups: {g}");
            }
        }
        // Only the default-enabled upstream metrics are implemented: refuse to run with a
        // config that expects anything else so a comparison is never silently skewed.
        let mut disabled = HashSet::new();
        for (name, t) in &cfg.metrics {
            let known = defs::DEFS.iter().any(|d| d.name == name);
            match (known, t.enabled) {
                (true, false) => {
                    disabled.insert(name.clone());
                }
                (true, true) => {}
                (false, true) => bail!("metric {name} is not supported by otelcol-rs kubeletstats (default metrics only)"),
                (false, false) => {}
            }
        }

        let mut b = reqwest::Client::builder().timeout(parse_duration("10s")?);
        let secure = cfg.auth_type != "none";
        let ca = match (cfg.auth_type.as_str(), cfg.ca_file.as_str()) {
            ("serviceAccount", "") => Some(SA_CA),
            (_, "") => None,
            (_, f) => Some(f),
        };
        match cfg.auth_type.as_str() {
            "tls" | "serviceAccount" | "none" => {}
            t => bail!("auth_type {t:?} not supported (use tls, serviceAccount or none)"),
        }
        if let Some(ca) = ca {
            // A missing default SA CA is tolerated only with insecure_skip_verify.
            match std::fs::read(ca) {
                Ok(pem) => b = b.add_root_certificate(reqwest::Certificate::from_pem(&pem)?),
                Err(e) if cfg.insecure_skip_verify => warn!(file = ca, error = %e, "cannot read CA file"),
                Err(e) => bail!("reading CA file {ca}: {e}"),
            }
        }
        if cfg.auth_type == "tls" {
            let mut pem = std::fs::read(&cfg.cert_file).with_context(|| format!("reading cert_file {:?}", cfg.cert_file))?;
            pem.extend(std::fs::read(&cfg.key_file).with_context(|| format!("reading key_file {:?}", cfg.key_file))?);
            b = b.identity(reqwest::Identity::from_pem(&pem)?);
        }
        if cfg.insecure_skip_verify {
            b = b.danger_accept_invalid_certs(true);
        }

        let endpoint = if cfg.endpoint.is_empty() {
            let host = std::env::var("HOSTNAME").or_else(|_| std::env::var("K8S_NODE_NAME")).context("endpoint not set and no HOSTNAME")?;
            if secure { format!("https://{host}:10250") } else { format!("http://{host}:10255") }
        } else if cfg.endpoint.starts_with("http://") || cfg.endpoint.starts_with("https://") {
            cfg.endpoint.clone()
        } else if secure {
            format!("https://{}", cfg.endpoint)
        } else {
            format!("http://{}", cfg.endpoint)
        };
        Ok(Self {
            url: format!("{}/stats/summary", endpoint.trim_end_matches('/')),
            client: b.build()?,
            bearer_from_sa: cfg.auth_type == "serviceAccount",
            groups,
            disabled,
            cfg,
        })
    }

    async fn fetch(&self) -> anyhow::Result<summary::Summary> {
        let mut req = self.client.get(&self.url);
        if self.bearer_from_sa {
            // Re-read each scrape: projected tokens are rotated by the kubelet.
            let tok = std::fs::read_to_string(SA_TOKEN).with_context(|| format!("reading {SA_TOKEN}"))?;
            req = req.bearer_auth(tok.trim());
        }
        let resp = req.send().await?.error_for_status()?;
        Ok(serde_json::from_slice(&resp.bytes().await?)?)
    }
}

fn now_nanos() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

#[async_trait]
impl Receiver for KubeletStats {
    async fn run(self: Box<Self>, out: mpsc::Sender<Metrics>, shutdown: CancellationToken) -> anyhow::Result<()> {
        let mut ticker = tokio::time::interval(parse_duration(&self.cfg.collection_interval)?);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut calc = CpuUsageCalculator::default();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                _ = ticker.tick() => {}
            }
            match self.fetch().await {
                Ok(s) => {
                    let opts = Options {
                        groups: &self.groups,
                        all_interfaces_pod: self.cfg.collect_all_network_interfaces.pod,
                        all_interfaces_node: self.cfg.collect_all_network_interfaces.node,
                        disabled: &self.disabled,
                        now_nanos: now_nanos(),
                        version: env!("CARGO_PKG_VERSION"),
                    };
                    let m = build(&s, &opts, &mut calc);
                    if out.send(m).await.is_err() {
                        return Ok(());
                    }
                }
                Err(e) => warn!(url = %self.url, error = %e, "failed to scrape kubelet"),
            }
        }
    }
}
