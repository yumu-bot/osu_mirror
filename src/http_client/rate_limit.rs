use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Debug, Clone)]
pub struct RateLimitConfig {
    pub max_concurrent: usize,
    pub max_requests: Option<u32>,
    pub window: Duration,
    pub cooldown_on_failure: Duration,
}
impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            max_concurrent: 4,
            max_requests: None,
            window: Duration::from_secs(60),
            cooldown_on_failure: Duration::from_secs(30),
        }
    }
}

pub struct SourceLimiter {
    config: RateLimitConfig,
    semaphore: Arc<Semaphore>,
    requests: Mutex<VecDeque<Instant>>,
    cooldown_until: Mutex<Option<Instant>>,
}
impl SourceLimiter {
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(
                config.max_concurrent.min(Semaphore::MAX_PERMITS),
            )),
            config,
            requests: Mutex::new(VecDeque::new()),
            cooldown_until: Mutex::new(None),
        }
    }
    pub fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        if self.is_cooling_down() {
            return None;
        }
        let permit = self.semaphore.clone().try_acquire_owned().ok()?;
        let mut requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while requests
            .front()
            .is_some_and(|time| now.duration_since(*time) >= self.config.window)
        {
            requests.pop_front();
        }
        if self
            .config
            .max_requests
            .is_some_and(|max| requests.len() >= max as usize)
        {
            return None;
        }
        if self.config.max_requests.is_some() {
            requests.push_back(now);
        }
        Some(permit)
    }
    pub fn is_available(&self) -> bool {
        if self.is_cooling_down() || self.semaphore.available_permits() == 0 {
            return false;
        }
        let mut requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        while requests
            .front()
            .is_some_and(|time| now.duration_since(*time) >= self.config.window)
        {
            requests.pop_front();
        }
        !self
            .config
            .max_requests
            .is_some_and(|max| requests.len() >= max as usize)
    }
    pub fn mark_cooldown(&self, duration: Option<Duration>) {
        let until = Instant::now().checked_add(duration.unwrap_or(self.config.cooldown_on_failure));
        let mut current = self
            .cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *current = (*current).max(until);
    }
    pub fn is_cooling_down(&self) -> bool {
        self.cooldown_until
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|until| until > Instant::now())
    }
    pub fn active_count(&self) -> usize {
        self.config.max_concurrent.min(Semaphore::MAX_PERMITS) - self.semaphore.available_permits()
    }
}
