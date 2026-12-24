use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufReader, Read, Seek, Write},
    path::Path,
};

use md5::Md5;
use sha2::{Digest, Sha256};

use super::{
    error::StorageError,
    model::{ImportedFile, ImportedPackage, ParsedBeatmap},
};
use crate::config::StorageConfig;

pub(super) fn inspect(
    package: &Path,
    set_id: u32,
    limits: &StorageConfig,
) -> Result<Vec<(String, u64)>, StorageError> {
    if set_id == 0 {
        return Err(StorageError::Invalid("invalid set id".into()));
    }
    if std::fs::metadata(package)?.len() > limits.max_package_bytes {
        return Err(StorageError::Limit("package size"));
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(package)?))?;
    inspect_archive(&mut zip, limits)
}

fn inspect_archive<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    limits: &StorageConfig,
) -> Result<Vec<(String, u64)>, StorageError> {
    if zip.len() > limits.max_files {
        return Err(StorageError::Limit("file count"));
    }
    let mut names: HashMap<String, bool> = HashMap::with_capacity(zip.len());
    let mut files = Vec::with_capacity(zip.len());
    let mut total = 0u64;
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        let path = super::normalize_path(&entry.name()?)?;
        let is_dir = entry.is_dir();
        if names.insert(path.to_lowercase(), !is_dir).is_some() {
            return Err(StorageError::Invalid("conflicting package paths".into()));
        }
        if entry.unix_mode().is_some_and(|mode| {
            mode & 0o170000 != 0 && mode & 0o170000 != 0o100000 && mode & 0o170000 != 0o040000
        }) {
            return Err(StorageError::Invalid(
                "links and special files are forbidden".into(),
            ));
        }
        if is_dir {
            continue;
        }
        if entry.size() > limits.max_file_bytes {
            return Err(StorageError::Limit("file size"));
        }
        total = total
            .checked_add(entry.size())
            .ok_or(StorageError::Overflow)?;
        if total > limits.max_unpacked_bytes {
            return Err(StorageError::Limit("unpacked size"));
        }
        if entry.size()
            > entry
                .compressed_size()
                .max(1)
                .saturating_mul(limits.max_compression_ratio)
        {
            return Err(StorageError::Limit("compression ratio"));
        }
        files.push((path, entry.size()));
    }
    for (path, &is_file) in &names {
        if !is_file {
            continue;
        }
        for (i, _) in path.match_indices('/') {
            if names.get(&path[..i]) == Some(&true) {
                return Err(StorageError::Invalid("file/directory conflict".into()));
            }
        }
    }
    Ok(files)
}

fn ends_with_osu(path: &str) -> bool {
    path.len() >= 4 && path.as_bytes()[path.len() - 4..].eq_ignore_ascii_case(b".osu")
}

pub(super) fn extract(
    package: &Path,
    directory: &Path,
    set_id: u32,
    limits: &StorageConfig,
) -> Result<ImportedPackage, StorageError> {
    if set_id == 0 {
        return Err(StorageError::Invalid("invalid set id".into()));
    }
    if std::fs::metadata(package)?.len() > limits.max_package_bytes {
        return Err(StorageError::Limit("package size"));
    }
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(package)?))?;
    let expected = inspect_archive(&mut zip, limits)?;
    let mut files = Vec::with_capacity(expected.len());
    let mut beatmaps = Vec::new();
    let mut buffer = [0u8; 65536];
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        let path = super::normalize_path(&entry.name()?)?;
        let destination = directory.join(files.len().to_string());
        let mut output = File::options()
            .write(true)
            .create_new(true)
            .open(destination)?;
        let mut sha = Sha256::new();
        let mut crc = crc32fast::Hasher::new();
        let mut md5 = Md5::new();
        let is_osu = ends_with_osu(&path);
        let mut osu = if is_osu {
            Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize)
        } else {
            Vec::new()
        };
        let mut size = 0u64;
        loop {
            let n = entry.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            size = size.checked_add(n as u64).ok_or(StorageError::Overflow)?;
            if size > limits.max_file_bytes || size > entry.size() {
                return Err(StorageError::Limit("expanded file size"));
            }
            sha.update(&buffer[..n]);
            crc.update(&buffer[..n]);
            if is_osu {
                if size > 16 * 1024 * 1024 {
                    return Err(StorageError::Limit("osu metadata size"));
                }
                md5.update(&buffer[..n]);
                osu.extend_from_slice(&buffer[..n]);
            }
            output.write_all(&buffer[..n])?;
        }
        output.sync_all()?;
        let crc32 = crc.finalize();
        if size != entry.size() || crc32 != entry.crc32() {
            return Err(StorageError::Invalid("ZIP size or CRC mismatch".into()));
        }
        if is_osu {
            beatmaps.push(parse_osu(
                &osu,
                &path,
                set_id,
                format!("{:x}", md5.finalize()),
            )?);
        }
        files.push(ImportedFile {
            path,
            hash: format!("{:x}", sha.finalize()),
            size,
            crc32,
        });
    }
    if files.len() != expected.len() || beatmaps.is_empty() {
        return Err(StorageError::Invalid(
            "package has no valid beatmaps".into(),
        ));
    }
    let mut ids = HashSet::new();
    let names: std::collections::HashMap<_, _> = files
        .iter()
        .map(|file| (file.path.to_lowercase(), file.path.as_str()))
        .collect();
    let mut missing_resources = false;
    for map in &mut beatmaps {
        if !ids.insert(map.id) {
            return Err(StorageError::Invalid("duplicate beatmap id".into()));
        }
        missing_resources |= map.audio.is_none();
        for resource in [&mut map.audio, &mut map.background, &mut map.video] {
            if let Some(path) = resource {
                *resource = names.get(&path.to_lowercase()).map(|name| name.to_string());
                missing_resources |= resource.is_none();
            }
        }
    }
    Ok(ImportedPackage {
        set_id,
        missing_resources,
        files,
        beatmaps,
    })
}

