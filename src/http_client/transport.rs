use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::{StreamExt, stream::FuturesUnordered};
use reqwest::{Client, Response, StatusCode, cookie::CookieStore, cookie::Jar, header};
use tokio::{
    fs,
    io::{AsyncReadExt, AsyncWriteExt, BufWriter},
    sync::Semaphore,
};
use tokio_util::sync::CancellationToken;

use super::{
    error::{DownloadError, DownloadFailure},
    model::{
        DownloadProgress, DownloadRequest, DownloadResult, DownloaderConfig, HttpResponseInfo,
        ResumeState, ResumeToken, Segment,
    },
};

static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct HttpTransport {
    client: Client,
    config: DownloaderConfig,
    files: Arc<Semaphore>,
}

struct TransferOptions<'a> {
    headers: &'a header::HeaderMap,
    requests: Option<usize>,
    max_bytes: Option<u64>,
}

struct PartDownloadContext<'a> {
    url: &'a str,
    headers: &'a header::HeaderMap,
    validator: Option<&'a str>,
    total: u64,
    cancellation: &'a CancellationToken,
    progress: &'a DownloadProgress,
    max_bytes: Option<u64>,
}

impl HttpTransport {
    pub fn new(config: DownloaderConfig) -> Result<Self, DownloadError> {
        Self::with_cookie_store(config, Arc::new(Jar::default()))
    }

    /// Shares session cookies across probes, file requests and downloader clones.
    pub fn with_cookie_store<C>(
        config: DownloaderConfig,
        cookie_store: Arc<C>,
    ) -> Result<Self, DownloadError>
    where
        C: CookieStore + 'static,
    {
        if config.max_concurrent_files == 0
            || config.max_concurrent_files > Semaphore::MAX_PERMITS
            || config.requests_per_file == 0
        {
            return Err(DownloadError::InvalidConfig(
                "concurrency must be positive and within semaphore limits",
            ));
        }
        let client = Client::builder()
            .cookie_provider(cookie_store)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .build()?;
        let files = Arc::new(Semaphore::new(config.max_concurrent_files));
        Ok(Self {
            client,
            config,
            files,
        })
    }

    pub async fn download_url(
        &self,
        req: &super::BeatmapDownloadRequest,
        url: impl Into<String>,
        headers: header::HeaderMap,
        resume: Option<ResumeState>,
        skip_range_probe: bool,
    ) -> Result<DownloadResult, Box<DownloadFailure>> {
        let mut request = DownloadRequest::new(url, req.destination.clone());
        request.headers = headers;
        request.options = req.options.clone();
        request.options.skip_range_probe = skip_range_probe;
        request.progress = req.progress.clone();
        request.resume = resume;
        self.download(request).await
    }

