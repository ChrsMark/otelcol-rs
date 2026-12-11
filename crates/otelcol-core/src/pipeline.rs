//! Pipeline runner: receivers -> processors -> exporters, one task chain per pipeline.

use crate::{datapoint_count, Exporter, Metrics, Processor, Receiver};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info};

pub struct Pipeline {
    pub name: String,
    pub receivers: Vec<Box<dyn Receiver>>,
    pub processors: Vec<Box<dyn Processor>>,
    pub exporters: Vec<Arc<dyn Exporter>>,
}

fn run_from(procs: &mut [Box<dyn Processor>], mut data: Metrics) -> Metrics {
    for p in procs.iter_mut() {
        if data.is_empty() {
            break;
        }
        data = p.process(data);
    }
    data
}

async fn export_all(exporters: &[Arc<dyn Exporter>], data: Metrics, name: &str) {
    if data.is_empty() {
        return;
    }
    let n = datapoint_count(&data);
    let mut data = Some(data);
    for (i, e) in exporters.iter().enumerate() {
        // Move the batch into the last exporter; clone only when fanning out.
        let d = if i + 1 == exporters.len() { data.take().unwrap() } else { data.clone().unwrap() };
        if let Err(err) = e.export(d).await {
            error!(pipeline = name, error = %err, datapoints = n, "export failed");
        } else {
            debug!(pipeline = name, datapoints = n, "exported");
        }
    }
}

impl Pipeline {
    /// Runs until `shutdown` is cancelled and all receivers have stopped.
    pub async fn run(self, shutdown: CancellationToken) -> anyhow::Result<()> {
        let Pipeline { name, receivers, mut processors, exporters } = self;
        let (tx, mut rx) = mpsc::channel::<Metrics>(64);

        let mut rx_tasks = Vec::new();
        for r in receivers {
            let (tx, sd) = (tx.clone(), shutdown.clone());
            rx_tasks.push(tokio::spawn(async move { r.run(tx, sd).await }));
        }
        drop(tx);

        // Smallest flush interval among processors drives the tick.
        let tick = processors.iter().filter_map(|p| p.flush_interval()).min().unwrap_or(Duration::from_secs(3600));
        let mut ticker = tokio::time::interval(tick);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        info!(pipeline = %name, "pipeline started");

        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    Some(data) => {
                        debug!(pipeline = %name, datapoints = datapoint_count(&data), "received");
                        let out = run_from(&mut processors, data);
                        tokio::select! {
                            _ = export_all(&exporters, out, &name) => {}
                            _ = shutdown.cancelled() => {}
                        }
                    }
                    None => break, // all receivers finished
                },
                _ = ticker.tick() => {
                    for i in 0..processors.len() {
                        let flushed = processors[i].flush();
                        let out = run_from(&mut processors[i + 1..], flushed);
                        tokio::select! {
                            _ = export_all(&exporters, out, &name) => {}
                            _ = shutdown.cancelled() => {}
                        }
                    }
                }
            }
        }

        // Drain buffered data on shutdown.
        for i in 0..processors.len() {
            let flushed = processors[i].flush();
            let out = run_from(&mut processors[i + 1..], flushed);
            // Final drain gets a bounded grace period (retries are abandoned after it).
            let _ = tokio::time::timeout(Duration::from_secs(5), export_all(&exporters, out, &name)).await;
        }
        for e in &exporters {
            e.shutdown().await;
        }
        for t in rx_tasks {
            if let Ok(Err(e)) = t.await {
                error!(pipeline = %name, error = %e, "receiver exited with error");
            }
        }
        Ok(())
    }
}