fn resource(value: &str, path: &str) -> Result<String, StorageError> {
    let value = value.trim().trim_matches('"');
    let base = path.rsplit_once('/').map_or("", |(base, _)| base);
    super::normalize_path(&if base.is_empty() {
        value.into()
    } else {
        format!("{base}/{value}")
    })
}

fn csv(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => {
                fields.push(std::mem::take(&mut current));
            }
            _ => current.push(c),
        }
    }
    fields.push(current);
    fields
}

fn parse_osu(
    bytes: &[u8],
    path: &str,
    expected_set: u32,
    checksum: String,
) -> Result<ParsedBeatmap, StorageError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| StorageError::Invalid("unsupported osu metadata encoding".into()))?
        .trim_start_matches('\u{feff}');
    if !text.starts_with("osu file format v") {
        return Err(StorageError::Invalid("invalid osu header".into()));
    }
    let mut map = ParsedBeatmap {
        id: 0,
        set_id: 0,
        path: path.into(),
        checksum,
        audio: None,
        background: None,
        video: None,
        mode: 0,
        difficulty: String::new(),
        title: None,
        artist: None,
        creator: None,
    };
    let mut section = "";
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("//") || line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line;
            continue;
        }
        if section == "[Events]" {
            let head = line.split_once(',').map_or(line, |(a, _)| a).trim();
            if !matches!(head, "0" | "Background" | "1" | "Video") && !head.contains('"') {
                continue;
            }
            let fields = csv(line);
            if fields.len() >= 3 {
                match fields[0].trim() {
                    "0" | "Background" => {
                        if map.background.is_none() {
                            map.background = Some(resource(&fields[2], path)?);
                        }
                    }
                    "1" | "Video" => {
                        if map.video.is_some() {
                            return Err(StorageError::Invalid("multiple video events".into()));
                        }
                        map.video = Some(resource(&fields[2], path)?);
                    }
                    _ => {}
                }
            }
        } else if matches!(section, "[Metadata]" | "[General]")
            && let Some((key, value)) = line.split_once(':')
        {
            let value = value.trim();
            match (section, key.trim()) {
                ("[Metadata]", "BeatmapID") => {
                    map.id = value
                        .parse()
                        .map_err(|_| StorageError::Invalid("invalid beatmap id".into()))?
                }
                ("[Metadata]", "BeatmapSetID") => {
                    map.set_id = value
                        .parse()
                        .map_err(|_| StorageError::Invalid("invalid beatmapset id".into()))?
                }
                ("[Metadata]", "Version") => map.difficulty = value.into(),
                ("[Metadata]", "Title") if !value.is_empty() => map.title = Some(value.into()),
                ("[Metadata]", "Artist") if !value.is_empty() => map.artist = Some(value.into()),
                ("[Metadata]", "Creator") if !value.is_empty() => map.creator = Some(value.into()),
                ("[General]", "AudioFilename") if !value.trim_matches('"').is_empty() => {
                    map.audio = Some(resource(value, path)?)
                }
                ("[General]", "Mode") => {
                    map.mode = value
                        .parse()
                        .map_err(|_| StorageError::Invalid("invalid mode".into()))?
                }
                _ => {}
            }
        }
    }
    if map.id == 0 || map.set_id != expected_set || map.mode > 3 {
        return Err(StorageError::Invalid("invalid beatmap identity".into()));
    }
    Ok(map)
}