    pub(crate) async fn download(
        &self,
        mut request: DownloadRequest,
    ) -> Result<DownloadResult, Box<DownloadFailure>> {
        let started = Instant::now();
        tracing::debug!(resuming = request.resume.is_some(), "download started");
        request.progress.reset(0, None);
        let mut response = None;
        let result = self.download_inner(&mut request, &mut response).await;
        match result {
            Ok(result) => {
                tracing::debug!(
                    bytes = result.bytes,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "download published"
                );
                Ok(result)
            }
            Err(reason) => {
                let error = match &reason {
                    DownloadError::Http(error) => format!(
                        "HTTP error (status={:?}, connect={}, timeout={}, redirect={}, body={})",
                        error.status(),
                        error.is_connect(),
                        error.is_timeout(),
                        error.is_redirect(),
                        error.is_body()
                    ),
                    _ => reason.to_string(),
                };
                tracing::debug!(
                    %error,
                    bytes = request.progress.downloaded(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "download failed"
                );
                Err(Box::new(DownloadFailure {
                    reason,
                    resume: request.resume.map(|state| ResumeToken {
                        source_id: String::new(),
                        state,
                    }),
                    source_id: String::new(),
                    response,
                }))
            }
        }
    }

    async fn download_inner(
        &self,
        request: &mut DownloadRequest,
        response_info: &mut Option<HttpResponseInfo>,
    ) -> Result<DownloadResult, DownloadError> {
        let DownloadRequest {
            url,
            headers,
            destination,
            options,
            resume,
            progress,
        } = request;
        let requests = options.requests.unwrap_or(self.config.requests_per_file);
        if requests == 0 {
            return Err(DownloadError::InvalidConfig("requests must be positive"));
        }
        let cancellation = options.cancellation.child_token();
        let wait_timeout = options.wait_timeout.or(self.config.wait_timeout);
        let _permit = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(DownloadError::Cancelled),
            _ = deadline(wait_timeout) => return Err(DownloadError::WaitTimeout),
            permit = self.files.acquire() => permit.map_err(|_| DownloadError::InvalidConfig("downloader closed"))?,
        };
        let result = {
            let work = async {
                let destination = normalize_destination(destination).await?;
                if let Some(state) = resume.as_ref()
                    && (state.url != *url || state.destination != destination)
                {
                    return Err(DownloadError::ResumeMismatch);
                }
                ensure_absent(&destination).await?;
                if resume.is_none() {
                    let directory = create_directory(destination.parent().ok_or(
                        DownloadError::InvalidConfig("destination requires a parent"),
                    )?)
                    .await?;
                    *resume = Some(ResumeState::new(
                        directory,
                        url.to_owned(),
                        destination.clone(),
                    ));
                }
                let state = resume.as_mut().ok_or(DownloadError::ResumeMismatch)?;
                progress.reset(
                    state.segments.iter().map(|part| part.downloaded).sum(),
                    state.total,
                );
                self.transfer(
                    state,
                    TransferOptions {
                        headers,
                        requests: if options.skip_range_probe {
                            None
                        } else {
                            Some(requests)
                        },
                        max_bytes: options.max_bytes,
                    },
                    &cancellation,
                    progress,
                    response_info,
                )
                .await?;
                check_cancelled(&cancellation)?;
                if response_info.is_none() {
                    return Err(DownloadError::InvalidResponse(
                        "missing resource response".into(),
                    ));
                }
                let bytes = publish(state, &cancellation).await?;
                let response = response_info.take().ok_or_else(|| {
                    DownloadError::InvalidResponse("missing resource response".into())
                })?;
                progress.set_total(Some(bytes));
                Ok(DownloadResult {
                    path: destination,
                    bytes,
                    response,
                })
            };
            tokio::pin!(work);
            tokio::select! {
                biased;
                _ = options.cancellation.cancelled() => {
                    cancellation.cancel();
                    match work.await {
                        Ok(result) => Ok(result),
                        Err(_) => Err(DownloadError::Cancelled),
                    }
                }
                _ = deadline(options.download_timeout.or(self.config.download_timeout)) => {
                    cancellation.cancel();
                    match work.await {
                        Ok(result) => Ok(result),
                        Err(_) => Err(DownloadError::DownloadTimeout),
                    }
                }
                result = &mut work => result,
            }
        };
        if result.is_ok() {
            resume.take();
        }
        result
    }

