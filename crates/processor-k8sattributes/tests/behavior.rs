//! Behaviour tests ported from the cases covered by the upstream k8sattributesprocessor tests
//! (deployment/cronjob heuristics, association semantics, container fallback, exclusion).

use k8s_openapi::api::core::v1::Pod as ApiPod;
use opentelemetry_proto::tonic::common::v1::{any_value::Value, AnyValue, KeyValue};
use opentelemetry_proto::tonic::metrics::v1::ResourceMetrics;
use opentelemetry_proto::tonic::resource::v1::Resource;
use otelcol_core::Processor;
use processor_k8sattributes::{config::Config, pod, store::Store, K8sAttributes};
use serde_json::{json, Value as J};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

fn resolved(yaml: &str) -> processor_k8sattributes::config::Resolved {
    serde_yaml::from_str::<Config>(yaml).unwrap().resolve().unwrap()
}

fn api_pod(extra: J) -> ApiPod {
    let mut base = json!({
        "metadata": {"name": "web-7d9c5b6f8d-abcde", "namespace": "shop", "uid": "uid-1",
                     "creationTimestamp": "2024-05-01T10:00:00Z",
                     "labels": {"pod-template-hash": "7d9c5b6f8d"},
                     "ownerReferences": [{"apiVersion": "apps/v1", "kind": "ReplicaSet", "name": "web-7d9c5b6f8d", "uid": "rs-1"}]},
        "spec": {"nodeName": "node-a", "containers": [
            {"name": "app", "image": "registry.k8s.io/app:1.2"}, {"name": "sidecar", "image": "envoy"}]},
        "status": {"podIP": "10.0.0.7", "containerStatuses": [
            {"name": "app", "containerID": "containerd://aaa", "image": "", "imageID": "", "ready": true, "restartCount": 0},
            {"name": "sidecar", "containerID": "containerd://bbb", "image": "", "imageID": "", "ready": true, "restartCount": 0}]}
    });
    merge(&mut base, extra);
    serde_json::from_value(base).unwrap()
}

fn merge(a: &mut J, b: J) {
    if let (J::Object(a), J::Object(b)) = (a, b) {
        for (k, v) in b {
            match a.get_mut(&k) {
                Some(av) if av.is_object() && v.is_object() => merge(av, v),
                _ => {
                    a.insert(k, v);
                }
            }
        }
    }
}

