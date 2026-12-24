use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde::{Deserialize, de::DeserializeSeed};
use serde_json::Value;
use tokio::sync::{Mutex, Semaphore};

use crate::mapper::stars::{self as stars_mapper, StarCacheInsert, StarCacheLookup};

use super::{AppState, error::WebError, model::MissingReason};

pub(super) const ALGORITHM: &str = "rosu-pp-4.0.1";
static CPU: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(2)));
static LOCKS: [Mutex<()>; 128] = [const { Mutex::const_new(()) }; 128];

#[derive(Default, Deserialize, utoipa::ToSchema)]
pub(super) struct Options {
    mode: Option<i16>,
    #[serde(default)]
    mods: Vec<Value>,
    rate: Option<f64>,
}

#[utoipa::path(post, path="/api/beatmaps/{bid}/stars", tag="public", request_body=Options,
    params(("bid"=u32,Path)), responses((status=200,body=f64)))]
pub(super) async fn preview(
    State(state): State<AppState>,
    Path(bid): Path<u32>,
    Json(options): Json<Options>,
) -> Result<Json<f64>, WebError> {
    calculate(&state, i64::from(bid), options).await.map(Json)
}

fn invalid() -> WebError {
    WebError::BadRequest("invalid mode, mods, rate or beatmap".into())
}

async fn calculate(state: &AppState, bid: i64, options: Options) -> Result<f64, WebError> {
    let _guard = LOCKS[bid as usize % LOCKS.len()].lock().await;
    let mirror = &state.jobs.mirror;
    let pool = &mirror.db.pool;
    let input = stars_mapper::find_star_input(pool, bid)
        .await?
        .ok_or_else(|| WebError::not_found(MissingReason::Missing))?;
    let target = options.mode.unwrap_or(input.mode);
    if !(0..=3).contains(&target) || options.mods.len() > 32 {
        return Err(invalid());
    }
    let len = options.mods.len();
    let mods = rosu_mods::serde::GameModsSeed::Mode {
        mode: rosu_mods::GameMode::from(target as u8),
        deny_unknown_fields: true,
    }
    .deserialize(Value::Array(options.mods))
    .map_err(|_| invalid())?;
    if mods.len() != len
        || !mods.is_valid()
        || mods
            .iter()
            .any(|m| matches!(m.intermode(), rosu_mods::GameModIntermode::Unknown(_)))
    {
        return Err(invalid());
    }
    let rate = options
        .rate
        .or_else(|| mods.clock_rate())
        .ok_or_else(invalid)?;
    if !(0.01..=100.0).contains(&rate) {
        return Err(invalid());
    }
    let key = serde_json::to_value(&mods).map_err(|_| invalid())?;
    let lookup = StarCacheLookup {
        bid,
        content_hash: &input.osu_blob_hash,
        target,
        mods: &key,
        rate,
        algorithm: ALGORITHM,
        global_epoch: input.global_epoch,
        map_epoch: input.map_epoch,
    };
    if let Some(stars) = stars_mapper::find_cached_stars(pool, &lookup).await? {
        return Ok(stars);
    }
    let path = mirror.storage.blob_path(&input.osu_blob_hash)?;
    let permit = CPU
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| WebError::Unavailable)?;
    let stars = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let mode = match target {
            0 => rosu_pp::model::mode::GameMode::Osu,
            1 => rosu_pp::model::mode::GameMode::Taiko,
            2 => rosu_pp::model::mode::GameMode::Catch,
            _ => rosu_pp::model::mode::GameMode::Mania,
        };
        let mods = rosu_pp::GameMods::from(mods);
        let map = rosu_pp::Beatmap::from_path(path).map_err(|_| WebError::Unavailable)?;
        map.check_suspicion().map_err(|_| invalid())?;
        let map = map.convert(mode, &mods).map_err(|_| invalid())?;
        rosu_pp::Difficulty::new()
            .mods(mods)
            .clock_rate(rate)
            .checked_calculate(&map)
            .map(|attrs| attrs.stars())
            .map_err(|_| invalid())
    })
    .await
    .map_err(|_| WebError::Internal)??;
    if !stars.is_finite() {
        return Err(invalid());
    }
    let entry = StarCacheInsert {
        bid,
        content_hash: &input.osu_blob_hash,
        target,
        mods: &key,
        rate,
        algorithm: ALGORITHM,
        global_epoch: input.global_epoch,
        map_epoch: input.map_epoch,
        stars,
    };
    if stars_mapper::insert_star_cache(pool, &entry).await? == 0 {
        return Err(WebError::Conflict("star inputs changed".into()));
    }
    Ok(stars)
}

#[utoipa::path(delete,path="/api/admin/cache/stars/{bid}",tag="admin",params(("bid"=u32,Path)),responses((status=204,description="Invalidated")))]
pub(super) async fn invalidate(
    State(state): State<AppState>,
    Path(bid): Path<u32>,
) -> Result<StatusCode, WebError> {
    if bid == 0 {
        return Err(invalid());
    }
    bump(&state, i64::from(bid)).await
}

#[utoipa::path(delete,path="/api/admin/cache/stars",tag="admin",responses((status=204,description="Invalidated")))]
pub(super) async fn invalidate_all(State(state): State<AppState>) -> Result<StatusCode, WebError> {
    bump(&state, 0).await
}

async fn bump(state: &AppState, bid: i64) -> Result<StatusCode, WebError> {
    stars_mapper::bump_star_generation(&state.jobs.mirror.db.pool, bid).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn background(state: AppState) {
    let mut cursor = 0;
    loop {
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            result = fill(&state,cursor) => match result {
                Ok(Some(last)) => {cursor=last; continue;}
                Ok(None) => cursor=0,
                Err(error) => tracing::warn!(%error,"star cache maintenance failed"),
            }
        }
        tokio::select! {
            _ = state.shutdown.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
    }
}

async fn fill(state: &AppState, cursor: i64) -> sqlx::Result<Option<i64>> {
    let pool = &state.jobs.mirror.db.pool;
    if cursor == 0 {
        stars_mapper::prune_stale_star_cache(pool, ALGORITHM).await?;
    }
    let ids = stars_mapper::list_uncached_nomod_bids(pool, cursor, ALGORITHM).await?;
    for &bid in &ids {
        if let Err(error) = calculate(state, bid, Options::default()).await {
            tracing::warn!(bid,%error,"NoMod calculation failed");
        }
    }
    Ok(ids.last().copied())
}
