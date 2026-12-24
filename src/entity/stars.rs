#[derive(Debug, Clone, sqlx::FromRow)]
pub struct StarInputRow {
    pub osu_blob_hash: String,
    pub mode: i16,
    pub global_epoch: i64,
    pub map_epoch: i64,
}
