//! Pod index with delayed deletion (upstream `pod_delete_grace_period`): deleted pods stay
//! resolvable for a grace period so late-arriving telemetry is still enriched.

use crate::pod::Pod;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Store {
    by_uid: HashMap<String, Arc<Pod>>,
    by_ip: HashMap<String, Arc<Pod>>,
    /// Pods (or stale versions of pods) whose index entries are removed after the grace period.
    stale: VecDeque<(Instant, Arc<Pod>)>,
}

impl Store {
    pub fn len(&self) -> usize {
        self.by_uid.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_uid.is_empty()
    }

    pub fn get_uid(&self, uid: &str) -> Option<&Arc<Pod>> {
        self.by_uid.get(uid)
    }

    pub fn get_ip(&self, ip: &str) -> Option<&Arc<Pod>> {
        self.by_ip.get(ip)
    }

    pub fn uids(&self) -> impl Iterator<Item = &String> {
        self.by_uid.keys()
    }

    pub fn upsert(&mut self, pod: Pod, now: Instant) {
        let pod = Arc::new(pod);
        if let Some(old) = self.by_uid.insert(pod.uid.clone(), pod.clone()) {
            // The old version's IP entry (if it changed) goes away after the grace period.
            if old.ip != pod.ip {
                self.stale.push_back((now, old));
            }
        }
        // Host-network pods share the node IP and are not indexed by IP (upstream behaviour).
        if !pod.ip.is_empty() && !pod.host_network {
            self.by_ip.insert(pod.ip.clone(), pod);
        }
    }

    /// Schedules removal of `uid` after the grace period.
    pub fn remove(&mut self, uid: &str, now: Instant) {
        if let Some(p) = self.by_uid.get(uid) {
            self.stale.push_back((now, p.clone()));
        }
    }

    pub fn prune(&mut self, grace: Duration, now: Instant) {
        while let Some((ts, _)) = self.stale.front() {
            if *ts + grace > now {
                break;
            }
            let (_, pod) = self.stale.pop_front().unwrap();
            // Pointer equality: skip entries that were replaced by a newer version since.
            if self.by_uid.get(&pod.uid).is_some_and(|p| Arc::ptr_eq(p, &pod)) {
                self.by_uid.remove(&pod.uid);
            }
            if self.by_ip.get(&pod.ip).is_some_and(|p| Arc::ptr_eq(p, &pod)) {
                self.by_ip.remove(&pod.ip);
            }
        }
        // Don't let capacity from a churn spike linger.
        if self.by_uid.capacity() > 4 * self.by_uid.len().max(16) {
            self.by_uid.shrink_to_fit();
            self.by_ip.shrink_to_fit();
        }
    }
}
