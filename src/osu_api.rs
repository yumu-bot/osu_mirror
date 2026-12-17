use std::time::Duration;

use crate::config::OsuApiConfig;
use rosu_v2::prelude::Beatmap;
use rosu_v2::{
    Osu, OsuResult,
    model::beatmap::{BeatmapExtended, BeatmapsetExtended},
};

pub struct OsuApi {
    client: Osu,
}

impl OsuApi {
    pub async fn new(config: &OsuApiConfig) -> OsuResult<Self> {
        let client = Osu::builder()
            .client_id(config.client_id)
            .client_secret(&config.client_secret)
            .retries(0)
            .timeout(Duration::from_secs(config.timeout_seconds))
            .build()
            .await?;
        Ok(Self { client })
    }

    pub(crate) async fn beatmap(&self, id: u32) -> OsuResult<BeatmapExtended> {
        self.client.beatmap().map_id(id).await
    }

    pub(crate) async fn beatmapset(&self, id: u32) -> OsuResult<BeatmapsetExtended> {
        self.client.beatmapset(id).await
    }

    pub(crate) async fn beatmapsets<T: IntoIterator<Item = u32>>(
        &self,
        id: T,
    ) -> OsuResult<Vec<Beatmap>> {
        self.client.beatmaps(id).await
    }
}