    async fn transfer(
        &self,
        state: &mut ResumeState,
        transfer_options: TransferOptions<'_>,
        cancellation: &CancellationToken,
        progress: &DownloadProgress,
        response_info: &mut Option<HttpResponseInfo>,
    ) -> Result<(), DownloadError> {
        let TransferOptions {
            headers,
            requests,
            max_bytes,
        } = transfer_options;
        check_size(max_bytes, progress.downloaded())?;
        if let Some(total) = state.total {
            check_size(max_bytes, total)?;
        }
        if !state.segments.is_empty() && state.segments.iter().all(|part| part.complete) {
            *response_info = state.response.clone();
            return Ok(());
        }
        let mut request = self
            .client
            .get(&state.url)
            .headers(headers.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        if requests.is_some() {
            request = request.header(header::RANGE, "bytes=0-0");
        }
        tracing::debug!(
            range_probe = requests.is_some(),
            "sending initial download request"
        );
        let response = interrupt(cancellation, request.send()).await??;
        *response_info = Some(HttpResponseInfo::from_response(&response));
        tracing::debug!(
            status = response.status().as_u16(),
            redirected = response.url().as_str() != state.url.as_str(),
            content_type = ?response.headers().get(header::CONTENT_TYPE),
            content_length = ?response.content_length(),
            "initial download response"
        );
        state.response = response_info.clone();
        let empty_resource = response.status() == StatusCode::RANGE_NOT_SATISFIABLE
            && response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                == Some("bytes */0");
        if !empty_resource {
            response.error_for_status_ref()?;
        }
        verify_encoding(&response)?;
        if response.status() == StatusCode::OK {
            if let Some(total) = response.content_length() {
                check_size(max_bytes, total)?;
            }
            if state.segments.iter().any(|part| part.downloaded != 0) {
                return Err(DownloadError::ResumeUnsupported);
            }
            state.total = response.content_length();
            progress.set_total(state.total);
            state.validator = validator(&response);
            state.segments = vec![Segment {
                index: 0,
                start: 0,
                end: state.total.and_then(|n| n.checked_sub(1)),
                downloaded: 0,
                complete: false,
            }];
            let path = state.part_path(0);
            return download_body(
                response,
                &path,
                &mut state.segments[0],
                state.total,
                cancellation,
                progress,
                max_bytes,
            )
            .await;
        }
        let Some(requests) = requests else {
            return Err(DownloadError::InvalidResponse(
                "expected 200 for full download".into(),
            ));
        };
        if empty_resource {
            if state.segments.iter().any(|part| part.downloaded != 0) {
                return Err(DownloadError::ResourceChanged);
            }
            state.total = Some(0);
            progress.set_total(state.total);
            state.segments = vec![Segment {
                index: 0,
                start: 0,
                end: None,
                downloaded: 0,
                complete: false,
            }];
            fs::File::create(state.part_path(0)).await?;
            state.segments[0].complete = true;
            return Ok(());
        }
        let response = response.error_for_status()?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(DownloadError::InvalidResponse("expected 200 or 206".into()));
        }
        let (start, end, total) = content_range(&response)?;
        check_size(max_bytes, total)?;
        if start != 0 || end != 0 {
            return Err(DownloadError::InvalidResponse("invalid probe range".into()));
        }
        progress.set_total(Some(total));
        let current_validator = validator(&response);
        // Consume the probe before starting workers so it cannot exceed the request limit.
        let mut response = response;
        let mut probe_bytes = 0_u64;
        while let Some(chunk) = interrupt(cancellation, response.chunk()).await?? {
            probe_bytes = probe_bytes
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| DownloadError::InvalidResponse("probe size overflow".into()))?;
            if probe_bytes > 1 {
                return Err(DownloadError::InvalidResponse("oversized probe".into()));
            }
        }
        if probe_bytes != 1 {
            return Err(DownloadError::InvalidResponse("truncated probe".into()));
        }
        if !state.segments.is_empty() {
            if state.total != Some(total) {
                return Err(DownloadError::ResourceChanged);
            }
            if state.segments.iter().any(|part| part.downloaded != 0) {
                if state.validator.is_none() {
                    return Err(DownloadError::ResumeUnsupported);
                }
                if state.validator != current_validator {
                    return Err(DownloadError::ResourceChanged);
                }
            }
        } else {
            state.total = Some(total);
            // Without a version validator, one request avoids mixing file versions.
            let count = if current_validator.is_some() {
                (requests as u64).min(total)
            } else {
                1
            };
            let width = total / count;
            let extra = total % count;
            let mut offset = 0;
            for index in 0..count {
                let length = width + u64::from(index < extra);
                state.segments.push(Segment {
                    index: index as usize,
                    start: offset,
                    end: Some(offset + length - 1),
                    downloaded: 0,
                    complete: false,
                });
                offset += length;
            }
        }
        state.validator = current_validator;
        tracing::debug!(total, parts = state.segments.len(), "using ranged download");
        let workers_cancel = cancellation.child_token();
        let mut pending = state.segments.iter_mut().filter(|part| !part.complete);
        let mut active = FuturesUnordered::new();
        let mut failure = None;
        loop {
            while failure.is_none() && active.len() < requests {
                let Some(part) = pending.next() else { break };
                let path = state.directory.join(format!("{}.part", part.index));
                let url = &state.url;
                let validator = state.validator.as_deref();
                let cancellation = &workers_cancel;
                active.push(async move {
                    let mut response = None;
                    let result = self
                        .download_part(
                            PartDownloadContext {
                                url,
                                headers,
                                validator,
                                total,
                                cancellation,
                                progress,
                                max_bytes,
                            },
                            part,
                            path,
                            &mut response,
                        )
                        .await;
                    (result, response)
                });
            }
            let Some((result, response)) = active.next().await else {
                break;
            };
            if let Err(error) = result
                && failure.is_none()
            {
                *response_info = response;
                failure = Some(error);
                workers_cancel.cancel();
            }
        }
        failure.map_or(Ok(()), Err)
    }

    async fn download_part(
        &self,
        context: PartDownloadContext<'_>,
        part: &mut Segment,
        path: PathBuf,
        response_info: &mut Option<HttpResponseInfo>,
    ) -> Result<(), DownloadError> {
        let PartDownloadContext {
            url,
            headers,
            validator,
            total,
            cancellation,
            progress,
            max_bytes,
        } = context;
        check_cancelled(cancellation)?;
        let existing = match fs::metadata(&path).await {
            Ok(metadata) => metadata.len(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        let end = part.end.ok_or(DownloadError::ResumeUnsupported)?;
        let length = end - part.start + 1;
        if existing > length {
            return Err(DownloadError::InvalidResponse(
                "partial file exceeds range".into(),
            ));
        }
        if existing >= part.downloaded {
            progress.add(existing - part.downloaded);
        } else {
            progress.subtract(part.downloaded - existing);
        }
        part.downloaded = existing;
        if existing == length {
            part.complete = true;
            return Ok(());
        }
        let start = part.start + existing;
        let mut request = self
            .client
            .get(url)
            .headers(headers.clone())
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::RANGE, format!("bytes={start}-{end}"));
        if let Some(validator) = validator {
            request = request.header(header::IF_RANGE, validator);
        }
        tracing::debug!(
            part = part.index,
            start,
            end,
            "sending download part request"
        );
        let response = interrupt(cancellation, request.send()).await??;
        tracing::debug!(
            part = part.index,
            status = response.status().as_u16(),
            redirected = response.url().as_str() != url,
            content_type = ?response.headers().get(header::CONTENT_TYPE),
            content_length = ?response.content_length(),
            "download part response"
        );
        *response_info = Some(HttpResponseInfo::from_response(&response));
        response.error_for_status_ref()?;
        verify_encoding(&response)?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(DownloadError::ResourceChanged);
        }
        if content_range(&response)? != (start, end, total) {
            return Err(DownloadError::InvalidResponse(
                "range does not match request".into(),
            ));
        }
        if let Some(expected) = validator
            && validator_str(&response) != Some(expected)
        {
            return Err(DownloadError::ResourceChanged);
        }
        download_body(
            response,
            &path,
            part,
            Some(length),
            cancellation,
            progress,
            max_bytes,
        )
        .await
    }
}

