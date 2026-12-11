//! k8sattributes processor: enriches resources with Kubernetes pod metadata, equivalent to the
//! upstream OpenTelemetry `k8sattributesprocessor` for pod-derived attributes.

pub mod config;
pub mod pod;
pub mod store;

use config::{Config, IdSource, Resolved};
use futures::StreamExt;
use k8s_openapi::api::core::v1::Pod as ApiPod;
use kube::runtime::{watcher, WatchStreamExt};
use kube::Api;
use opentelemetry_proto::tonic::common::v1::{any_value::Value, AnyValue, KeyValue};
use otelcol_core::{Metrics, Processor};
use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use store::Store;
use tracing::{debug, info, warn};

pub struct K8sAttributes {
    cfg: Arc<Resolved>,
    store: Arc<RwLock<Store>>,
}

fn attr_str<'a>(attrs: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attrs.iter().find(|kv| kv.key == key).and_then(|kv| match kv.value.as_ref()?.value.as_ref()? {
        Value::StringValue(s) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    })
}

/// Mirrors upstream `setResourceAttribute`: set only if absent or empty.
fn set_attr(attrs: &mut Vec<KeyValue>, key: &str, val: &str) {
    match attrs.iter_mut().find(|kv| kv.key == key) {
        Some(kv) => {
            let empty = match kv.value.as_ref().and_then(|v| v.value.as_ref()) {
                None => true,
                Some(Value::StringValue(s)) => s.is_empty(),
                Some(_) => false,
            };
            if empty {
                kv.value = Some(AnyValue { value: Some(Value::StringValue(val.into())) });
            }
        }
        None => attrs.push(KeyValue {
            key: key.into(),
            value: Some(AnyValue { value: Some(Value::StringValue(val.into())) }),
            ..Default::default()
        }),
    }
}

enum PodId {
    Uid(String),
    Ip(String),
}

/// Returns the identifier for the first association whose sources all resolve
/// (upstream `extractPodID`); no fallback to later associations if the lookup misses.
fn extract_pod_id(attrs: &[KeyValue], cfg: &Resolved) -> Option<PodId> {
    if !cfg.has_associations {
        // Upstream default (no associations): pod IP attribute, then an IP-valued host.name.
        if let Some(ip) = attr_str(attrs, "k8s.pod.ip") {
            return Some(PodId::Ip(ip.into()));
        }
        return host_name_ip(attrs);
    }
    for a in &cfg.associations {
        let Some(src) = a.first() else { continue }; // connection source: no client info
        let id = match src {
            IdSource::PodUid => attr_str(attrs, "k8s.pod.uid").map(|v| PodId::Uid(v.into())),
            IdSource::PodIp => attr_str(attrs, "k8s.pod.ip").map(|v| PodId::Ip(v.into())),
            IdSource::HostNameIp => host_name_ip(attrs),
        };
        if id.is_some() {
            return id;
        }
    }
    None
}

fn host_name_ip(attrs: &[KeyValue]) -> Option<PodId> {
    let h = attr_str(attrs, "host.name")?;
    h.parse::<IpAddr>().ok().map(|_| PodId::Ip(h.into()))
}

/// Mirrors upstream `addContainerAttributes`.
fn add_container_attributes(attrs: &mut Vec<KeyValue>, pod: &pod::Pod) {
    let name = attr_str(attrs, "k8s.container.name").map(str::to_string);
    let id = attr_str(attrs, "container.id").map(str::to_string);
    let n_by_id = pod.containers.iter().filter(|c| c.id.is_some()).count();
    let c = if let Some(name) = name {
        match pod.containers.iter().find(|c| c.name == name) {
            Some(c) => c,
            None => return,
        }
    } else if let Some(id) = id {
        match pod.containers.iter().find(|c| c.id.as_deref() == Some(id.as_str())) {
            Some(c) => c,
            None => return,
        }
    } else if n_by_id == 1 {
        pod.containers.iter().find(|c| c.id.is_some()).unwrap()
    } else if pod.containers.len() == 1 {
        &pod.containers[0]
    } else {
        return;
    };
    set_attr(attrs, "k8s.container.name", &c.name);
    if let Some(v) = &c.image_name {
        set_attr(attrs, "container.image.name", v);
    }
    if let Some(v) = &c.image_tag {
        if !attrs.iter().any(|kv| kv.key == "container.image.tags") {
            use opentelemetry_proto::tonic::common::v1::ArrayValue;
            attrs.push(KeyValue {
                key: "container.image.tags".into(),
                value: Some(AnyValue {
                    value: Some(Value::ArrayValue(ArrayValue {
                        values: vec![AnyValue { value: Some(Value::StringValue(v.clone())) }],
                    })),
                }),
                ..Default::default()
            });
        }
    }
    if let Some(v) = &c.service_instance_id {
        set_attr(attrs, "service.instance.id", v);
    }
    // container.id: not overridden if already present.
    if attr_str(attrs, "container.id").is_none() {
        if let Some(id) = c.status_id.as_deref().filter(|s| !s.is_empty()) {
            set_attr(attrs, "container.id", id);
        }
    }
}

