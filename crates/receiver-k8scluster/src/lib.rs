//! k8s_cluster receiver: watches cluster objects and emits the same default metrics as the
//! upstream OpenTelemetry `k8sclusterreceiver` on every collection interval.

pub mod config;
pub mod defs;
pub mod metrics;
pub mod slim;

use anyhow::Context;
use async_trait::async_trait;
use config::{Config, Resolved};
use futures::StreamExt;
use k8s_openapi::api::apps::v1::{DaemonSet, Deployment, ReplicaSet, StatefulSet};
use k8s_openapi::api::autoscaling::v2::HorizontalPodAutoscaler;
use k8s_openapi::api::batch::v1::{CronJob, Job};
use k8s_openapi::api::core::v1::{Namespace, Node, Pod, ReplicationController, ResourceQuota};
use k8s_openapi::NamespaceResourceScope;
use kube::runtime::{watcher, WatchStreamExt};
use kube::{Api, Resource, ResourceExt};
use otelcol_core::{Metrics, Receiver};
use serde::de::DeserializeOwned;
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

pub type Map<S> = Arc<Mutex<HashMap<String, S>>>;

/// The slim caches, one map per watched kind keyed by object UID.
#[derive(Default, Clone)]
pub struct Stores {
    pub pods: Map<slim::Pod>,
    pub nodes: Map<slim::Node>,
    pub namespaces: Map<slim::Namespace>,
    pub replication_controllers: Map<slim::Replicated>,
    pub quotas: Map<slim::Quota>,
    pub deployments: Map<slim::Deployment>,
    pub replicasets: Map<slim::Replicated>,
    pub daemonsets: Map<slim::DaemonSet>,
    pub statefulsets: Map<slim::StatefulSet>,
    pub jobs: Map<slim::Job>,
    pub cronjobs: Map<slim::CronJob>,
    pub hpas: Map<slim::Hpa>,
}

pub struct K8sCluster {
    cfg: Resolved,
}

impl K8sCluster {
    pub fn from_value(v: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let raw: Config = match v {
            Some(v) => serde_yaml::from_value(v.clone()).context("k8s_cluster config")?,
            None => Config::default(),
        };
        Ok(Self { cfg: raw.resolve()? })
    }
}

type Conv<K, S> = Arc<dyn Fn(&K) -> Option<S> + Send + Sync>;

/// Watches one API, keeping `map` in sync. Objects are converted to their slim form on arrival.
fn spawn_watch<K, S>(api: Api<K>, map: Map<S>, conv: Conv<K, S>, synced: oneshot::Sender<()>)
where
    K: Resource<DynamicType = ()> + Clone + DeserializeOwned + Debug + Send + 'static,
    S: Send + 'static,
{
    tokio::spawn(async move {
        let mut synced = Some(synced);
        // UIDs inserted by *this* watcher (several watchers may feed one map: namespaces filter).
        let mut owned: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut stream = std::pin::pin!(watcher(api, watcher::Config::default()).default_backoff());
        while let Some(ev) = stream.next().await {
            match ev {
                Ok(watcher::Event::Init) => seen.clear(),
                Ok(watcher::Event::InitApply(o)) | Ok(watcher::Event::Apply(o)) => {
                    let Some(uid) = o.uid() else { continue };
                    seen.insert(uid.clone());
                    match conv(&o) {
                        Some(s) => {
                            owned.insert(uid.clone());
                            map.lock().unwrap().insert(uid, s);
                        }
                        None => {
                            owned.remove(&uid);
                            map.lock().unwrap().remove(&uid);
                        }
                    }
                }
                Ok(watcher::Event::Delete(o)) => {
                    if let Some(uid) = o.uid() {
                        owned.remove(&uid);
                        map.lock().unwrap().remove(&uid);
                    }
                }
                Ok(watcher::Event::InitDone) => {
                    // Objects deleted while the watch was down.
                    let gone: Vec<String> = owned.iter().filter(|u| !seen.contains(*u)).cloned().collect();
                    if !gone.is_empty() {
                        let mut m = map.lock().unwrap();
                        for u in gone {
                            m.remove(&u);
                            owned.remove(&u);
                        }
                    }
                    seen.clear();
                    if let Some(tx) = synced.take() {
                        let _ = tx.send(());
                    }
                }
                Err(e) => warn!(error = %e, kind = %K::kind(&()), "watch error"),
            }
        }
    });
}

