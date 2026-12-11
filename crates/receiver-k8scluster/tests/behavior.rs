//! Value-level behaviour for kinds without an upstream golden file, derived from the upstream
//! `RecordMetrics` implementations.

mod common;
use common::*;
use opentelemetry_proto::tonic::common::v1::any_value::Value as AV;
use opentelemetry_proto::tonic::metrics::v1::{metric::Data, number_data_point::Value as NV, ResourceMetrics};
use receiver_k8scluster::{config::Config, Stores};
use serde_json::json;
use std::collections::BTreeMap;

fn attrs(rm: &ResourceMetrics) -> BTreeMap<String, String> {
    rm.resource.as_ref().unwrap().attributes.iter().map(|kv| match kv.value.as_ref().unwrap().value.as_ref().unwrap() {
        AV::StringValue(s) => (kv.key.clone(), s.clone()),
        o => (kv.key.clone(), format!("{o:?}")),
    }).collect()
}

/// metric name -> list of "attr=val,...:value" data points.
fn points(rm: &ResourceMetrics) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for m in &rm.scope_metrics[0].metrics {
        let dps = match m.data.as_ref().unwrap() {
            Data::Gauge(g) => &g.data_points,
            Data::Sum(s) => &s.data_points,
            _ => panic!(),
        };
        let v: Vec<String> = dps
            .iter()
            .map(|dp| {
                let a: Vec<String> = dp.attributes.iter().map(|kv| format!("{}={}", kv.key, match kv.value.as_ref().unwrap().value.as_ref().unwrap() { AV::StringValue(s) => s.clone(), _ => String::new() })).collect();
                let val = match dp.value.as_ref().unwrap() { NV::AsInt(i) => i.to_string(), NV::AsDouble(d) => format!("{d}") };
                format!("{}:{val}", a.join(","))
            })
            .collect();
        out.insert(m.name.clone(), v);
    }
    out
}

fn find<'a>(rms: &'a [ResourceMetrics], key: &str, val: &str) -> &'a ResourceMetrics {
    rms.iter().find(|r| attrs(r).get(key).is_some_and(|v| v == val)).unwrap_or_else(|| panic!("no resource with {key}={val}"))
}

fn one(p: &BTreeMap<String, Vec<String>>, name: &str) -> String {
    let v = &p[name];
    assert_eq!(v.len(), 1, "{name}: {v:?}");
    v[0].trim_start_matches(':').to_string()
}

#[test]
fn pod_phase_mapping() {
    let s = Stores::default();
    for (i, ph) in ["Pending", "Running", "Succeeded", "Failed", "Unknown", "", "Bogus"].iter().enumerate() {
        let mut status = json!({});
        if !ph.is_empty() {
            status["phase"] = json!(ph);
        }
        add_pod(&s, json!({"metadata": meta("pod", &i.to_string(), Some("ns")), "spec": {"containers": []}, "status": status}));
    }
    let rms = run(&s, &Cfg::default());
    let got: Vec<String> = (0..7).map(|i| one(&points(find(&rms, "k8s.pod.name", &format!("test-pod-{i}"))), "k8s.pod.phase")).collect();
    assert_eq!(got, ["1", "2", "3", "4", "5", "5", "5"]);
}

