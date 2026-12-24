use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct Card {
    pub sid: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub bid: i64,
    pub mode: i16,
    pub difficulty: String,
    pub difficulty_count: i64,
    pub has_background: bool,
    pub has_video: bool,
    pub matches: Vec<MatchedMap>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct MatchedMap {
    pub bid: i64,
    pub mode: i16,
    pub difficulty: String,
    pub stars: Option<f64>,
    pub total_length: Option<i64>,
    pub bpm: Option<f64>,
    pub ar: Option<f64>,
    pub cs: Option<f64>,
    pub od: Option<f64>,
    pub hp: Option<f64>,
}
