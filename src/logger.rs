use crate::config::LogConfig;

/// 按 config 的 console/file 开关只建立对应输出; file 关闭时不创建日志目录.
/// 返回的 WorkerGuard 须由调用方持有到进程结束, 丢失后文件日志静默停止.
pub fn init_tracing(
    config: &LogConfig,
) -> anyhow::Result<Option<tracing_appender::non_blocking::WorkerGuard>> {
    use anyhow::Context;
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::fmt;
    use tracing_subscriber::fmt::time::LocalTime;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;

    let filter = EnvFilter::try_new(&config.level)
        .with_context(|| format!("解析日志级别 {} 失败", config.level))?;

    let timer = LocalTime::new(time::macros::format_description!(
        "[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:3]"
    ));
    let console_layer = config.console.then(|| {
        fmt::layer()
            .with_timer(timer.clone())
            .with_target(true)
            .with_thread_ids(true)
            .with_writer(std::io::stdout)
    });

    let mut guard = None;
    let file_layer = if config.file {
        let log_dir = config.directory.as_path();
        std::fs::create_dir_all(log_dir)
            .with_context(|| format!("创建日志目录 {} 失败", log_dir.display()))?;
        anyhow::ensure!(
            log_dir.is_dir(),
            "log.directory 必须指向目录 当前指向的是 {}",
            log_dir.display()
        );
        let appender = tracing_appender::rolling::RollingFileAppender::builder()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("app")
            .build(log_dir)
            .context("创建日志文件失败")?;
        let (file_writer, file_guard) = tracing_appender::non_blocking(appender);
        guard = Some(file_guard);
        Some(
            fmt::layer()
                .with_timer(timer)
                .with_target(true)
                .with_thread_ids(true)
                .with_ansi(false)
                .with_writer(file_writer),
        )
    } else {
        None
    };

    tracing_subscriber::registry()
        .with(filter)
        .with(console_layer)
        .with(file_layer)
        .try_init()
        .context("初始化日志订阅器失败")?;

    Ok(guard)
}