#[test]
fn container_resources_and_status() {
    let s = Stores::default();
    add_pod(&s, json!({
        "metadata": meta("pod", "1", Some("ns")),
        "spec": {"nodeName": "n1", "containers": [
            {"name": "full", "image": "reg.io/app:1.2", "resources": {
                "requests": {"cpu": "250m", "memory": "128Mi", "ephemeral-storage": "1Gi", "storage": "2Gi", "hugepages-2Mi": "4Mi"},
                "limits": {"cpu": "1", "memory": "1G", "ephemeral-storage": "2Gi"}}},
            {"name": "pending", "image": "nginx"}]},
        "status": {"phase": "Pending", "containerStatuses": [{"name": "full", "ready": false, "restartCount": 7, "image": "", "imageID": "", "containerID": "cri-o://abc", "state": {}}]}
    }));
    let rms = run(&s, &Cfg::default());
    let full = find(&rms, "k8s.container.name", "full");
    let a = attrs(full);
    assert_eq!((a["container.id"].as_str(), a["container.image.name"].as_str(), a["container.image.tag"].as_str()), ("abc", "reg.io/app", "1.2"));
    assert_eq!(a["k8s.node.name"], "n1");
    let p = points(full);
    assert_eq!(one(&p, "k8s.container.cpu_request"), "0.25");
    assert_eq!(one(&p, "k8s.container.cpu_limit"), "1");
    assert_eq!(one(&p, "k8s.container.memory_request"), "134217728");
    assert_eq!(one(&p, "k8s.container.memory_limit"), "1000000000");
    assert_eq!(one(&p, "k8s.container.ephemeralstorage_request"), "1073741824");
    assert_eq!(one(&p, "k8s.container.ephemeralstorage_limit"), "2147483648");
    assert_eq!(one(&p, "k8s.container.storage_request"), "2147483648");
    assert_eq!(one(&p, "k8s.container.restarts"), "7");
    assert_eq!(one(&p, "k8s.container.ready"), "0");
    assert!(!p.keys().any(|k| k.contains("hugepages")), "unsupported resources are ignored");

    // A container without a status: no restarts/ready metrics, empty container.id, no image attributes.
    // It has no metrics at all (no requests/limits) so it produces no resource.
    assert!(rms.iter().all(|r| attrs(r).get("k8s.container.name").map(String::as_str) != Some("pending")));
    s.pods.lock().unwrap().clear();
    add_pod(&s, json!({"metadata": meta("pod", "2", Some("ns")), "spec": {"containers": [{"name": "nostatus", "image": "nginx", "resources": {"requests": {"cpu": "1"}}}]}, "status": {}}));
    let rms = run(&s, &Cfg::default());
    let c = find(&rms, "k8s.container.name", "nostatus");
    let a = attrs(c);
    assert_eq!(a["container.id"], "");
    assert!(!a.contains_key("container.image.name") && !a.contains_key("container.image.tag"));
    let p = points(c);
    assert!(p.contains_key("k8s.container.cpu_request") && !p.contains_key("k8s.container.restarts") && !p.contains_key("k8s.container.ready"));
    let refs = &c.resource.as_ref().unwrap().entity_refs[0];
    assert_eq!(refs.id_keys, ["container.id"]);
    assert_eq!(refs.description_keys, ["k8s.container.name"]); // image keys absent -> not listed
}

#[test]
fn workload_metrics() {
    let s = Stores::default();
    add_deployment(&s, json!({"metadata": meta("deployment", "1", Some("ns")), "spec": {"replicas": 10, "selector": {}, "template": {}}, "status": {"availableReplicas": 7}}));
    add_statefulset(&s, json!({"metadata": meta("statefulset", "1", Some("ns")), "spec": {"replicas": 5, "selector": {}, "serviceName": "x", "template": {}},
        "status": {"readyReplicas": 4, "currentReplicas": 3, "updatedReplicas": 2, "replicas": 5}}));
    add_statefulset(&s, json!({"metadata": meta("statefulset", "2", Some("ns")), "spec": {"selector": {}, "serviceName": "x", "template": {}}})); // no replicas: skipped
    add_job(&s, json!({"metadata": meta("job", "1", Some("ns")), "spec": {"completions": 6, "parallelism": 2, "template": {}}, "status": {"active": 1, "failed": 2, "succeeded": 3}}));
    add_job(&s, json!({"metadata": meta("job", "2", Some("ns")), "spec": {"template": {}}, "status": {"active": 1}}));
    add_cronjob(&s, json!({"metadata": meta("cronjob", "1", Some("ns")), "spec": {"schedule": "* * * * *", "jobTemplate": {"spec": {"template": {}}}},
        "status": {"active": [{"name": "a"}, {"name": "b"}]}}));
    add_hpa(&s, json!({"metadata": meta("hpa", "1", Some("ns")), "spec": {"maxReplicas": 9, "scaleTargetRef": {"kind": "Deployment", "name": "d"}},
        "status": {"currentReplicas": 3, "desiredReplicas": 4}}));
    add_replicaset(&s, json!({"metadata": meta("replicaset", "2", Some("ns")), "spec": {"selector": {}}})); // no replicas: skipped
    add_rc(&s, json!({"metadata": meta("replicationcontroller", "2", Some("ns")), "spec": {}})); // skipped
    let rms = run(&s, &Cfg::default());

    let d = points(find(&rms, "k8s.deployment.name", "test-deployment-1"));
    assert_eq!((one(&d, "k8s.deployment.desired").as_str(), one(&d, "k8s.deployment.available").as_str()), ("10", "7"));

    let st = points(find(&rms, "k8s.statefulset.name", "test-statefulset-1"));
    assert_eq!(
        ["desired", "ready", "current", "updated"].map(|k| one(&st, &format!("k8s.statefulset.{k}_pods"))),
        ["5", "4", "3", "2"]
    );
    assert!(!st.contains_key("k8s.statefulset.pod.available"), "non-default metric stays off");
    assert!(rms.iter().all(|r| attrs(r).get("k8s.statefulset.name").map(String::as_str) != Some("test-statefulset-2")));

    let j1 = points(find(&rms, "k8s.job.name", "test-job-1"));
    assert_eq!(
        ["active_pods", "failed_pods", "successful_pods", "desired_successful_pods", "max_parallel_pods"].map(|k| one(&j1, &format!("k8s.job.{k}"))),
        ["1", "2", "3", "6", "2"]
    );
    let j2 = points(find(&rms, "k8s.job.name", "test-job-2"));
    assert!(!j2.contains_key("k8s.job.desired_successful_pods") && !j2.contains_key("k8s.job.max_parallel_pods"));

    assert_eq!(one(&points(find(&rms, "k8s.cronjob.name", "test-cronjob-1")), "k8s.cronjob.active_jobs"), "2");

    let h = points(find(&rms, "k8s.hpa.name", "test-hpa-1"));
    assert_eq!(
        ["max", "min", "current", "desired"].map(|k| one(&h, &format!("k8s.hpa.{k}_replicas"))),
        ["9", "1", "3", "4"] // min defaults to 1
    );
    assert!(rms.iter().all(|r| attrs(r).get("k8s.replicaset.name").map(String::as_str) != Some("test-replicaset-2")));
    assert!(rms.iter().all(|r| attrs(r).get("k8s.replicationcontroller.name").map(String::as_str) != Some("test-replicationcontroller-2")));
}

