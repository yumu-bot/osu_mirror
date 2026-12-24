use std::collections::HashMap;

use rosu_v2::model::beatmap::BeatmapsetExtended;
use time::{Duration, OffsetDateTime};

use super::{
    error::MirrorError,
    model::{UpstreamBeatmap, UpstreamSnapshot},
};
use crate::config::SchedulerConfig;
use crate::osu_api::BatchBeatmap;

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
        last_updated: set.last_updated.to_offset(time::UtcOffset::UTC),
        video: set.video,
        storyboard: set.storyboard,
        beatmaps,
    })
}

/// 从批量查询结果构造单个谱面集的快照.
pub(crate) fn snapshot_from_beatmaps(
    set_id: u32,
    maps: &[&BatchBeatmap],
    fallback_last_updated: OffsetDateTime,
    fallback_storyboard: bool,
) -> Result<UpstreamSnapshot, MirrorError> {
    if maps.is_empty() {
        return Err(MirrorError::Invalid(
            "upstream difficulty list empty".into(),
        ));
    }
    let mapset = maps
        .iter()
        .find_map(|map| map.beatmapset.as_ref())
        .ok_or_else(|| MirrorError::Invalid("upstream beatmapset missing".into()))?;
    if mapset.id != set_id {
        return Err(MirrorError::Invalid("upstream set id mismatch".into()));
    }
    let mut beatmaps: Vec<_> = maps
        .iter()
        .map(|map| UpstreamBeatmap {
            id: map.id,
            checksum: map.checksum.clone(),
        })
        .collect();
    beatmaps.sort_by_key(|map| map.id);
    if beatmaps.windows(2).any(|pair| pair[0].id == pair[1].id) {
        return Err(MirrorError::Invalid("duplicate upstream beatmap".into()));
    }
    Ok(UpstreamSnapshot {
        set_id: mapset.id,
        title: mapset.title.clone(),
        artist: mapset.artist.clone(),
        creator: mapset.creator.clone(),
        status: mapset.status.clone(),
        last_updated: mapset.last_updated.unwrap_or(fallback_last_updated),
        video: mapset.video,
        storyboard: mapset.storyboard.unwrap_or(fallback_storyboard),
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
    now: OffsetDateTime,
    config: &SchedulerConfig,
) -> Option<OffsetDateTime> {
    let age = (now - snapshot.last_updated).whole_seconds().max(0);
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
    now.checked_add(Duration::seconds(i64::try_from(seconds).ok()?))
}