impl K8sAttributes {
    /// Builds the processor without a watcher (used by tests and by `start`).
    pub fn with_store(cfg: Resolved, store: Arc<RwLock<Store>>) -> Self {
        Self { cfg: Arc::new(cfg), store }
    }

    pub fn store(&self) -> Arc<RwLock<Store>> {
        self.store.clone()
    }

    /// Parses the config, starts the pod watcher and waits (bounded) for the initial sync.
    pub async fn start(value: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let raw: Config = match value {
            Some(v) => serde_yaml::from_value(v.clone())?,
            None => Config::default(),
        };
        let cfg = raw.resolve()?;
        let client = k8s_common::client().await?;
        let api: Api<ApiPod> = match &cfg.namespace {
            Some(ns) => Api::namespaced(client, ns),
            None => Api::all(client),
        };
        let mut wc = watcher::Config::default();
        if let Some(node) = &cfg.node {
            wc = wc.fields(&format!("spec.nodeName={node}"));
        }

        let store = Arc::new(RwLock::new(Store::default()));
        let cfg = Arc::new(cfg);
        let (synced_tx, synced_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(watch(api, wc, cfg.clone(), store.clone(), synced_tx));
        {
            let (store, grace) = (store.clone(), cfg.grace);
            tokio::spawn(async move {
                let mut t = tokio::time::interval(Duration::from_secs(5));
                loop {
                    t.tick().await;
                    store.write().unwrap().prune(grace, Instant::now());
                }
            });
        }
        match tokio::time::timeout(cfg.wait_timeout, synced_rx).await {
            Ok(_) => info!(pods = store.read().unwrap().len(), "k8sattributes pod cache synced"),
            Err(_) => warn!("timed out waiting for the initial pod sync; continuing without a complete cache"),
        }
        Ok(Self { cfg, store })
    }
}

async fn watch(api: Api<ApiPod>, wc: watcher::Config, cfg: Arc<Resolved>, store: Arc<RwLock<Store>>, synced: tokio::sync::oneshot::Sender<()>) {
    let mut synced = Some(synced);
    let mut seen: HashSet<String> = HashSet::new();
    let mut stream = std::pin::pin!(watcher(api, wc).default_backoff());
    while let Some(ev) = stream.next().await {
        match ev {
            Ok(watcher::Event::Init) => seen.clear(),
            Ok(watcher::Event::InitApply(p)) => {
                if let Some(uid) = p.metadata.uid.clone() {
                    seen.insert(uid);
                }
                apply(&store, &cfg, &p);
            }
            Ok(watcher::Event::InitDone) => {
                // Pods that disappeared while the watch was down are removed (with grace).
                let now = Instant::now();
                let mut s = store.write().unwrap();
                let gone: Vec<String> = s.uids().filter(|u| !seen.contains(*u)).cloned().collect();
                for uid in gone {
                    s.remove(&uid, now);
                }
                drop(s);
                seen.clear();
                if let Some(tx) = synced.take() {
                    let _ = tx.send(());
                }
            }
            Ok(watcher::Event::Apply(p)) => apply(&store, &cfg, &p),
            Ok(watcher::Event::Delete(p)) => {
                if let Some(uid) = &p.metadata.uid {
                    store.write().unwrap().remove(uid, Instant::now());
                }
            }
            Err(e) => warn!(error = %e, "pod watch error"),
        }
    }
}

fn apply(store: &RwLock<Store>, cfg: &Resolved, p: &ApiPod) {
    match pod::from_api(p, cfg) {
        Some(slim) if !slim.uid.is_empty() => store.write().unwrap().upsert(slim, Instant::now()),
        _ => {
            // Ignored pod: make sure a previously cached version is dropped.
            if let Some(uid) = &p.metadata.uid {
                store.write().unwrap().remove(uid, Instant::now());
            }
        }
    }
}

impl Processor for K8sAttributes {
    fn process(&mut self, mut data: Metrics) -> Metrics {
        let store = self.store.read().unwrap();
        for rm in &mut data {
            let Some(res) = rm.resource.as_mut() else { continue };
            let found = match extract_pod_id(&res.attributes, &self.cfg) {
                Some(PodId::Uid(u)) => store.get_uid(&u),
                Some(PodId::Ip(ip)) => store.get_ip(&ip),
                None => {
                    debug!("no pod identifier found");
                    None
                }
            };
            if let Some(pod) = found {
                for (k, v) in &pod.attrs {
                    set_attr(&mut res.attributes, k, v);
                }
                if !pod.containers.is_empty() {
                    add_container_attributes(&mut res.attributes, pod);
                }
            }
        }
        data
    }
}
