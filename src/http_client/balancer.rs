use super::{DownloadSource, RateLimitConfig, SourceLimiter};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, Default)]
pub enum BalanceStrategy {
    #[default]
    WeightedRoundRobin,
    LeastActive,
}
#[derive(Debug, Clone)]
pub struct SourcePolicy {
    pub weight: u32,
    pub rate_limit: RateLimitConfig,
}
impl Default for SourcePolicy {
    fn default() -> Self {
        Self {
            weight: 1,
            rate_limit: RateLimitConfig::default(),
        }
    }
}

pub(crate) struct SourceEntry {
    pub source: Arc<dyn DownloadSource>,
    pub limiter: SourceLimiter,
    weight: u32,
}
impl SourceEntry {
    pub(crate) fn new(source: Arc<dyn DownloadSource>, policy: SourcePolicy) -> Self {
        Self {
            source,
            limiter: SourceLimiter::new(policy.rate_limit),
            weight: policy.weight,
        }
    }
}
pub struct MirrorBalancer {
    pub(crate) sources: Vec<Arc<SourceEntry>>,
    strategy: BalanceStrategy,
    weights: Mutex<Vec<i64>>,
}
impl MirrorBalancer {
    pub fn new(strategy: BalanceStrategy) -> Self {
        Self {
            sources: Vec::new(),
            strategy,
            weights: Mutex::new(Vec::new()),
        }
    }
    pub fn add_mirror(&mut self, source: Arc<dyn DownloadSource>, policy: SourcePolicy) {
        self.sources
            .push(Arc::new(SourceEntry::new(source, policy)));
        self.weights
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .push(0);
    }
    pub fn candidates(&self) -> Vec<Arc<dyn DownloadSource>> {
        self.ordered_entries()
            .into_iter()
            .map(|entry| entry.source.clone())
            .collect()
    }
    pub(crate) fn ordered_entries(&self) -> Vec<Arc<SourceEntry>> {
        let mut available: Vec<usize> = self
            .sources
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.weight > 0 && entry.limiter.is_available())
            .map(|(i, _)| i)
            .collect();
        match self.strategy {
            BalanceStrategy::LeastActive => {
                available.sort_by_key(|i| self.sources[*i].limiter.active_count())
            }
            BalanceStrategy::WeightedRoundRobin => {
                let mut weights = self.weights.lock().unwrap_or_else(|e| e.into_inner());
                let total: i64 = available
                    .iter()
                    .map(|i| i64::from(self.sources[*i].weight))
                    .sum();
                for i in &available {
                    weights[*i] += i64::from(self.sources[*i].weight);
                }
                available.sort_by_key(|i| std::cmp::Reverse(weights[*i]));
                if let Some(i) = available.first() {
                    weights[*i] -= total;
                }
            }
        }
        available
            .into_iter()
            .map(|i| self.sources[i].clone())
            .collect()
    }
}