fn attrs_of(p: &pod::Pod) -> std::collections::BTreeMap<String, String> {
    p.attrs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

fn kv(k: &str, v: &str) -> KeyValue {
    KeyValue { key: k.into(), value: Some(AnyValue { value: Some(Value::StringValue(v.into())) }), ..Default::default() }
}

fn rm(attrs: Vec<KeyValue>) -> Vec<ResourceMetrics> {
    vec![ResourceMetrics { resource: Some(Resource { attributes: attrs, ..Default::default() }), ..Default::default() }]
}

fn out_attrs(m: &[ResourceMetrics]) -> std::collections::BTreeMap<String, String> {
    m[0].resource.as_ref().unwrap().attributes.iter().map(|kv| match kv.value.as_ref().unwrap().value.as_ref().unwrap() {
        Value::StringValue(s) => (kv.key.clone(), s.clone()),
        Value::ArrayValue(a) => (kv.key.clone(), format!("[{}]", a.values.iter().map(|v| match v.value.as_ref().unwrap() { Value::StringValue(s) => s.clone(), o => format!("{o:?}") }).collect::<Vec<_>>().join(","))),
        o => (kv.key.clone(), format!("{o:?}")),
    }).collect()
}

fn processor(yaml: &str, pods: Vec<ApiPod>) -> K8sAttributes {
    let cfg = resolved(yaml);
    let mut store = Store::default();
    for p in &pods {
        store.upsert(pod::from_api(p, &cfg).expect("pod ignored"), Instant::now());
    }
    K8sAttributes::with_store(cfg, Arc::new(RwLock::new(store)))
}

const UID_ASSOC: &str = "pod_association: [{sources: [{from: resource_attribute, name: k8s.pod.uid}]}]\n";

#[test]
fn default_extraction_set() {
    let cfg = resolved("{}");
    let p = pod::from_api(&api_pod(json!({})), &cfg).unwrap();
    let a = attrs_of(&p);
    assert_eq!(a["k8s.pod.name"], "web-7d9c5b6f8d-abcde");
    assert_eq!(a["k8s.namespace.name"], "shop");
    assert_eq!(a["k8s.pod.uid"], "uid-1");
    assert_eq!(a["k8s.pod.start_time"], "2024-05-01T10:00:00Z");
    assert_eq!(a["k8s.deployment.name"], "web");
    assert_eq!(a["k8s.node.name"], "node-a");
    assert_eq!(a.len(), 6, "{a:?}"); // nothing beyond the upstream defaults
}

#[test]
fn deployment_name_heuristics() {
    assert_eq!(pod::deployment_from_replicaset("web-7d9c5b6f8d", Some("7d9c5b6f8d")).as_deref(), Some("web"));
    assert_eq!(pod::deployment_from_replicaset("web-7d9c5b6f8d", None), None);
    assert_eq!(pod::deployment_from_replicaset("web-7d9c5b6f8d", Some("")), None);
    assert_eq!(pod::deployment_from_replicaset("web-xyz", Some("7d9c5b6f8d")), None);
    assert_eq!(pod::deployment_from_replicaset("", Some("h")), None);
}

#[test]
fn cronjob_heuristics() {
    let created = 29_000_000i64 * 60 + 30;
    assert_eq!(pod::cronjob_from_job("hello-29000000", Some(created)).as_deref(), Some("hello"));
    assert_eq!(pod::cronjob_from_job("hello-world-29000000", Some(created)).as_deref(), Some("hello-world"));
    assert_eq!(pod::cronjob_from_job("hello-29000000", Some(created + 3 * 24 * 3600)), None); // skewed > 1 day
    assert_eq!(pod::cronjob_from_job("hello-2900000", Some(created)), None); // not 8 digits
    assert_eq!(pod::cronjob_from_job("plainjob", Some(created)), None);
}

#[test]
fn image_parsing() {
    let p = |s| pod::parse_image(s);
    assert_eq!(p("nginx"), Some(("nginx".into(), "latest".into())));
    assert_eq!(p("nginx:1.25"), Some(("nginx".into(), "1.25".into())));
    assert_eq!(p("registry.k8s.io/pause:3.9"), Some(("registry.k8s.io/pause".into(), "3.9".into())));
    assert_eq!(p("localhost:5000/app:v1"), Some(("localhost:5000/app".into(), "v1".into())));
    assert_eq!(p("localhost:5000/app"), Some(("localhost:5000/app".into(), "latest".into())));
    assert_eq!(p("nginx@sha256:abc"), Some(("nginx".into(), "latest".into())));
    assert_eq!(p(""), None);
}

#[test]
fn owner_kinds_and_service_name_precedence() {
    let cfg = resolved("extract: {metadata: [k8s.daemonset.name, k8s.daemonset.uid, k8s.statefulset.name, k8s.job.name, k8s.cronjob.name, service.name, k8s.replicaset.name, k8s.replicaset.uid]}");
    let own = |kind: &str, name: &str| json!({"metadata": {"ownerReferences": [{"apiVersion": "v1", "kind": kind, "name": name, "uid": "o-1"}], "labels": {}}});

    let a = attrs_of(&pod::from_api(&api_pod(own("DaemonSet", "agent")), &cfg).unwrap());
    assert_eq!((a["k8s.daemonset.name"].as_str(), a["k8s.daemonset.uid"].as_str(), a["service.name"].as_str()), ("agent", "o-1", "agent"));
    let a = attrs_of(&pod::from_api(&api_pod(own("StatefulSet", "db")), &cfg).unwrap());
    assert_eq!((a["k8s.statefulset.name"].as_str(), a["service.name"].as_str()), ("db", "db"));
    let a = attrs_of(&pod::from_api(&api_pod(own("Job", "batch-1")), &cfg).unwrap());
    assert_eq!((a["k8s.job.name"].as_str(), a["service.name"].as_str()), ("batch-1", "batch-1"));
    assert!(!a.contains_key("k8s.cronjob.name"));
    // deployment name wins over the replicaset name for service.name
    let a = attrs_of(&pod::from_api(&api_pod(json!({})), &cfg).unwrap());
    assert_eq!((a["k8s.replicaset.name"].as_str(), a["service.name"].as_str()), ("web-7d9c5b6f8d", "web"));
    // app.kubernetes.io/instance beats app.kubernetes.io/name beats owner
    let lbl = json!({"metadata": {"labels": {"pod-template-hash": "7d9c5b6f8d", "app.kubernetes.io/name": "n", "app.kubernetes.io/instance": "i"}}});
    assert_eq!(attrs_of(&pod::from_api(&api_pod(lbl), &cfg).unwrap())["service.name"], "i");
    // a CronJob-created pod
    let cj = json!({"metadata": {"creationTimestamp": "2024-05-01T10:00:00Z",
        "ownerReferences": [{"apiVersion": "batch/v1", "kind": "Job", "name": format!("hello-{}", 1_714_557_600i64 / 60), "uid": "j"}]}});
    let a = attrs_of(&pod::from_api(&api_pod(cj), &cfg).unwrap());
    assert_eq!((a["k8s.cronjob.name"].as_str(), a["service.name"].as_str()), ("hello", "hello"));
}

#[test]
fn excluded_and_ignored_pods() {
    let cfg = resolved("{}");
    assert!(pod::from_api(&api_pod(json!({"metadata": {"name": "jaeger-agent-x1"}})), &cfg).is_none());
    assert!(pod::from_api(&api_pod(json!({"metadata": {"name": "jaeger-collector"}})), &cfg).is_none());
    let ann = json!({"metadata": {"annotations": {"opentelemetry.io/k8s-processor/ignore": "True"}}});
    assert!(pod::from_api(&api_pod(ann), &cfg).is_none());
    // explicit exclude list replaces the defaults
    let cfg = resolved("exclude: {pods: [{name: ^web-}]}");
    assert!(pod::from_api(&api_pod(json!({})), &cfg).is_none());
    assert!(pod::from_api(&api_pod(json!({"metadata": {"name": "jaeger-agent"}})), &cfg).is_some());
}

#[test]
fn enriches_by_pod_uid_without_overriding_existing() {
    let mut p = processor(UID_ASSOC, vec![api_pod(json!({}))]);
    let out = p.process(rm(vec![kv("k8s.pod.uid", "uid-1"), kv("k8s.node.name", "keep-me"), kv("k8s.namespace.name", "")]));
    let a = out_attrs(&out);
    assert_eq!(a["k8s.namespace.name"], "shop"); // empty value is filled
    assert_eq!(a["k8s.node.name"], "keep-me"); // existing value is not overridden
    assert_eq!(a["k8s.deployment.name"], "web");
    assert_eq!(a["k8s.pod.name"], "web-7d9c5b6f8d-abcde");
}

#[test]
fn unknown_pod_or_missing_identifier_is_untouched() {
    let mut p = processor(UID_ASSOC, vec![api_pod(json!({}))]);
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "nope")]))).len(), 1);
    assert_eq!(out_attrs(&p.process(rm(vec![kv("service.name", "x")]))).len(), 1);
}

