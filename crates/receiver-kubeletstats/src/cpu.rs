use std::collections::{HashMap, HashSet};

/// Computes CPU usage (cores) as the rate of the cumulative CPU-time counter between two
/// consecutive scrapes. Port of upstream `CPUUsageCalculator`.
#[derive(Default)]
pub struct CpuUsageCalculator {
    previous: HashMap<String, (f64, u64)>,
    touched: HashSet<String>,
}

impl CpuUsageCalculator {
    pub fn start_scrape(&mut self) {
        self.touched.clear();
    }

    /// Drop samples of resources that were not observed in this scrape.
    pub fn end_scrape(&mut self) {
        let touched = std::mem::take(&mut self.touched);
        self.previous.retain(|k, _| touched.contains(k));
    }

    /// `None` on the first sample, non-positive elapsed time, or a counter reset.
    pub fn usage(&mut self, key: &str, cpu_seconds: f64, sample_nanos: u64) -> Option<f64> {
        self.touched.insert(key.to_string());
        let prev = self.previous.insert(key.to_string(), (cpu_seconds, sample_nanos))?;
        if sample_nanos <= prev.1 {
            return None;
        }
        let elapsed = (sample_nanos - prev.1) as f64 / 1e9;
        let delta = cpu_seconds - prev.0;
        (delta >= 0.0).then(|| delta / elapsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_and_guards() {
        let mut c = CpuUsageCalculator::default();
        c.start_scrape();
        assert_eq!(c.usage("a", 10.0, 1_000_000_000), None); // first sample
        c.end_scrape();
        c.start_scrape();
        assert_eq!(c.usage("a", 12.0, 3_000_000_000), Some(1.0));
        c.end_scrape();
        c.start_scrape();
        assert_eq!(c.usage("a", 12.0, 3_000_000_000), None); // stale sample time
        c.end_scrape();
        c.start_scrape();
        assert_eq!(c.usage("a", 1.0, 5_000_000_000), None); // counter reset
        c.end_scrape();
        c.start_scrape();
        c.end_scrape(); // "a" not observed -> pruned
        c.start_scrape();
        assert_eq!(c.usage("a", 2.0, 6_000_000_000), None);
    }
}
