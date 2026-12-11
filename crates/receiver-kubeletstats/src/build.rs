//! Maps a kubelet stats summary to OTLP metrics (default-enabled upstream metrics).

use crate::cpu::CpuUsageCalculator;
use crate::defs::DEFS;
use crate::summary::*;
use opentelemetry_proto::tonic::common::v1::KeyValue;
use opentelemetry_proto::tonic::metrics::v1 as pb;
use otelcol_core::builder::{kv, Defs, Num, ResBuilder as CoreBuilder, Scope};
use std::collections::HashSet;
use std::sync::OnceLock;

pub const SCOPE_NAME: &str = "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/kubeletstatsreceiver";
pub const SCHEMA_URL: &str = "https://opentelemetry.io/schemas/1.45.0";

pub struct Options<'a> {
    pub groups: &'a HashSet<String>,
    pub all_interfaces_pod: bool,
    pub all_interfaces_node: bool,
    pub disabled: &'a HashSet<String>,
    pub now_nanos: u64,
    pub version: &'a str,
}

fn defs() -> &'static Defs {
    static D: OnceLock<Defs> = OnceLock::new();
    D.get_or_init(|| Defs::new(DEFS))
}

/// Thin wrapper binding the shared builder to this receiver's options and scope.
struct ResBuilder<'a> {
    inner: CoreBuilder<'a>,
    o: &'a Options<'a>,
}

impl<'a> ResBuilder<'a> {
    fn new(o: &'a Options<'a>, start: Option<u64>) -> Self {
        Self { inner: CoreBuilder::new(defs(), o.disabled, o.now_nanos, start), o }
    }
    fn rec(&mut self, name: &str, attrs: Vec<KeyValue>, v: Num) {
        self.inner.rec(name, attrs, v)
    }
    fn int(&mut self, name: &str, v: Option<u64>) {
        self.inner.int(name, v)
    }
    fn finish(self, resource: Vec<KeyValue>) -> Option<pb::ResourceMetrics> {
        let scope = Scope { name: SCOPE_NAME, version: self.o.version, schema_url: SCHEMA_URL };
        self.inner.finish(resource, None, &scope)
    }
}

fn cpu(b: &mut ResBuilder, prefix: &str, s: &Option<CpuStats>, key: &str, calc: &mut CpuUsageCalculator) {
    let Some(s) = s else { return };
    let Some(ns) = s.usage_core_nano_seconds else { return };
    let secs = ns as f64 / 1e9;
    if let Some(t) = unix_nanos(&s.time) {
        if let Some(u) = calc.usage(key, secs, t) {
            b.rec(&format!("{prefix}.cpu.usage"), vec![], Num::D(u));
        }
    }
    b.rec(&format!("{prefix}.cpu.time"), vec![], Num::D(secs));
}

fn memory(b: &mut ResBuilder, prefix: &str, s: &Option<MemoryStats>) {
    let Some(s) = s else { return };
    for (n, v) in [
        ("available", s.available_bytes),
        ("usage", s.usage_bytes),
        ("rss", s.rss_bytes),
        ("working_set", s.working_set_bytes),
        ("page_faults", s.page_faults),
        ("major_page_faults", s.major_page_faults),
    ] {
        b.int(&format!("{prefix}.memory.{n}"), v);
    }
}

fn filesystem(b: &mut ResBuilder, prefix: &str, s: &Option<FsStats>) {
    let Some(s) = s else { return };
    b.int(&format!("{prefix}.filesystem.available"), s.available_bytes);
    b.int(&format!("{prefix}.filesystem.capacity"), s.capacity_bytes);
    b.int(&format!("{prefix}.filesystem.usage"), s.used_bytes);
}

fn network(b: &mut ResBuilder, prefix: &str, s: &Option<NetworkStats>, all_interfaces: bool) {
    let Some(s) = s else { return };
    let one = |b: &mut ResBuilder, i: &InterfaceStats| {
        for (metric, rx, tx) in [("io", i.rx_bytes, i.tx_bytes), ("errors", i.rx_errors, i.tx_errors)] {
            for (dir, v) in [("receive", rx), ("transmit", tx)] {
                if let Some(v) = v {
                    b.rec(&format!("{prefix}.network.{metric}"), vec![kv("direction", dir), kv("interface", &i.name)], Num::I(v as i64));
                }
            }
        }
    };
    if all_interfaces {
        s.interfaces.iter().for_each(|i| one(b, i));
    } else {
        one(b, &s.default_interface);
    }
}

pub fn build(summary: &Summary, o: &Options, calc: &mut CpuUsageCalculator) -> Vec<pb::ResourceMetrics> {
    calc.start_scrape();
    let mut out = Vec::new();

    if o.groups.contains("node") {
        let n = &summary.node;
        let mut b = ResBuilder::new(o, unix_nanos(&n.start_time));
        cpu(&mut b, "k8s.node", &n.cpu, &format!("node/{}", n.node_name), calc);
        memory(&mut b, "k8s.node", &n.memory);
        filesystem(&mut b, "k8s.node", &n.fs);
        network(&mut b, "k8s.node", &n.network, o.all_interfaces_node);
        out.extend(b.finish(vec![kv("k8s.node.name", &n.node_name)]));
    }

    for p in &summary.pods {
        let r = &p.pod_ref;
        let pod_attrs = || vec![kv("k8s.pod.uid", &r.uid), kv("k8s.pod.name", &r.name), kv("k8s.namespace.name", &r.namespace)];
        if o.groups.contains("pod") {
            let mut b = ResBuilder::new(o, unix_nanos(&p.start_time));
            cpu(&mut b, "k8s.pod", &p.cpu, &format!("pod/{}", r.uid), calc);
            memory(&mut b, "k8s.pod", &p.memory);
            filesystem(&mut b, "k8s.pod", &p.ephemeral_storage);
            network(&mut b, "k8s.pod", &p.network, o.all_interfaces_pod);
            out.extend(b.finish(pod_attrs()));
        }
        if o.groups.contains("container") {
            for c in &p.containers {
                let mut b = ResBuilder::new(o, unix_nanos(&c.start_time));
                cpu(&mut b, "container", &c.cpu, &format!("container/{}{}", r.uid, c.name), calc);
                memory(&mut b, "container", &c.memory);
                filesystem(&mut b, "container", &c.rootfs);
                let mut attrs = pod_attrs();
                attrs.push(kv("k8s.container.name", &c.name));
                out.extend(b.finish(attrs));
            }
        }
        if o.groups.contains("volume") {
            for v in &p.volumes {
                let mut b = ResBuilder::new(o, None);
                b.int("k8s.volume.available", v.available_bytes);
                b.int("k8s.volume.capacity", v.capacity_bytes);
                b.int("k8s.volume.inodes", v.inodes);
                b.int("k8s.volume.inodes.free", v.inodes_free);
                b.int("k8s.volume.inodes.used", v.inodes_used);
                let mut attrs = pod_attrs();
                attrs.push(kv("k8s.volume.name", &v.name));
                out.extend(b.finish(attrs));
            }
        }
    }
    calc.end_scrape();
    out
}