#[test]
fn no_associations_means_ip_only_like_upstream() {
    // Upstream, with no pod_association configured, does NOT resolve by k8s.pod.uid.
    let mut p = processor("{}", vec![api_pod(json!({}))]);
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1")]))).len(), 1);
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.ip", "10.0.0.7")])))["k8s.pod.name"], "web-7d9c5b6f8d-abcde");
    assert_eq!(out_attrs(&p.process(rm(vec![kv("host.name", "10.0.0.7")])))["k8s.pod.name"], "web-7d9c5b6f8d-abcde");
    assert_eq!(out_attrs(&p.process(rm(vec![kv("host.name", "not-an-ip")]))).len(), 1);
}

#[test]
fn first_resolvable_association_wins_without_fallback() {
    let yaml = "pod_association:\n  - sources: [{from: resource_attribute, name: k8s.pod.ip}]\n  - sources: [{from: resource_attribute, name: k8s.pod.uid}]\n  - sources: [{from: connection}]\n";
    let mut p = processor(yaml, vec![api_pod(json!({}))]);
    // ip resolves to an identifier (that misses) -> uid association is NOT tried
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.ip", "9.9.9.9"), kv("k8s.pod.uid", "uid-1")]))).len(), 2);
    // ip missing -> falls to the uid association
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1")])))["k8s.namespace.name"], "shop");
}

#[test]
fn host_network_pods_are_not_ip_indexed() {
    let mut p = processor("pod_association: [{sources: [{from: resource_attribute, name: k8s.pod.ip}]}]", vec![api_pod(json!({"spec": {"hostNetwork": true}}))]);
    assert_eq!(out_attrs(&p.process(rm(vec![kv("k8s.pod.ip", "10.0.0.7")]))).len(), 1);
}

#[test]
fn container_attributes() {
    let yaml = format!("{UID_ASSOC}extract: {{metadata: [k8s.pod.name, k8s.container.name, container.id, container.image.name, container.image.tags, service.instance.id]}}");
    let mut p = processor(&yaml, vec![api_pod(json!({}))]);
    // by container name
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1"), kv("k8s.container.name", "app")])));
    assert_eq!((a["container.image.name"].as_str(), a["container.image.tags"].as_str()), ("registry.k8s.io/app", "[1.2]"));
    assert!(!a.contains_key("container.image.tag"));
    assert_eq!((a["container.id"].as_str(), a["service.instance.id"].as_str()), ("aaa", "shop.web-7d9c5b6f8d-abcde.app"));
    // image without tag defaults to latest
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1"), kv("k8s.container.name", "sidecar")])));
    assert_eq!((a["container.image.name"].as_str(), a["container.image.tags"].as_str()), ("envoy", "[latest]"));
    // by container id
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1"), kv("container.id", "bbb")])));
    assert_eq!(a["k8s.container.name"], "sidecar");
    // unknown container name -> no container attrs
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1"), kv("k8s.container.name", "ghost")])));
    assert!(!a.contains_key("container.image.name") && !a.contains_key("container.id"));
    // two containers and no hint (pod-level metrics) -> no container attrs
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1")])));
    assert!(!a.contains_key("container.image.name") && !a.contains_key("k8s.container.name"));
}