#[test]
fn resource_quota_metrics() {
    let s = Stores::default();
    add_quota(&s, json!({"metadata": meta("resourcequota", "1", Some("ns")),
        "status": {"hard": {"requests.cpu": "2", "limits.memory": "1Gi", "pods": "10"}, "used": {"requests.cpu": "500m", "pods": "3"}}}));
    let rms = run(&s, &Cfg::default());
    let p = points(find(&rms, "k8s.resourcequota.name", "test-resourcequota-1"));
    let mut hard = p["k8s.resource_quota.hard_limit"].clone();
    hard.sort();
    assert_eq!(hard, ["resource=limits.memory:1073741824", "resource=pods:10", "resource=requests.cpu:2000"]); // *.cpu => MilliValue
    let mut used = p["k8s.resource_quota.used"].clone();
    used.sort();
    assert_eq!(used, ["resource=pods:3", "resource=requests.cpu:500"]);
}

#[test]
fn node_conditions_and_allocatable() {
    let s = Stores::default();
    add_node(&s, json!({"metadata": meta("node", "1", None),
        "status": {"conditions": [{"type": "Ready", "status": "True"}, {"type": "MemoryPressure", "status": "False"}, {"type": "PIDPressure", "status": "Unknown"}],
                   "allocatable": {"cpu": "3500m", "memory": "8Gi", "pods": "110", "ephemeral-storage": "100Gi", "example.com/gpu": "2"}}}),
        &["cpu".into(), "memory".into(), "pods".into(), "ephemeral-storage".into(), "example.com/gpu".into(), "missing".into()]);
    let cfg = Cfg {
        conditions: vec!["Ready".into(), "MemoryPressure".into(), "PIDPressure".into(), "NetworkUnavailable".into()],
        allocatable: vec!["cpu".into(), "memory".into(), "pods".into(), "ephemeral-storage".into(), "example.com/gpu".into(), "missing".into()],
        ..Default::default()
    };
    let rms = run(&s, &cfg);
    assert_eq!(rms.len(), 1);
    let a = attrs(&rms[0]);
    assert_eq!(a.keys().map(String::as_str).collect::<Vec<_>>(), ["k8s.node.name", "k8s.node.uid"]);
    assert!(rms[0].resource.as_ref().unwrap().entity_refs.is_empty(), "hand-built resource has no entity ref upstream");
    let p = points(&rms[0]);
    assert_eq!(one(&p, "k8s.node.condition_ready"), "1");
    assert_eq!(one(&p, "k8s.node.condition_memory_pressure"), "0");
    assert_eq!(one(&p, "k8s.node.condition_pid_pressure"), "-1");
    assert_eq!(one(&p, "k8s.node.condition_network_unavailable"), "-1"); // absent condition => unknown
    assert_eq!(one(&p, "k8s.node.allocatable_cpu"), "3.5");
    assert_eq!(one(&p, "k8s.node.allocatable_memory"), "8589934592");
    assert_eq!(one(&p, "k8s.node.allocatable_pods"), "110");
    assert_eq!(one(&p, "k8s.node.allocatable_ephemeral-storage"), "107374182400");
    assert!(!p.contains_key("k8s.node.allocatable_missing"));
    let units: BTreeMap<&str, &str> = rms[0].scope_metrics[0].metrics.iter().map(|m| (m.name.as_str(), m.unit.as_str())).collect();
    assert_eq!((units["k8s.node.allocatable_cpu"], units["k8s.node.allocatable_memory"], units["k8s.node.allocatable_pods"]), ("{cpu}", "By", "{pod}"));
    assert_eq!(units["k8s.node.allocatable_example.com/gpu"], "{example.com/gpu}");
    assert_eq!(units["k8s.node.condition_ready"], "");
    let desc = &rms[0].scope_metrics[0].metrics.iter().find(|m| m.name == "k8s.node.condition_ready").unwrap().description;
    assert_eq!(desc, "Ready condition status of the node (true=1, false=0, unknown=-1)");
}

