//! Shared helpers for receivers that map a fixed set of metric definitions (generated from the
//! upstream `metadata.yaml`) to OTLP: per-resource builder that groups data points by metric.

use crate::metrics_pb as pb;
use opentelemetry_proto::tonic::common::v1::{any_value::Value, AnyValue, EntityRef, InstrumentationScope, KeyValue};
use opentelemetry_proto::tonic::resource::v1::Resource;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Gauge { double: bool },
    Sum { double: bool, monotonic: bool },
}

pub struct Def {
    pub name: &'static str,
    pub unit: &'static str,
    pub description: &'static str,
    pub kind: Kind,
}

/// Name -> definition lookup over a static table.
pub struct Defs(HashMap<&'static str, &'static Def>);

impl Defs {
    pub fn new(table: &'static [Def]) -> Self {
        Self(table.iter().map(|d| (d.name, d)).collect())
    }
    pub fn get(&self, name: &str) -> Option<&'static Def> {
        self.0.get(name).copied()
    }
    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

pub fn kv(k: &str, v: &str) -> KeyValue {
    KeyValue { key: k.into(), value: Some(AnyValue { value: Some(Value::StringValue(v.into())) }), ..Default::default() }
}

#[derive(Clone, Copy)]
pub enum Num {
    I(i64),
    D(f64),
}

pub struct Scope<'a> {
    pub name: &'static str,
    pub version: &'a str,
    pub schema_url: &'static str,
}

/// Collects the data points of one resource, grouped by metric name (insertion order kept).
pub struct ResBuilder<'a> {
    defs: &'a Defs,
    disabled: &'a HashSet<String>,
    now: u64,
    start: u64,
    order: Vec<&'static str>,
    points: HashMap<&'static str, Vec<pb::NumberDataPoint>>,
}

impl<'a> ResBuilder<'a> {
    pub fn new(defs: &'a Defs, disabled: &'a HashSet<String>, now_nanos: u64, start_nanos: Option<u64>) -> Self {
        Self { defs, disabled, now: now_nanos, start: start_nanos.unwrap_or(0), order: vec![], points: HashMap::new() }
    }

    /// Records a data point; unknown or disabled metrics are ignored. The value is converted to
    /// the metric's declared type (int/double).
    pub fn rec(&mut self, name: &str, attrs: Vec<KeyValue>, v: Num) {
        if self.disabled.contains(name) {
            return;
        }
        let Some(def) = self.defs.get(name) else { return };
        let value = match (def.kind, v) {
            (Kind::Gauge { double: true } | Kind::Sum { double: true, .. }, Num::I(i)) => pb::number_data_point::Value::AsDouble(i as f64),
            (Kind::Gauge { double: false } | Kind::Sum { double: false, .. }, Num::D(d)) => pb::number_data_point::Value::AsInt(d as i64),
            (_, Num::I(i)) => pb::number_data_point::Value::AsInt(i),
            (_, Num::D(d)) => pb::number_data_point::Value::AsDouble(d),
        };
        let dp = pb::NumberDataPoint {
            attributes: attrs,
            start_time_unix_nano: self.start,
            time_unix_nano: self.now,
            value: Some(value),
            ..Default::default()
        };
        self.points.entry(def.name).or_insert_with(|| {
            self.order.push(def.name);
            Vec::new()
        }).push(dp);
    }

    pub fn int(&mut self, name: &str, v: Option<u64>) {
        if let Some(v) = v {
            self.rec(name, vec![], Num::I(v as i64));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub fn finish(self, resource: Vec<KeyValue>, entity: Option<EntityRef>, scope: &Scope) -> Option<pb::ResourceMetrics> {
        if self.order.is_empty() {
            return None;
        }
        let mut points = self.points;
        let metrics = self
            .order
            .iter()
            .map(|n| {
                let d = self.defs.get(n).unwrap();
                let dps = points.remove(n).unwrap();
                let data = match d.kind {
                    Kind::Gauge { .. } => pb::metric::Data::Gauge(pb::Gauge { data_points: dps }),
                    Kind::Sum { monotonic, .. } => pb::metric::Data::Sum(pb::Sum {
                        data_points: dps,
                        aggregation_temporality: pb::AggregationTemporality::Cumulative as i32,
                        is_monotonic: monotonic,
                    }),
                };
                pb::Metric { name: d.name.into(), description: d.description.into(), unit: d.unit.into(), data: Some(data), ..Default::default() }
            })
            .collect();
        Some(pb::ResourceMetrics {
            resource: Some(Resource { attributes: resource, entity_refs: entity.into_iter().collect(), ..Default::default() }),
            scope_metrics: vec![pb::ScopeMetrics {
                scope: Some(InstrumentationScope { name: scope.name.into(), version: scope.version.into(), ..Default::default() }),
                metrics,
                ..Default::default()
            }],
            schema_url: scope.schema_url.into(),
        })
    }
}