#[test]
fn single_container_pod_falls_back_to_that_container() {
    let one = json!({"spec": {"containers": [{"name": "only", "image": "nginx:1.25"}]},
                     "status": {"containerStatuses": [{"name": "only", "containerID": "containerd://zzz", "image": "", "imageID": "", "ready": true, "restartCount": 0}]}});
    let mut pod = api_pod(json!({}));
    pod.spec.as_mut().unwrap().containers = serde_json::from_value(one["spec"]["containers"].clone()).unwrap();
    pod.status.as_mut().unwrap().container_statuses = serde_json::from_value(one["status"]["containerStatuses"].clone()).unwrap();
    let mut p = processor(&format!("{UID_ASSOC}extract: {{metadata: [k8s.container.name, container.image.name, container.image.tags]}}"), vec![pod]);
    let a = out_attrs(&p.process(rm(vec![kv("k8s.pod.uid", "uid-1")])));
    assert_eq!((a["k8s.container.name"].as_str(), a["container.image.name"].as_str(), a["container.image.tags"].as_str()), ("only", "nginx", "[1.25]"));
}

#[test]
fn deleted_pods_resolve_during_grace_period() {
    let cfg = resolved("{}");
    let mut s = Store::default();
    let t0 = Instant::now();
    s.upsert(pod::from_api(&api_pod(json!({})), &cfg).unwrap(), t0);
    s.remove("uid-1", t0);
    s.prune(Duration::from_secs(120), t0 + Duration::from_secs(60));
    assert!(s.get_uid("uid-1").is_some() && s.get_ip("10.0.0.7").is_some(), "still resolvable inside the grace period");
    s.prune(Duration::from_secs(120), t0 + Duration::from_secs(121));
    assert!(s.get_uid("uid-1").is_none() && s.get_ip("10.0.0.7").is_none());
}

#[test]
fn replaced_pod_survives_pruning_of_stale_version() {
    let cfg = resolved("{}");
    let mut s = Store::default();
    let t0 = Instant::now();
    s.upsert(pod::from_api(&api_pod(json!({})), &cfg).unwrap(), t0);
    s.remove("uid-1", t0); // delete queued ...
    s.upsert(pod::from_api(&api_pod(json!({})), &cfg).unwrap(), t0 + Duration::from_secs(10)); // ... then the pod is re-applied
    s.prune(Duration::from_secs(120), t0 + Duration::from_secs(200));
    assert!(s.get_uid("uid-1").is_some() && s.get_ip("10.0.0.7").is_some());
}

#[test]
fn ip_change_keeps_old_ip_only_during_grace() {
    let cfg = resolved("{}");
    let mut s = Store::default();
    let t0 = Instant::now();
    s.upsert(pod::from_api(&api_pod(json!({})), &cfg).unwrap(), t0);
    s.upsert(pod::from_api(&api_pod(json!({"status": {"podIP": "10.0.0.8"}})), &cfg).unwrap(), t0 + Duration::from_secs(5));
    assert!(s.get_ip("10.0.0.7").is_some() && s.get_ip("10.0.0.8").is_some());
    s.prune(Duration::from_secs(120), t0 + Duration::from_secs(200));
    assert!(s.get_ip("10.0.0.7").is_none() && s.get_ip("10.0.0.8").is_some());
}

#[test]
fn unsupported_config_is_rejected() {
    let bad = |y: &str| serde_yaml::from_str::<Config>(y).map(|c| c.resolve().is_err()).unwrap_or(true);
    assert!(bad("passthrough: true"));
    assert!(bad("extract: {metadata: [k8s.deployment.uid]}"));
    assert!(bad("extract: {metadata: [k8s.cluster.uid]}"));
    assert!(bad("extract: {labels: [{tag_name: a, key: b, from: pod}]}"));
    assert!(bad("extract: {otel_annotations: true}"));
    assert!(bad("filter: {labels: [{key: a, value: b}]}"));
    assert!(bad("pod_association: [{sources: [{from: resource_attribute, name: k8s.pod.ip}, {from: resource_attribute, name: container.id}]}]"));
    assert!(bad("pod_association: [{sources: [{from: resource_attribute, name: k8s.pod.name}]}]"));
    assert!(bad("no_such_option: 1"));
    // valid, including gated field that upstream ignores by default
    assert!(!bad("extract: {metadata: [k8s.pod.name, container.image.tags]}"));
}