#[test]
fn default_node_config_reports_ready_only() {
    let s = Stores::default();
    add_node(&s, json!({"metadata": meta("node", "1", None), "status": {"conditions": [{"type": "Ready", "status": "True"}, {"type": "DiskPressure", "status": "False"}]}}), &[]);
    let rms = run(&s, &Cfg::default());
    assert_eq!(points(&rms[0]).keys().collect::<Vec<_>>(), ["k8s.node.condition_ready"]);
}

#[test]
fn disabling_metrics_and_attributes() {
    let s = Stores::default();
    add_deployment(&s, json!({"metadata": meta("deployment", "1", Some("ns")), "spec": {"replicas": 2, "selector": {}, "template": {}}, "status": {"availableReplicas": 1}}));
    let mut cfg = Cfg::default();
    cfg.disabled_metrics.insert("k8s.deployment.available".into());
    cfg.disabled_attrs.insert("k8s.namespace.name".into());
    let rms = run(&s, &cfg);
    let p = points(&rms[0]);
    assert!(p.contains_key("k8s.deployment.desired") && !p.contains_key("k8s.deployment.available"));
    assert!(!attrs(&rms[0]).contains_key("k8s.namespace.name"));

    // all metrics of a resource disabled => the resource disappears
    cfg.disabled_metrics.insert("k8s.deployment.desired".into());
    assert!(run(&s, &cfg).is_empty());

    // disabling an id attribute removes it from the entity ref as well
    let mut cfg = Cfg::default();
    cfg.disabled_attrs.insert("k8s.deployment.name".into());
    let rms = run(&s, &cfg);
    let r = &rms[0].resource.as_ref().unwrap().entity_refs[0];
    assert_eq!((r.id_keys.as_slice(), r.description_keys.len()), (&["k8s.deployment.uid".to_string()][..], 0));
}

#[test]
fn config_validation() {
    let bad = |y: &str| serde_yaml::from_str::<Config>(y).map(|c| c.resolve().is_err()).unwrap_or(true);
    assert!(!bad("{}"));
    assert!(!bad("collection_interval: 30s\nnode_conditions_to_report: [Ready, MemoryPressure]\nallocatable_types_to_report: [cpu]"));
    assert!(!bad("metrics: {k8s.deployment.available: {enabled: false}}\nresource_attributes: {k8s.pod.name: {enabled: false}}"));
    assert!(!bad("metadata_collection_interval: 5m\nauth_type: serviceAccount"));
    assert!(bad("metadata_exporters: [elasticsearch]"));
    assert!(bad("distribution: openshift"));
    assert!(bad("k8s_leader_elector: k8s_leader_elector"));
    assert!(bad("collect_sidecar_container_metrics: true"));
    assert!(bad("metrics: {k8s.service.endpoint.count: {enabled: true}}"));
    assert!(bad("metrics: {k8s.container.status.state: {enabled: true}}"));
    assert!(bad("resource_attributes: {k8s.pod.qos_class: {enabled: true}}"));
    assert!(bad("namespace: foo"));
    assert!(bad("no_such_option: 1"));
}