fn namespaced_apis<K>(client: &kube::Client, namespaces: &[String]) -> Vec<Api<K>>
where
    K: Resource<Scope = NamespaceResourceScope, DynamicType = ()>,
{
    if namespaces.is_empty() {
        vec![Api::all(client.clone())]
    } else {
        namespaces.iter().map(|ns| Api::namespaced(client.clone(), ns)).collect()
    }
}

fn start_watchers(client: &kube::Client, cfg: &Resolved, stores: &Stores) -> Vec<oneshot::Receiver<()>> {
    let mut waits = Vec::new();
    macro_rules! watch_ns {
        ($ty:ty, $map:expr, $conv:expr) => {
            for api in namespaced_apis::<$ty>(client, &cfg.namespaces) {
                let (tx, rx) = oneshot::channel();
                waits.push(rx);
                spawn_watch(api, $map.clone(), Arc::new($conv), tx);
            }
        };
    }
    watch_ns!(Pod, stores.pods, slim::pod);
    watch_ns!(ReplicationController, stores.replication_controllers, slim::replication_controller);
    watch_ns!(ResourceQuota, stores.quotas, slim::quota);
    watch_ns!(Deployment, stores.deployments, slim::deployment);
    watch_ns!(ReplicaSet, stores.replicasets, slim::replicaset);
    watch_ns!(DaemonSet, stores.daemonsets, slim::daemonset);
    watch_ns!(StatefulSet, stores.statefulsets, slim::statefulset);
    watch_ns!(Job, stores.jobs, slim::job);
    watch_ns!(CronJob, stores.cronjobs, slim::cronjob);
    watch_ns!(HorizontalPodAutoscaler, stores.hpas, slim::hpa);

    // Cluster-scoped kinds are unavailable when restricted to namespaces (as upstream).
    if cfg.namespaces.is_empty() {
        let (tx, rx) = oneshot::channel();
        waits.push(rx);
        let alloc = cfg.allocatable.clone();
        spawn_watch(Api::<Node>::all(client.clone()), stores.nodes.clone(), Arc::new(move |n: &Node| slim::node(n, &alloc)), tx);
        let (tx, rx) = oneshot::channel();
        waits.push(rx);
        spawn_watch(Api::<Namespace>::all(client.clone()), stores.namespaces.clone(), Arc::new(slim::namespace), tx);
    } else {
        warn!("namespaces is set: nodes and namespaces are not observed");
    }
    waits
}

fn now_nanos() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

#[async_trait]
impl Receiver for K8sCluster {
    async fn run(self: Box<Self>, out: mpsc::Sender<Metrics>, shutdown: CancellationToken) -> anyhow::Result<()> {
        let cfg = self.cfg;
        let client = k8s_common::client().await?;
        let stores = Stores::default();
        let waits = start_watchers(&client, &cfg, &stores);
        match tokio::time::timeout(Duration::from_secs(60), futures::future::join_all(waits)).await {
            Ok(_) => info!(pods = stores.pods.lock().unwrap().len(), "k8s_cluster caches synced"),
            Err(_) => warn!("timed out waiting for the initial sync; continuing with partial caches"),
        }

        let mut ticker = tokio::time::interval(cfg.interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                _ = ticker.tick() => {}
            }
            let opts = metrics::Opts {
                now_nanos: now_nanos(),
                version: env!("CARGO_PKG_VERSION"),
                disabled_metrics: &cfg.disabled_metrics,
                disabled_attrs: &cfg.disabled_attrs,
                conditions: &cfg.conditions,
                allocatable: &cfg.allocatable,
            };
            let m = metrics::build(&stores, &opts);
            if out.send(m).await.is_err() {
                return Ok(());
            }
        }
    }
}
