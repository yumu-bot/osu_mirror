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
        if entries.windows(2).any(|pair| pair[0].name == pair[1].name) {
            return Err(StorageError::Invalid("duplicate archive entry".into()));
        }
        let mut segments = Vec::with_capacity(entries.len() * 2 + 2);
        let mut central = Vec::with_capacity(entries.len() * 64);
        let mut offset = 0;
        let count = entries.len() as u64;
        let mut digest = Sha256::new();
        digest.update(b"osu-store-layout-v1");
        digest.update((context.len() as u64).to_le_bytes());
        digest.update(context.as_bytes());
        for entry in entries {
            super::validate_normalized_path(&entry.name)?;
            let source_size = match &entry.source {
                Source::Bytes(bytes) => Some(bytes.len() as u64),
                Source::Archive(archive) => Some(archive.size),
                Source::File(_) => None,
            };
            if source_size.is_some_and(|size| size != entry.size) {
                return Err(StorageError::Invalid("archive source size mismatch".into()));
            }
            let name = entry.name.as_bytes();
            let name_len =
                u16::try_from(name.len()).map_err(|_| StorageError::Limit("archive filename"))?;
            let large = entry.size >= u32::MAX as u64;
            let far = offset >= u32::MAX as u64;
            let version = if large || far { 45 } else { 20 };
            let extra_len: u16 = if large { 20 } else { 0 };
            let mut header = Vec::with_capacity(30 + name.len() + extra_len as usize);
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
            u16le(extra_len, &mut header);
            header.extend(name);
            if large {
                u16le(1, &mut header);
                u16le(16, &mut header);
                u64le(entry.size, &mut header);
                u64le(entry.size, &mut header);
            }
            let cextra_data_len: u16 = (if large { 16 } else { 0 }) + (if far { 8 } else { 0 });
            let cextra_len: u16 = if cextra_data_len > 0 {
                4 + cextra_data_len
            } else {
                0
            };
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
            u16le(cextra_len, &mut central);
            u16le(0, &mut central);
            u16le(0, &mut central);
            u16le(0, &mut central);
            u32le(0, &mut central);
            u32le(if far { u32::MAX } else { offset as u32 }, &mut central);
            central.extend(name);
            if cextra_len > 0 {
                u16le(1, &mut central);
                u16le(cextra_data_len, &mut central);
                if large {
                    u64le(entry.size, &mut central);
                    u64le(entry.size, &mut central);
                }
                if far {
                    u64le(offset, &mut central);
                }
            }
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
        let mut end = Vec::with_capacity(if zip64 { 98 } else { 22 });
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

    pub async fn read_range(&self, offset: u64, length: usize) -> Result<Vec<u8>, StorageError> {
        if length > 1024 * 1024 {
            return Err(StorageError::Limit("range read chunk"));
        }
        let mut output = Vec::with_capacity(length);
        self.read_range_into(offset, length, &mut output).await?;
        Ok(output)
    }

    fn read_range_into<'a>(
        &'a self,
        offset: u64,
        length: usize,
        output: &'a mut Vec<u8>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), StorageError>> + Send + 'a>> {
        Box::pin(async move {
            let end = add(offset, length as u64)?;
            if end > self.size {
                return Err(StorageError::Invalid("range exceeds archive".into()));
            }
            let target_len = output.len() + length;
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
                        if lo > 0 {
                            file.seek(std::io::SeekFrom::Start(lo)).await?;
                        }
                        let begin = output.len();
                        output.resize(begin + n, 0);
                        file.read_exact(&mut output[begin..]).await?;
                    }
                    Source::Archive(archive) => archive.read_range_into(lo, n, output).await?,
                }
            }
            if output.len() != target_len {
                return Err(StorageError::Unavailable);
            }
            Ok(())
        })
    }

    pub async fn crc32(&self) -> Result<u32, StorageError> {
        let segments = self.segments.clone();
        tokio::task::spawn_blocking(move || {
            let mut hasher = crc32fast::Hasher::new();
            let mut buf = vec![0u8; 256 * 1024];
            hash_segments(&segments, &mut hasher, &mut buf)?;
            Ok(hasher.finalize())
        })
        .await?
    }
}

fn hash_segments(
    segments: &[Segment],
    hasher: &mut crc32fast::Hasher,
    buf: &mut [u8],
) -> Result<(), StorageError> {
    use std::io::Read;

    for segment in segments {
        match &segment.source {
            Source::Bytes(bytes) => {
                let len = usize::try_from(segment.size).map_err(|_| StorageError::Overflow)?;
                if bytes.len() < len {
                    return Err(StorageError::Unavailable);
                }
                hasher.update(&bytes[..len]);
            }
            Source::File(path) => {
                let mut file = std::fs::File::open(path)?;
                let mut remaining = segment.size;
                while remaining > 0 {
                    let want = remaining.min(buf.len() as u64) as usize;
                    let n = file.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
                    }
                    hasher.update(&buf[..n]);
                    remaining -= n as u64;
                }
            }
            Source::Archive(archive) => hash_segments(&archive.segments, hasher, buf)?,
        }
    }
    Ok(())
}
