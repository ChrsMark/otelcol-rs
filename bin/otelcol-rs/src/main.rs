use anyhow::{bail, Context};
use exporter_otlp::OtlpHttpExporter;
use otelcol_core::{
    batch::{Batch, BatchConfig},
    config::{component_type, Config},
    pipeline::Pipeline,
    Exporter, Processor, Receiver,
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::info;

fn build_receiver(id: &str, cfg: Option<&serde_yaml::Value>) -> anyhow::Result<Box<dyn Receiver>> {
    match component_type(id) {
        "kubeletstats" => Ok(Box::new(receiver_kubeletstats::KubeletStats::from_value(cfg)?)),
        "k8s_cluster" => Ok(Box::new(receiver_k8scluster::K8sCluster::from_value(cfg)?)),
        "synthetic" => Ok(Box::new(otelcol_core::synthetic::Synthetic::from_value(cfg)?)),
        t => bail!("unknown receiver type {t:?}"),
    }
}

async fn build_processor(id: &str, cfg: Option<&serde_yaml::Value>) -> anyhow::Result<Box<dyn Processor>> {
    match component_type(id) {
        "k8sattributes" => Ok(Box::new(processor_k8sattributes::K8sAttributes::start(cfg).await?)),
        "batch" => {
            let c: BatchConfig = match cfg {
                Some(v) => serde_yaml::from_value(v.clone())?,
                None => BatchConfig::default(),
            };
            Ok(Box::new(Batch::new(c)?))
        }
        t => bail!("unknown processor type {t:?}"),
    }
}

fn build_exporter(id: &str, cfg: Option<&serde_yaml::Value>) -> anyhow::Result<Arc<dyn Exporter>> {
    match component_type(id) {
        "file" => Ok(Arc::new(exporter_file::FileExporter::from_value(cfg)?)),
        "otlphttp" => Ok(Arc::new(OtlpHttpExporter::from_value(cfg)?)),
        t => bail!("unknown exporter type {t:?}"),
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let mut args = std::env::args().skip(1);
    let path = match (args.next().as_deref(), args.next()) {
        (Some("--config"), Some(p)) => p,
        _ => bail!("usage: otelcol-rs --config <file>"),
    };
    let cfg = Config::load(&path)?;

    let mut rt = if cfg.service.telemetry.worker_threads > 0 {
        let mut b = tokio::runtime::Builder::new_multi_thread();
        b.worker_threads(cfg.service.telemetry.worker_threads);
        b
    } else {
        tokio::runtime::Builder::new_current_thread()
    };
    let rt = rt.enable_all().build()?;
    rt.block_on(run(cfg))
}

async fn run(cfg: Config) -> anyhow::Result<()> {
    let shutdown = CancellationToken::new();
    let mut tasks = Vec::new();
    for (name, p) in &cfg.service.pipelines {
        let mut receivers = Vec::new();
        for id in &p.receivers {
            receivers.push(build_receiver(id, cfg.receivers[id].as_ref()).with_context(|| format!("receiver {id}"))?);
        }
        let mut processors = Vec::new();
        for id in &p.processors {
            processors.push(build_processor(id, cfg.processors[id].as_ref()).await.with_context(|| format!("processor {id}"))?);
        }
        let mut exporters = Vec::new();
        for id in &p.exporters {
            exporters.push(build_exporter(id, cfg.exporters[id].as_ref()).with_context(|| format!("exporter {id}"))?);
        }
        let pipeline = Pipeline { name: name.clone(), receivers, processors, exporters };
        tasks.push(tokio::spawn(pipeline.run(shutdown.clone())));
    }

    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    info!("shutting down");
    shutdown.cancel();
    for t in tasks {
        t.await??;
    }
    Ok(())
}
