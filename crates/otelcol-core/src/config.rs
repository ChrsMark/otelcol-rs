//! Upstream-shaped collector config:
//! receivers/processors/exporters maps plus `service.pipelines`.

use anyhow::{anyhow, bail, Context};
use serde::Deserialize;
use serde_yaml::Value;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub receivers: BTreeMap<String, Option<Value>>,
    #[serde(default)]
    pub processors: BTreeMap<String, Option<Value>>,
    #[serde(default)]
    pub exporters: BTreeMap<String, Option<Value>>,
    #[serde(default)]
    pub service: Service,
}

#[derive(Debug, Deserialize, Default)]
pub struct Service {
    #[serde(default)]
    pub pipelines: BTreeMap<String, PipelineCfg>,
    /// Runtime settings (rs-specific): worker threads. 0/absent => current_thread.
    #[serde(default)]
    pub telemetry: Telemetry,
}

#[derive(Debug, Deserialize, Default)]
pub struct Telemetry {
    #[serde(default)]
    pub worker_threads: usize,
    /// Address for the self-telemetry /metrics endpoint, e.g. "0.0.0.0:8888".
    pub metrics_address: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PipelineCfg {
    #[serde(default)]
    pub receivers: Vec<String>,
    #[serde(default)]
    pub processors: Vec<String>,
    #[serde(default)]
    pub exporters: Vec<String>,
}

/// "type" from a component id like "otlphttp/prom".
pub fn component_type(id: &str) -> &str {
    id.split('/').next().unwrap_or(id)
}

impl Config {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> anyhow::Result<Self> {
        let expanded = expand_env(raw)?;
        let cfg: Config = serde_yaml::from_str(&expanded).context("parsing config")?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> anyhow::Result<()> {
        for (name, p) in &self.service.pipelines {
            if !name.starts_with("metrics") {
                bail!("pipeline {name}: only metrics pipelines are supported");
            }
            for r in &p.receivers {
                self.receivers.contains_key(r).then_some(()).ok_or_else(|| anyhow!("pipeline {name}: unknown receiver {r}"))?;
            }
            for r in &p.processors {
                self.processors.contains_key(r).then_some(()).ok_or_else(|| anyhow!("pipeline {name}: unknown processor {r}"))?;
            }
            for r in &p.exporters {
                self.exporters.contains_key(r).then_some(()).ok_or_else(|| anyhow!("pipeline {name}: unknown exporter {r}"))?;
            }
        }
        Ok(())
    }
}

/// Expand `${VAR}` and `${env:VAR}` (and `${env:VAR:-default}`) in the raw YAML.
pub fn expand_env(raw: &str) -> anyhow::Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after.find('}').ok_or_else(|| anyhow!("unterminated ${{ in config"))?;
        let expr = &after[..end];
        let expr = expr.strip_prefix("env:").unwrap_or(expr);
        let (name, default) = match expr.split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (expr, None),
        };
        match std::env::var(name) {
            Ok(v) => out.push_str(&v),
            Err(_) => out.push_str(default.unwrap_or("")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Parse Go-style durations: "200ms", "10s", "1m", "1h".
pub fn parse_duration(s: &str) -> anyhow::Result<Duration> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len()));
    let n: f64 = num.parse().with_context(|| format!("invalid duration {s:?}"))?;
    let secs = match unit {
        "ms" => n / 1000.0,
        "s" | "" => n,
        "m" => n * 60.0,
        "h" => n * 3600.0,
        _ => bail!("invalid duration unit in {s:?}"),
    };
    Ok(Duration::from_secs_f64(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("200ms").unwrap(), Duration::from_millis(200));
        assert_eq!(parse_duration("10s").unwrap(), Duration::from_secs(10));
        assert_eq!(parse_duration("1m").unwrap(), Duration::from_secs(60));
        assert!(parse_duration("abc").is_err());
    }

    #[test]
    fn env_expansion() {
        std::env::set_var("OTELCOL_RS_T", "x");
        assert_eq!(expand_env("a ${env:OTELCOL_RS_T} ${OTELCOL_RS_T} ${NOPE_RS:-d}").unwrap(), "a x x d");
    }

    #[test]
    fn parses_pipeline() {
        let c = Config::parse(
            "receivers: {a: {}}\nexporters: {otlphttp: {endpoint: x}}\nservice:\n  pipelines:\n    metrics:\n      receivers: [a]\n      exporters: [otlphttp]\n",
        )
        .unwrap();
        assert_eq!(c.service.pipelines["metrics"].receivers, ["a"]);
        assert!(Config::parse("service:\n  pipelines:\n    metrics:\n      receivers: [zz]\n").is_err());
    }
}