async fn download_body(
    mut response: Response,
    path: &Path,
    part: &mut Segment,
    expected: Option<u64>,
    cancellation: &CancellationToken,
    progress: &DownloadProgress,
    max_bytes: Option<u64>,
) -> Result<(), DownloadError> {
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    let mut file = BufWriter::with_capacity(64 * 1024, file);
    let result = async {
        loop {
            let chunk = interrupt(cancellation, response.chunk()).await??;
            let Some(chunk) = chunk else { break };
            let next = part
                .downloaded
                .checked_add(chunk.len() as u64)
                .ok_or_else(|| DownloadError::InvalidResponse("body size overflow".into()))?;
            if expected.is_some_and(|size| next > size) {
                return Err(DownloadError::InvalidResponse(
                    "body exceeds expected size".into(),
                ));
            }
            let bytes = next - part.downloaded;
            progress.reserve(bytes, max_bytes)?;
            if let Err(error) = file.write_all(&chunk).await {
                progress.subtract(bytes);
                return Err(error.into());
            }
            part.downloaded = next;
        }
        if expected.is_some_and(|size| part.downloaded != size) {
            return Err(DownloadError::InvalidResponse("truncated body".into()));
        }
        Ok(())
    }
    .await;
    let flushed = file.flush().await;
    // Flush even on cancellation; no outstanding file write may outlive the resume owner.
    if let Ok(metadata) = file.get_ref().metadata().await {
        let actual = metadata.len();
        if actual >= part.downloaded {
            progress.add(actual - part.downloaded);
        } else {
            progress.subtract(part.downloaded - actual);
        }
        part.downloaded = actual;
    }
    result?;
    flushed?;
    part.complete = true;
    Ok(())
}

