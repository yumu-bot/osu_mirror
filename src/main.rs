pub mod config;
pub mod db;
pub mod entity;
pub mod http_client;
pub mod jobs;
mod logger;
pub mod mapper;
pub mod mirror;
pub mod osu_api;
mod router;
pub mod storage;

use std::{sync::Arc, time::Duration};

use anyhow::Context;
use tokio_util::sync::CancellationToken;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config: &'static config::Config = match config::Config::load("config.toml") {
        Ok(config) => Box::leak(Box::new(config)),
        Err(config::ConfigError::TemplateCreated(path)) => {
            eprintln!(
                "未找到配置文件且必填环境变量不齐全, 已创建模板 {}. 请填写必填项或设置 OBD__SECTION__FIELD 环境变量后重新启动.",
                path.display()
            );
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let _log_guard = logger::init_tracing(&config.log)?;
    let db = db::Db::connect(
        &config.database.url,
        config.database.max_connections,
        Duration::from_secs(config.database.timeout_seconds),
    )
    .await
    .context("database connection failed")?;

    let storage = storage::Storage::open(&config.storage)
        .await
        .context("storage initialization failed")?;
    let api = osu_api::OsuApi::new(&config.osu_api, db.pool.clone())
        .await
        .context("osu API initialization failed")?;
    let mirror = mirror::Mirror::new(db, storage, config.scheduler.max_queued);
    let jobs = Arc::new(jobs::Jobs::new(mirror, config, api));
    let shutdown = CancellationToken::new();
    let mut services = tokio::task::JoinSet::new();
    let worker_jobs = jobs.clone();
    let worker_stop = shutdown.clone();
    services.spawn(async move {
        worker_jobs
            .run(worker_stop)
            .await
            .context("background workers failed")
    });
    let web_stop = shutdown.clone();
    services.spawn(async move {
        router::serve(jobs, web_stop)
            .await
            .context("web service failed")
    });

    tracing::info!("starting web service and background workers");
    let mut failure = tokio::select! {
        result = services.join_next() => service_result(result),
        signal = shutdown_signal() => signal.context("shutdown signal listener failed"),
    }
    .err();
    shutdown.cancel();
    tracing::info!("stopping web service and background workers");
    while let Some(result) = services.join_next().await {
        if let Err(error) = service_result(Some(result)) {
            if failure.is_none() {
                failure = Some(error);
            } else {
                tracing::error!(error = %error, "service shutdown failed");
            }
        }
    }
    if let Some(error) = failure {
        return Err(error);
    }
    tracing::info!("web service and background workers stopped");
    Ok(())
}

fn service_result(
    result: Option<Result<anyhow::Result<()>, tokio::task::JoinError>>,
) -> anyhow::Result<()> {
    result
        .context("service supervisor has no running services")?
        .context("service task terminated")?
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await
    }
}
