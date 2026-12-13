use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct JobPayload {
    pub official_set_id: Option<u32>,
    pub beatmap_id: Option<u32>,
    pub upload_path: Option<String>,
    pub admin: bool,
}