async fn publish(
    state: &ResumeState,
    cancellation: &CancellationToken,
) -> Result<u64, DownloadError> {
    let source = if state.segments.len() == 1 {
        state.part_path(0)
    } else {
        let assembled = state.directory.join("assembled");
        let mut output = fs::File::create(&assembled).await?;
        let mut buffer = vec![0_u8; 64 * 1024];
        let result: Result<(), DownloadError> = async {
            for part in &state.segments {
                let mut input = fs::File::open(state.part_path(part.index)).await?;
                loop {
                    check_cancelled(cancellation)?;
                    let count = input.read(&mut buffer).await?;
                    if count == 0 {
                        break;
                    }
                    output.write_all(&buffer[..count]).await?;
                }
            }
            Ok(())
        }
        .await;
        let flushed = output.flush().await;
        result?;
        flushed?;
        assembled
    };
    let bytes = fs::metadata(&source).await?.len();
    if state.total.is_some_and(|size| size != bytes) {
        return Err(DownloadError::InvalidResponse(
            "assembled size mismatch".into(),
        ));
    }
    check_cancelled(cancellation)?;
    // A hard link publishes atomically without replacing an existing destination.
    match fs::hard_link(&source, &state.destination).await {
        Ok(()) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(DownloadError::DestinationExists(state.destination.clone()))
        }
        Err(error) => Err(error.into()),
    }
}

fn content_range(response: &Response) -> Result<(u64, u64, u64), DownloadError> {
    let parse = || {
        let value = response
            .headers()
            .get(header::CONTENT_RANGE)?
            .to_str()
            .ok()?;
        let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        let start = start.parse::<u64>().ok()?;
        let end = end.parse::<u64>().ok()?;
        let total = total.parse::<u64>().ok()?;
        (start <= end && end < total).then_some((start, end, total))
    };
    parse().ok_or_else(|| DownloadError::InvalidResponse("invalid Content-Range".into()))
}

fn validator_str(response: &Response) -> Option<&str> {
    response
        .headers()
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.starts_with("W/") && value.starts_with('"') && value.ends_with('"'))
        .or_else(|| {
            response
                .headers()
                .get(header::LAST_MODIFIED)
                .and_then(|value| value.to_str().ok())
        })
}

fn validator(response: &Response) -> Option<String> {
    validator_str(response).map(str::to_owned)
}

fn verify_encoding(response: &Response) -> Result<(), DownloadError> {
    if let Some(value) = response.headers().get(header::CONTENT_ENCODING)
        && !value.as_bytes().eq_ignore_ascii_case(b"identity")
    {
        return Err(DownloadError::InvalidResponse(
            "encoded response cannot be ranged safely".into(),
        ));
    }
    Ok(())
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), DownloadError> {
    if cancellation.is_cancelled() {
        Err(DownloadError::Cancelled)
    } else {
        Ok(())
    }
}

async fn interrupt<T>(
    cancellation: &CancellationToken,
    future: impl Future<Output = T>,
) -> Result<T, DownloadError> {
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(DownloadError::Cancelled),
        value = future => Ok(value),
    }
}

async fn deadline(duration: Option<Duration>) {
    match duration {
        Some(duration) => tokio::time::sleep(duration).await,
        None => std::future::pending::<()>().await,
    }
}

async fn normalize_destination(path: &Path) -> Result<PathBuf, DownloadError> {
    let name = path.file_name().ok_or(DownloadError::InvalidConfig(
        "destination requires a file name",
    ))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent).await?.join(name))
}

async fn ensure_absent(path: &Path) -> Result<(), DownloadError> {
    match fs::symlink_metadata(path).await {
        Ok(_) => Err(DownloadError::DestinationExists(path.to_owned())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn create_directory(parent: &Path) -> Result<PathBuf, DownloadError> {
    loop {
        let id = NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed);
        let directory = parent.join(format!(".http-download-{}-{id}", std::process::id()));
        match fs::create_dir(&directory).await {
            Ok(()) => return Ok(directory),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
}

fn check_size(limit: Option<u64>, actual: u64) -> Result<(), DownloadError> {
    if let Some(limit) = limit
        && actual > limit
    {
        return Err(DownloadError::SizeLimitExceeded { limit, actual });
    }
    Ok(())
}
