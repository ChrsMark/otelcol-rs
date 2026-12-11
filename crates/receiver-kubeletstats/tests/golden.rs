//! Compares our output with upstream kubeletstatsreceiver golden files
//! (copied from opentelemetry-collector-contrib, Apache-2.0), ignoring timestamps.

use opentelemetry_proto::tonic::metrics::v1::ResourceMetrics;
use otelcol_core::golden::{assert_same, canon_pb, canon_yaml};
use receiver_kubeletstats::{build, summary::Summary, CpuUsageCalculator, Options};
use std::collections::HashSet;

const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/testdata/");

fn canon_yaml_file(name: &str) -> Vec<String> {
    canon_yaml(&std::fs::read_to_string(format!("{DIR}{name}")).unwrap())
}

fn summary(file: &str) -> Summary {
    serde_json::from_slice(&std::fs::read(format!("{DIR}{file}")).unwrap()).unwrap()
}

fn run(files: &[&str]) -> Vec<ResourceMetrics> {
    let groups: HashSet<String> = ["container", "pod", "node", "volume"].iter().map(|s| s.to_string()).collect();
    let disabled = HashSet::new();
    let mut calc = CpuUsageCalculator::default();
    let mut last = vec![];
    for f in files {
        let o = Options { groups: &groups, all_interfaces_pod: false, all_interfaces_node: false, disabled: &disabled, now_nanos: 2_000_000, version: "latest" };
        last = build(&summary(f), &o, &mut calc);
    }
    last
}

#[test]
fn first_scrape_matches_upstream_golden() {
    // No previous CPU sample yet => no *.cpu.usage metrics.
    assert_same(canon_pb(&run(&["stats-summary.json"])), canon_yaml_file("test_scraper_cpu_usage_scrape_based_expected.yaml"), 300);
}

#[test]
fn second_scrape_matches_upstream_golden() {
    // cpu.time advanced by 2s and 2 CPU-seconds => every *.cpu.usage == 1 core.
    assert_same(
        canon_pb(&run(&["stats-summary.json", "stats-summary-second-scrape.json"])),
        canon_yaml_file("test_scraper_cpu_usage_scrape_based_second_scrape_expected.yaml"),
        300,
    );
}
