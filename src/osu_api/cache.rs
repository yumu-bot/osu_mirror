use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::sync::Arc;
use std::{collections::BTreeMap, time::Duration};
use tokio::sync::mpsc;

impl super::OsuApi {
    pub(crate) fn cache_idle(&self) -> bool {
        Arc::strong_count(&self.cache.1) == 1
    }
}

struct Batch {
    _pending: Arc<()>,
    rows: Value,
    sets: Vec<i64>,
    fetched: time::OffsetDateTime,
}

pub(super) struct Writer(mpsc::UnboundedSender<Batch>, Arc<()>);

impl Writer {
    pub(super) fn new(pool: PgPool) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Batch>();
        tokio::spawn(async move {
            while let Some(batch) = rx.recv().await {
                for attempt in 0..5 {
                    match batch.save(&pool).await {
                        Ok(()) => break,
                        Err(error) => tracing::warn!(%error, attempt, "metadata write failed"),
                    }
                    tokio::time::sleep(Duration::from_secs(1 << attempt)).await;
                }
            }
        });
        Self(tx, Arc::new(()))
    }

    pub(super) fn submit(&self, kind: &'static str, model: &impl serde::Serialize) {
        let fetched = time::OffsetDateTime::now_utc();
        let mut pending = match serde_json::to_value(model) {
            Ok(Value::Array(items)) => items,
            Ok(item) => vec![item],
            Err(error) => return tracing::warn!(%error, "metadata serialization failed"),
        }
        .into_iter()
        .map(|item| (kind, item))
        .collect::<Vec<_>>();
        let mut objects = BTreeMap::new();
        let mut sets = Vec::new();
        while let Some((kind, value)) = pending.pop() {
            let Value::Object(mut obj) = value else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_i64).filter(|id| *id > 0) else {
                continue;
            };
            if let Some(set) = obj.remove("beatmapset") {
                pending.push(("sid", set));
            }
            if let Some(Value::Array(maps)) = obj.remove("beatmaps") {
                pending.extend(maps.into_iter().map(|map| ("bid", map)));
            }
            if kind == "sid" {
                sets.push(id);
                obj.remove("converts");
                for (key, id_key) in [("genre", "genre_id"), ("language", "language_id")] {
                    if !obj.contains_key(id_key)
                        && let Some(code) = obj.get(key).and_then(Value::as_u64)
                    {
                        obj.insert(id_key.to_owned(), Value::from(code));
                    }
                }
            } else if let Some(sid) = obj.get("beatmapset_id").and_then(Value::as_i64) {
                sets.push(sid);
            }
            obj.retain(|key, v| {
                key != "current_user_playcount"
                    && !v.is_null()
                    && !v.as_str().is_some_and(|s| s.trim().is_empty())
                    && !v.as_array().is_some_and(Vec::is_empty)
                    && !(key == "bpm" && v.as_f64() == Some(0.0))
            });
            match objects.entry((kind, id)) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(obj);
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().extend(obj);
                }
            }
        }
        if objects.is_empty() {
            return;
        }
        sets.sort_unstable();
        sets.dedup();
        let rows = Value::Array(
            objects
                .into_iter()
                .map(|((kind, id), data)| json!({"kind":kind,"id":id,"data":data}))
                .collect(),
        );
        if self
            .0
            .send(Batch {
                _pending: self.1.clone(),
                rows,
                sets,
                fetched,
            })
            .is_err()
        {
            tracing::warn!("metadata writer stopped");
        }
    }
}

impl Batch {
    async fn save(&self, pool: &PgPool) -> sqlx::Result<()> {
        let mut tx = pool.begin().await?;
        sqlx::query("INSERT INTO osu_api_cache AS c (kind, official_id, data, fetched_at)
            SELECT kind, id, data, $2 FROM jsonb_to_recordset($1) AS r(kind text,id bigint,data jsonb)
            ON CONFLICT (kind,official_id) DO UPDATE SET
              data = CASE WHEN c.fetched_at <= excluded.fetched_at THEN c.data || excluded.data
                          ELSE excluded.data || c.data END,
              fetched_at = greatest(c.fetched_at,excluded.fetched_at)")
            .bind(&self.rows).bind(self.fetched).execute(&mut *tx).await?;
        if !self.sets.is_empty() {
            let ids = sqlx::query_scalar(
                "SELECT id FROM beatmapsets WHERE official_set_id = ANY($1) ORDER BY id FOR UPDATE",
            )
            .bind(&self.sets)
            .fetch_all(&mut *tx)
            .await?;
            project(&mut tx, &ids).await?;
        }
        tx.commit().await
    }
}

pub(crate) async fn project(conn: &mut PgConnection, ids: &[i64]) -> sqlx::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    for sql in [
        include_str!("../../db/project-sets.sql"),
        include_str!("../../db/project-maps.sql"),
    ] {
        sqlx::query(sql).bind(ids).execute(&mut *conn).await?;
    }
    Ok(())
}
