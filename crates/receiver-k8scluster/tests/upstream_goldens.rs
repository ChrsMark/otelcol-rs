//! Our output vs the golden files of the upstream k8sclusterreceiver unit tests (fixtures ported
//! from `internal/testutils/objects.go`). Compared including entity references.

mod common;
use common::*;
use otelcol_core::golden::{assert_same, canon_pb, canon_yaml};
use receiver_k8scluster::Stores;
use serde_json::json;

fn check(s: &Stores, golden: &str, min: usize) {
    assert_same(canon_pb(&run(s, &Cfg::default())), canon_yaml(&golden_text(golden)), min);
}

#[test]
fn pod_and_container_match_upstream() {
    let s = Stores::default();
    add_pod(
        &s,
        json!({
            "metadata": meta("pod", "1", Some("test-namespace")),
            "spec": {"nodeName": "test-node", "containers": [{"name": "container-name", "image": "container-image-name",
                "resources": {"limits": {"cpu": "20"}, "requests": {"cpu": "10"}}}]},
            "status": {"phase": "Succeeded", "containerStatuses": [{"name": "container-name", "ready": true, "restartCount": 3,
                "image": "container-image-name", "imageID": "", "containerID": "containerd://container-id",
                "state": {"running": {"startedAt": "0001-01-01T01:01:01Z"}}}]}
        }),
    );
    check(&s, "pod.expected.yaml", 15);
}

#[test]
fn namespace_matches_upstream() {
    let s = Stores::default();
    add_namespace(&s, json!({"metadata": meta("namespace", "1", None), "status": {"phase": "Terminating"}}));
    check(&s, "namespace.expected.yaml", 4);
}

#[test]
fn daemonset_matches_upstream() {
    let s = Stores::default();
    add_daemonset(
        &s,
        json!({"metadata": meta("daemonset", "1", Some("test-namespace")), "spec": {"selector": {}, "template": {"spec": {"containers": []}}},
               "status": {"currentNumberScheduled": 3, "numberMisscheduled": 1, "desiredNumberScheduled": 5, "numberReady": 2}}),
    );
    check(&s, "daemonset.expected.yaml", 8);
}

#[test]
fn replicaset_matches_upstream() {
    let s = Stores::default();
    add_replicaset(
        &s,
        json!({"metadata": meta("replicaset", "1", Some("test-namespace")), "spec": {"replicas": 3, "selector": {}},
               "status": {"replicas": 3, "availableReplicas": 2}}),
    );
    check(&s, "replicaset.expected.yaml", 6);
}

#[test]
fn replication_controller_matches_upstream() {
    let s = Stores::default();
    add_rc(&s, json!({"metadata": meta("replicationcontroller", "1", Some("test-namespace")), "spec": {"replicas": 1}, "status": {"replicas": 1, "availableReplicas": 2}}));
    check(&s, "replicationcontroller.expected.yaml", 6);
}
