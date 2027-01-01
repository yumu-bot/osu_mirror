use std::{
    fs::File,
    io::{self, BufWriter, Read, Write},
    path::PathBuf,
};

use anyhow::{Context, ensure};
use axum::{
    body::{Body, Bytes},
    extract::{Query, State},
    http::{Method, header},
    response::Response,
};
use futures::stream;
use serde::Deserialize;
use time::Duration;
use tokio::{
    runtime::Handle,
    sync::{Semaphore, mpsc},
};
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use crate::{
    db::BlobRefKind, entity::catalog::OsuExportRow, mapper::catalog::osu_export_page,
    mirror::Mirror,
};

use super::{
    AppState, admin,
    download::{ReadGuard, content_disposition},
    error::WebError,
    model::{ErrorBody, MissingReason},
};

static EXPORT: Semaphore = Semaphore::const_new(1);
const MODES: [&str; 4] = ["std", "taiko", "catch", "mania"];
const CHUNK: usize = 64 * 1024;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct ExportQuery {
    /// 0=std, 1=taiko, 2=catch, 3=mania, 不传则导出全部模式.
    mode: Option<i16>,
}

/// 按模式目录流式导出本地可用的 .osu 文件.
#[utoipa::path(
    get,
    path = "/api/admin/beatmaps/osu.zip",
    tag = "admin",
    params(ExportQuery),
    responses(
        (status = 200, description = "ZIP 流", body = [u8], content_type = "application/zip"),
        (status = 400, body = ErrorBody),
        (status = 401, body = ErrorBody),
        (status = 404, description = "没有可导出的谱面", body = ErrorBody),
        (status = 409, description = "已有导出在进行", body = ErrorBody),
        (status = 503, body = ErrorBody),
    ),
    security(("bearer" = []))
)]
pub(super) async fn export_osu(
    State(state): State<AppState>,
    Query(query): Query<ExportQuery>,
    method: Method,
) -> Result<Response, WebError> {
    let scope = match query.mode {
        None => "all",
        Some(mode @ 0..=3) => MODES[mode as usize],
        Some(_) => return Err(WebError::BadRequest("mode must be between 0 and 3".into())),
    };
    let response = Response::builder()
        .header(header::CONTENT_TYPE, "application/zip")
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition(&format!("beatmaps-{scope}.zip")),
        )
        .header(header::CACHE_CONTROL, "private, no-store")
        .header("X-Accel-Buffering", "no");
    if method == Method::HEAD {
        return response.body(Body::empty()).map_err(|_| WebError::Internal);
    }

    let permit = EXPORT
        .try_acquire()
        .map_err(|_| WebError::Conflict("osu export already in progress".into()))?;
    let mirror = state.jobs.mirror.clone();
    let ttl = Duration::seconds(state.jobs.config.scheduler.lease_seconds as i64);
    let export = OsuExport {
        guard: ReadGuard::begin(&mirror, ttl, state.shutdown.clone(), state.cleanup.clone())
            .await?,
        mirror,
        ttl,
        mode: query.mode,
    };
    let first = export.page(i64::MAX, 1).await?;
    if first.is_empty() {
        return Err(WebError::not_found(MissingReason::Missing));
    }
    admin::audit(&state, "start_osu_export", "beatmaps", None).await;

    let (tx, rx) = mpsc::channel(4);
    let worker = state.cleanup.spawn_blocking(move || {
        let _permit = permit;
        let result = export.write_zip(first, &tx, &state.shutdown);
        Handle::current().block_on(export.guard.finish());
        result
    });
    // 收到 EOF 后仍要核对写入结果, 避免把中途失败的归档当成下载成功.
    let body = Body::from_stream(stream::try_unfold(
        (rx, worker),
        |(mut rx, worker)| async move {
            if let Some(bytes) = rx.recv().await {
                return Ok(Some((bytes, (rx, worker))));
            }
            worker.await.map_err(io::Error::other)?.map_err(|error| {
                tracing::warn!(%error, "osu export failed");
                io::Error::other(error)
            })?;
            Ok::<_, io::Error>(None)
        },
    ));
    response.body(body).map_err(|_| WebError::Internal)
}

struct ZipSink<'a> {
    tx: &'a mpsc::Sender<Bytes>,
    shutdown: &'a CancellationToken,
}

impl Write for ZipSink<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let send = self.tx.send(Bytes::copy_from_slice(bytes));
        match Handle::current().block_on(self.shutdown.run_until_cancelled(send)) {
            Some(Ok(())) => Ok(bytes.len()),
            _ => Err(io::ErrorKind::BrokenPipe.into()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct OsuExport {
    mirror: Mirror,
    guard: ReadGuard,
    ttl: Duration,
    mode: Option<i16>,
}

impl OsuExport {
    async fn page(
        &self,
        max_bid: i64,
        limit: i64,
    ) -> Result<Vec<(OsuExportRow, PathBuf)>, WebError> {
        let db = &self.mirror.db;
        let storage = &self.mirror.storage;
        let rows = osu_export_page(&db.pool, self.mode, max_bid, limit).await?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let hashes = rows.iter().map(|row| row.hash.as_str()).collect();
        db.acquire_blob_refs(self.guard.token(), BlobRefKind::Read, self.ttl, hashes)
            .await?;
        let mut files = Vec::with_capacity(rows.len());
        let mut verify = Vec::with_capacity(rows.len());
        for row in rows {
            let path = storage.blob_path(&row.hash)?;
            verify.push((path.clone(), row.size as u64));
            files.push((row, path));
        }
        if !storage.verify_files_safe(verify).await? || !self.guard.valid() {
            return Err(WebError::Unavailable);
        }
        Ok(files)
    }

    fn write_zip(
        &self,
        mut page: Vec<(OsuExportRow, PathBuf)>,
        tx: &mpsc::Sender<Bytes>,
        shutdown: &CancellationToken,
    ) -> anyhow::Result<()> {
        let runtime = Handle::current();
        let sink = ZipSink { tx, shutdown };
        let mut zip = ZipWriter::new_stream(BufWriter::with_capacity(CHUNK, sink));
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(1));
        let mut buffer = vec![0; CHUNK];
        while let Some((last, _)) = page.last() {
            let max_bid = last.beatmap_id - 1;
            for (row, path) in page {
                ensure!(
                    self.guard.valid() && !shutdown.is_cancelled() && !tx.is_closed(),
                    "osu export cancelled"
                );
                let name = format!("{}/{}.osu", MODES[row.mode as usize], row.beatmap_id);
                let mut file = File::open(path).with_context(|| format!("open {name}"))?;
                zip.start_file(name, options)?;
                let mut crc = crc32fast::Hasher::new();
                let mut remaining = row.size as u64;
                while remaining != 0 {
                    let len = remaining.min(CHUNK as u64) as usize;
                    file.read_exact(&mut buffer[..len])?;
                    crc.update(&buffer[..len]);
                    zip.write_all(&buffer[..len])?;
                    remaining -= len as u64;
                }
                ensure!(
                    crc.finalize() == row.crc32 as u32,
                    "CRC mismatch for beatmap {}",
                    row.beatmap_id
                );
            }
            zip.flush()?;
            runtime.block_on(self.mirror.db.release_blob_refs(self.guard.token()))?;
            page = runtime.block_on(self.page(max_bid, 256))?;
        }
        zip.finish()?.into_inner().flush()?;
        Ok(())
    }
}
