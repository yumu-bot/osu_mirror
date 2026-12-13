use std::{path::PathBuf, sync::Arc};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::error::StorageError;

#[derive(Clone)]
pub enum Source {
    Bytes(Arc<[u8]>),
    File(PathBuf),
    Archive(Arc<Archive>),
}

#[derive(Clone)]
struct Segment {
    offset: u64,
    size: u64,
    source: Source,
}

pub struct Entry {
    pub name: String,
    pub size: u64,
    pub crc32: u32,
    pub identity: String,
    pub source: Source,
}

pub struct Archive {
    segments: Vec<Segment>,
    pub size: u64,
    pub etag: String,
}

fn add(a: u64, b: u64) -> Result<u64, StorageError> {
    a.checked_add(b).ok_or(StorageError::Overflow)
}
fn u16le(v: u16, out: &mut Vec<u8>) {
    out.extend(v.to_le_bytes());
}
fn u32le(v: u32, out: &mut Vec<u8>) {
    out.extend(v.to_le_bytes());
}
fn u64le(v: u64, out: &mut Vec<u8>) {
    out.extend(v.to_le_bytes());
}

impl Archive {
    pub fn build(mut entries: Vec<Entry>, context: &str) -> Result<Self, StorageError> {
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let mut segments = Vec::new();
        let mut central = Vec::new();
        let mut offset = 0;
        let count = entries.len() as u64;
        let mut digest = Sha256::new();
        digest.update(b"osu-store-layout-v1");
        digest.update((context.len() as u64).to_le_bytes());
        digest.update(context.as_bytes());
        let mut previous: Option<String> = None;
        for entry in entries {
            if super::normalize_path(&entry.name)? != entry.name {
                return Err(StorageError::Invalid(
                    "noncanonical archive filename".into(),
                ));
            }
            let source_size = match &entry.source {
                Source::Bytes(bytes) => Some(bytes.len() as u64),
                Source::Archive(archive) => Some(archive.size),
                Source::File(_) => None,
            };
            if source_size.is_some_and(|size| size != entry.size) {
                return Err(StorageError::Invalid("archive source size mismatch".into()));
            }
            if previous.as_ref() == Some(&entry.name) {
                return Err(StorageError::Invalid("duplicate archive entry".into()));
            }
            previous = Some(entry.name.clone());
            let name = entry.name.as_bytes();
            let name_len =
                u16::try_from(name.len()).map_err(|_| StorageError::Limit("archive filename"))?;
            let large = entry.size >= u32::MAX as u64;
            let far = offset >= u32::MAX as u64;
            let version = if large || far { 45 } else { 20 };
            let mut extra = Vec::new();
            if large {
                u16le(1, &mut extra);
                u16le(16, &mut extra);
                u64le(entry.size, &mut extra);
                u64le(entry.size, &mut extra);
            }
            let mut header = Vec::new();
            u32le(0x04034b50, &mut header);
            u16le(version, &mut header);
            u16le(0x0800, &mut header);
            u16le(0, &mut header);
            u16le(0, &mut header);
            u16le(33, &mut header);
            u32le(entry.crc32, &mut header);
            let size32 = if large { u32::MAX } else { entry.size as u32 };
            u32le(size32, &mut header);
            u32le(size32, &mut header);
            u16le(name_len, &mut header);
            u16le(extra.len() as u16, &mut header);
            header.extend(name);
            header.extend(&extra);
            let mut cextra = Vec::new();
            if large || far {
                u16le(1, &mut cextra);
                u16le(
                    (if large { 16 } else { 0 }) + (if far { 8 } else { 0 }),
                    &mut cextra,
                );
                if large {
                    u64le(entry.size, &mut cextra);
                    u64le(entry.size, &mut cextra);
                }
                if far {
                    u64le(offset, &mut cextra);
                }
            }
            u32le(0x02014b50, &mut central);
            u16le(version, &mut central);
            u16le(version, &mut central);
            u16le(0x0800, &mut central);
            u16le(0, &mut central);
            u16le(0, &mut central);
            u16le(33, &mut central);
            u32le(entry.crc32, &mut central);
            u32le(size32, &mut central);
            u32le(size32, &mut central);
            u16le(name_len, &mut central);
            u16le(cextra.len() as u16, &mut central);
            u16le(0, &mut central);
            u16le(0, &mut central);
            u16le(0, &mut central);
            u32le(0, &mut central);
            u32le(if far { u32::MAX } else { offset as u32 }, &mut central);
            central.extend(name);
            central.extend(cextra);
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name);
            digest.update(entry.size.to_le_bytes());
            digest.update(entry.crc32.to_le_bytes());
            digest.update((entry.identity.len() as u64).to_le_bytes());
            digest.update(entry.identity.as_bytes());
            let header_len = header.len() as u64;
            segments.push(Segment {
                offset,
                size: header_len,
                source: Source::Bytes(header.into()),
            });
            offset = add(offset, header_len)?;
            if entry.size > 0 {
                segments.push(Segment {
                    offset,
                    size: entry.size,
                    source: entry.source,
                });
            }
            offset = add(offset, entry.size)?;
        }
        let central_offset = offset;
        let central_size = central.len() as u64;
        offset = add(offset, central_size)?;
        segments.push(Segment {
            offset: central_offset,
            size: central_size,
            source: Source::Bytes(central.into()),
        });
        let zip64 = count >= u16::MAX as u64
            || central_size >= u32::MAX as u64
            || central_offset >= u32::MAX as u64;
        let mut end = Vec::new();
        if zip64 {
            u32le(0x06064b50, &mut end);
            u64le(44, &mut end);
            u16le(45, &mut end);
            u16le(45, &mut end);
            u32le(0, &mut end);
            u32le(0, &mut end);
            u64le(count, &mut end);
            u64le(count, &mut end);
            u64le(central_size, &mut end);
            u64le(central_offset, &mut end);
            u32le(0x07064b50, &mut end);
            u32le(0, &mut end);
            u64le(offset, &mut end);
            u32le(1, &mut end);
        }
        u32le(0x06054b50, &mut end);
        u16le(0, &mut end);
        u16le(0, &mut end);
        let count16 = u16::try_from(count).unwrap_or(u16::MAX);
        u16le(count16, &mut end);
        u16le(count16, &mut end);
        u32le(u32::try_from(central_size).unwrap_or(u32::MAX), &mut end);
        u32le(u32::try_from(central_offset).unwrap_or(u32::MAX), &mut end);
        u16le(0, &mut end);
        let size = add(offset, end.len() as u64)?;
        segments.push(Segment {
            offset,
            size: end.len() as u64,
            source: Source::Bytes(end.into()),
        });
        digest.update(size.to_le_bytes());
        Ok(Self {
            segments,
            size,
            etag: format!("\"{:x}\"", digest.finalize()),
        })
    }

    pub fn read_range(
        &self,
        offset: u64,
        length: usize,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = Result<Vec<u8>, StorageError>> + Send + '_>,
    > {
        Box::pin(async move {
            if length > 1024 * 1024 {
                return Err(StorageError::Limit("range read chunk"));
            }
            let end = add(offset, length as u64)?;
            if end > self.size {
                return Err(StorageError::Invalid("range exceeds archive".into()));
            }
            let mut output = Vec::with_capacity(length);
            let start = self
                .segments
                .partition_point(|segment| segment.offset + segment.size <= offset);
            for segment in &self.segments[start..] {
                if segment.offset >= end {
                    break;
                }
                let lo = offset.max(segment.offset) - segment.offset;
                let hi = end.min(segment.offset + segment.size) - segment.offset;
                let n = usize::try_from(hi - lo).map_err(|_| StorageError::Overflow)?;
                match &segment.source {
                    Source::Bytes(bytes) => {
                        output.extend_from_slice(&bytes[lo as usize..lo as usize + n])
                    }
                    Source::File(path) => {
                        let mut file = tokio::fs::File::open(path).await?;
                        file.seek(std::io::SeekFrom::Start(lo)).await?;
                        let begin = output.len();
                        output.resize(begin + n, 0);
                        file.read_exact(&mut output[begin..]).await?;
                    }
                    Source::Archive(archive) => output.extend(archive.read_range(lo, n).await?),
                }
            }
            if output.len() != length {
                return Err(StorageError::Unavailable);
            }
            Ok(output)
        })
    }

    pub async fn crc32(&self) -> Result<u32, StorageError> {
        let mut hasher = crc32fast::Hasher::new();
        let mut offset = 0;
        while offset < self.size {
            let n = (self.size - offset).min(256 * 1024) as usize;
            hasher.update(&self.read_range(offset, n).await?);
            offset += n as u64;
        }
        Ok(hasher.finalize())
    }
}
