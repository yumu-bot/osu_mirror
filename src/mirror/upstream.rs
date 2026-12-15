use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use rosu_v2::model::beatmap::{Beatmap, BeatmapsetExtended};

use super::{
    error::MirrorError,
    model::{UpstreamBeatmap, UpstreamSnapshot},
};
use crate::{config::SchedulerConfig, storage::model::ImportedPackage};

pub fn snapshot(set: &BeatmapsetExtended) -> Result<UpstreamSnapshot, MirrorError> {
    let maps = set
        .maps
        .as_ref()
        .ok_or_else(|| MirrorError::Invalid("upstream difficulty list missing".into()))?;
    if maps.is_empty() {
        return Err(MirrorError::Invalid(
            "upstream difficulty list empty".into(),
        ));
    }
    let mut beatmaps: Vec<_> = maps
        .iter()
        .map(|map| UpstreamBeatmap {
            id: map.map_id,
            checksum: map.checksum.clone(),
        })
        .collect();
    beatmaps.sort_by_key(|map| map.id);
    if beatmaps.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(MirrorError::Invalid("duplicate upstream beatmap".into()));
    }
    Ok(UpstreamSnapshot {
        set_id: set.mapset_id,
        title: set.title.clone(),
        artist: set.artist.clone(),
        creator: set.creator_name.to_string(),
        status: format!("{:?}", set.status).to_ascii_lowercase(),
        last_updated: DateTime::from_timestamp(
            set.last_updated.unix_timestamp(),
            set.last_updated.nanosecond(),
        )
        .ok_or_else(|| MirrorError::Invalid("invalid upstream timestamp".into()))?,
        video: set.video,
        storyboard: set.storyboard,
        beatmaps,
    })
}

/// 从批量 getBeatmaps 返回的 Beatmap 列表构造单个谱面集的快照.
pub fn snapshot_from_beatmaps(
    set_id: u32,
    maps: &[&Beatmap],
    fallback_last_updated: DateTime<Utc>,
    fallback_storyboard: bool,
) -> Result<UpstreamSnapshot, MirrorError> {
    if maps.is_empty() {
        return Err(MirrorError::Invalid(
            "upstream difficulty list empty".into(),
        ));
    }
    let mapset = maps
        .iter()
        .find_map(|map| map.mapset.as_deref())
        .ok_or_else(|| MirrorError::Invalid("upstream beatmapset missing".into()))?;
    if mapset.mapset_id != set_id {
        return Err(MirrorError::Invalid("upstream set id mismatch".into()));
    }
    let mut beatmaps: Vec<_> = maps
        .iter()
        .map(|map| UpstreamBeatmap {
            id: map.map_id,
            checksum: map.checksum.clone(),
        })
        .collect();
    beatmaps.sort_by_key(|map| map.id);
    if beatmaps.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(MirrorError::Invalid("duplicate upstream beatmap".into()));
    }
    Ok(UpstreamSnapshot {
        set_id: mapset.mapset_id,
        title: mapset.title.clone(),
        artist: mapset.artist.clone(),
        creator: mapset.creator_name.to_string(),
        status: format!("{:?}", mapset.status).to_ascii_lowercase(),
        last_updated: fallback_last_updated,
        video: mapset.video,
        storyboard: fallback_storyboard,
        beatmaps,
    })
}

pub fn content_changed(old: &UpstreamSnapshot, new: &UpstreamSnapshot) -> bool {
    old.set_id != new.set_id
        || old.last_updated != new.last_updated
        || old.video != new.video
        || old.storyboard != new.storyboard
        || old.beatmaps != new.beatmaps
        || new.beatmaps.iter().any(|map| map.checksum.is_none())
}

fn ensure_same_beatmap_ids(
    package: &ImportedPackage,
    upstream: &UpstreamSnapshot,
) -> Result<(), MirrorError> {
    let upstream_ids: HashSet<u32> = upstream.beatmaps.iter().map(|map| map.id).collect();
    let package_ids: HashSet<u32> = package.beatmaps.iter().map(|map| map.id).collect();
    if package.set_id != upstream.set_id
        || upstream_ids.len() != upstream.beatmaps.len()
        || package_ids.len() != package.beatmaps.len()
        || upstream_ids != package_ids
    {
        return Err(MirrorError::Invalid(
            "package difficulty set differs from upstream".into(),
        ));
    }
    Ok(())
}

pub fn validate_official(
    package: &ImportedPackage,
    upstream: &UpstreamSnapshot,
) -> Result<(), MirrorError> {
    ensure_same_beatmap_ids(package, upstream)?;
    for map in &upstream.beatmaps {
        let local = package
            .beatmaps
            .iter()
            .find(|local| local.id == map.id)
            .ok_or_else(|| MirrorError::Invalid("missing upstream beatmap".into()))?;
        if !map
            .checksum
            .as_ref()
            .is_some_and(|checksum| checksum.eq_ignore_ascii_case(&local.checksum))
        {
            return Err(MirrorError::Invalid(
                "upstream checksum missing or changed".into(),
            ));
        }
    }
    Ok(())
}

/// 上传只要求官方难度 ID 集合一致, checksum 允许差异.
pub fn validate_upload(
    package: &ImportedPackage,
    upstream: &UpstreamSnapshot,
) -> Result<(), MirrorError> {
    ensure_same_beatmap_ids(package, upstream)
}

pub fn next_check(
    snapshot: &UpstreamSnapshot,
    now: DateTime<Utc>,
    config: &SchedulerConfig,
) -> Option<DateTime<Utc>> {
    let age = now
        .signed_duration_since(snapshot.last_updated)
        .num_seconds()
        .max(0);
    let tier = if age <= 2 * 86400 {
        0
    } else if age <= 14 * 86400 {
        1
    } else if age <= 90 * 86400 {
        2
    } else {
        3
    };
    let seconds = match snapshot.status.as_str() {
        "pending" | "wip" => config.pending_seconds[tier],
        "graveyard" => config.graveyard_seconds[tier],
        _ => return None,
    };
    now.checked_add_signed(Duration::seconds(i64::try_from(seconds).ok()?))
}
