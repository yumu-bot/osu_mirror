#[derive(Debug, Clone, sqlx::FromRow)]
pub struct LocalSetRow {
    pub official_set_id: i64,
    pub title: String,
    pub artist: String,
    pub creator: String,
    pub status: String,
    pub ready: bool,
    pub disabled: bool,
    pub has_active_job: bool,
    pub rep_bid: Option<i64>,
    pub file_count: i64,
    pub raw_bytes: i64,
}
