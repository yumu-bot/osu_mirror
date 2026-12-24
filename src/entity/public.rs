#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SetBeatmapRow {
    pub beatmap_id: i64,
    pub difficulty: String,
    pub mode: i16,
    pub video_path: Option<String>,
    pub stars: Option<f64>,
    pub bpm: Option<f64>,
    pub ar: Option<f64>,
    pub cs: Option<f64>,
    pub od: Option<f64>,
    pub hp: Option<f64>,
    pub total_length: Option<i64>,
    pub hit_length: Option<i64>,
    pub max_combo: Option<i64>,
    pub count_circles: Option<i64>,
    pub count_sliders: Option<i64>,
    pub count_spinners: Option<i64>,
}
