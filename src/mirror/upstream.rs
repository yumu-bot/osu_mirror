use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use rosu_v2::model::beatmap::{Beatmap, BeatmapsetExtended};

use super::{
    error::MirrorError,
    model::{UpstreamBeatmap, UpstreamSnapshot},
};
use crate::config::SchedulerConfig;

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
}

pub fn checked_metadata<'a>(
    snapshot: &UpstreamSnapshot,
    missing_resources: bool,
    maps: impl Iterator<Item = (i64, Option<&'a str>)>,
) -> Result<serde_json::Value, MirrorError> {
    let mut local: HashMap<_, _> = maps.collect();
    let mut incomplete = missing_resources;
    let mut checksum_failed = false;
    for map in &snapshot.beatmaps {
        match local.remove(&i64::from(map.id)) {
            None => incomplete = true,
            Some(actual) => {
                checksum_failed |= !map
                    .checksum
                    .as_deref()
                    .zip(actual)
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
            }
        }
    }
    let mut metadata = serde_json::to_value(snapshot)?;
    metadata["missing_resources"] = missing_resources.into();
    metadata["incomplete"] = incomplete.into();
    metadata["checksum_failed"] = (checksum_failed || !local.is_empty()).into();
    Ok(metadata)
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
