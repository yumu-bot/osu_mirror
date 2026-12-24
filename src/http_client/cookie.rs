use std::sync::Mutex;

use reqwest::{Url, cookie::CookieStore, header::HeaderValue};

#[derive(Default)]
pub struct OsuCookie {
    session: Mutex<Option<SessionCookie>>,
}

struct SessionCookie {
    header: HeaderValue,
    expires_at: i64,
}

impl SessionCookie {
    fn new(value: &[u8], expires_at: i64) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !value.is_empty()
                && value.iter().all(|byte| matches!(byte, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e)),
            "invalid session cookie value"
        );
        let mut bytes = Vec::with_capacity(12 + value.len());
        bytes.extend_from_slice(b"osu_session=");
        bytes.extend_from_slice(value);
        let mut header = HeaderValue::from_bytes(&bytes)?;
        header.set_sensitive(true);
        Ok(Self { header, expires_at })
    }

    fn is_expired(&self) -> bool {
        self.expires_at <= time::OffsetDateTime::now_utc().unix_timestamp()
    }
}

impl OsuCookie {
    // Format: version, presence, then big-endian i64 expiry and the cookie value.
    // i64::MAX represents a session cookie without an explicit expiry.
    pub fn to_bytea(&self) -> anyhow::Result<Vec<u8>> {
        let mut session = self
            .session
            .lock()
            .map_err(|_| anyhow::anyhow!("cookie lock poisoned"))?;
        if session.as_ref().is_some_and(SessionCookie::is_expired) {
            *session = None;
        }
        let Some(cookie) = session.as_ref() else {
            return Ok(vec![1, 0]);
        };
        let mut bytes = Vec::with_capacity(10 + cookie.header.as_bytes().len() - 12);
        bytes.extend_from_slice(&[1, 1]);
        bytes.extend_from_slice(&cookie.expires_at.to_be_bytes());
        bytes.extend_from_slice(&cookie.header.as_bytes()[12..]);
        Ok(bytes)
    }

    /// 原始 session 值: 按 Cookie 值字符集校验, 无显式过期时间.
    pub fn from_session(bytes: &[u8]) -> anyhow::Result<Self> {
        Ok(Self {
            session: Mutex::new(Some(SessionCookie::new(bytes, i64::MAX)?)),
        })
    }

    /// 数据库存储值: 兼容旧明文 session 与 OsuCookie 编码, 已清除或过期编码得到空存储.
    pub fn from_stored(bytes: &[u8]) -> anyhow::Result<Self> {
        if bytes.first() == Some(&1) {
            Self::from_bytea(bytes)
        } else {
            Self::from_session(bytes)
        }
    }

    pub fn from_bytea(bytes: &[u8]) -> anyhow::Result<Self> {
        let session = match bytes {
            [1, 0] => None,
            [1, 1, rest @ ..] if rest.len() > 8 => {
                let expires_at = i64::from_be_bytes(rest[..8].try_into()?);
                let cookie = SessionCookie::new(&rest[8..], expires_at)?;
                (!cookie.is_expired()).then_some(cookie)
            }
            _ => anyhow::bail!("invalid cookie bytea format or version"),
        };
        Ok(Self {
            session: Mutex::new(session),
        })
    }

    pub fn has_session(&self) -> bool {
        let Ok(mut session) = self.session.lock() else {
            return false;
        };
        if session.as_ref().is_some_and(SessionCookie::is_expired) {
            *session = None;
        }
        session.is_some()
    }

    pub fn replace_from(&self, other: Self) {
        let next = other
            .session
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        *self.session.lock().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

fn is_osu_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("osu.ppy.sh")
        && url.port_or_known_default() == Some(443)
}

impl CookieStore for OsuCookie {
    fn set_cookies(&self, cookie_headers: &mut dyn Iterator<Item = &HeaderValue>, url: &Url) {
        if !is_osu_url(url) {
            return;
        }
        for header in cookie_headers {
            let Ok(value) = header.to_str() else {
                continue;
            };
            let Ok(cookie) = cookie::Cookie::parse(value) else {
                continue;
            };
            if cookie.name() != "osu_session"
                || cookie.path().map_or_else(
                    || url.path().rfind('/').unwrap_or(0) > 0,
                    |path| path != "/",
                )
                || cookie.domain().is_some_and(|domain| {
                    !domain.eq_ignore_ascii_case("osu.ppy.sh")
                        && !domain.eq_ignore_ascii_case("ppy.sh")
                })
            {
                continue;
            }
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let expires_at = if let Some(age) = cookie.max_age() {
                now.saturating_add(age.whole_seconds())
            } else {
                cookie
                    .expires_datetime()
                    .map_or(i64::MAX, |date| date.unix_timestamp())
            };
            let next = if expires_at <= now || cookie.value().is_empty() {
                None
            } else {
                let Ok(session) = SessionCookie::new(cookie.value().as_bytes(), expires_at) else {
                    continue;
                };
                Some(session)
            };
            let Ok(mut session) = self.session.lock() else {
                return;
            };
            *session = next;
        }
    }

    fn cookies(&self, url: &Url) -> Option<HeaderValue> {
        if !is_osu_url(url) {
            return None;
        }
        let mut session = self.session.lock().ok()?;
        if session.as_ref().is_some_and(SessionCookie::is_expired) {
            *session = None;
        }
        session.as_ref().map(|cookie| cookie.header.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osu_url() -> Url {
        Url::parse("https://osu.ppy.sh/").unwrap()
    }

    fn set(store: &OsuCookie, url: &Url, value: &str) {
        let header = HeaderValue::from_str(value).unwrap();
        store.set_cookies(&mut std::iter::once(&header), url);
    }

    fn encoded(value: &[u8], expires_at: i64) -> Vec<u8> {
        let mut bytes = vec![1, 1];
        bytes.extend_from_slice(&expires_at.to_be_bytes());
        bytes.extend_from_slice(value);
        bytes
    }

    #[test]
    fn empty_store_round_trip() {
        let store = OsuCookie::default();
        assert!(store.cookies(&osu_url()).is_none());
        assert_eq!(store.to_bytea().unwrap(), [1, 0]);
        let restored = OsuCookie::from_bytea(&[1, 0]).unwrap();
        assert!(restored.cookies(&osu_url()).is_none());
    }

    #[test]
    fn retains_only_session_and_replaces_its_value() {
        let store = OsuCookie::default();
        let url = osu_url();
        set(&store, &url, "osu_session=first; Path=/; Secure; HttpOnly");
        set(&store, &url, "XSRF-TOKEN=ignored; Path=/");
        set(&store, &url, "analytics=ignored; Path=/");
        assert_eq!(store.cookies(&url).unwrap(), "osu_session=first");
        set(&store, &url, "osu_session=second; Path=/");
        let header = store.cookies(&url).unwrap();
        assert_eq!(header, "osu_session=second");
        assert!(header.is_sensitive());
    }

    #[test]
    fn rejects_untrusted_request_urls() {
        let store = OsuCookie::default();
        let trusted = osu_url();
        set(&store, &trusted, "osu_session=original; Path=/");
        for value in [
            "http://osu.ppy.sh/",
            "https://osu.ppy.sh:444/",
            "https://sub.osu.ppy.sh/",
            "https://osu.ppy.sh.example.com/",
            "https://example.com/",
        ] {
            let url = Url::parse(value).unwrap();
            set(&store, &url, "osu_session=replacement; Path=/");
            assert!(store.cookies(&url).is_none(), "{value}");
            assert_eq!(store.cookies(&trusted).unwrap(), "osu_session=original");
        }
        let download = Url::parse("https://osu.ppy.sh:443/beatmapsets/1/download").unwrap();
        assert_eq!(store.cookies(&download).unwrap(), "osu_session=original");
    }

    #[test]
    fn validates_cookie_domain_and_root_path() {
        let store = OsuCookie::default();
        let url = osu_url();
        set(&store, &url, "osu_session=original; Path=/");
        for value in [
            "osu_session=bad; Domain=example.com; Path=/",
            "osu_session=bad; Domain=sh; Path=/",
            "osu_session=bad; Path=/account",
        ] {
            set(&store, &url, value);
            assert_eq!(store.cookies(&url).unwrap(), "osu_session=original");
        }
        let nested = Url::parse("https://osu.ppy.sh/account/login").unwrap();
        set(&store, &nested, "osu_session=bad");
        assert_eq!(store.cookies(&url).unwrap(), "osu_session=original");
        for domain in [
            "osu.ppy.sh",
            ".osu.ppy.sh",
            "ppy.sh",
            ".ppy.sh",
            "OSU.PPY.SH",
        ] {
            set(
                &store,
                &url,
                &format!("osu_session=accepted; Domain={domain}; Path=/"),
            );
            assert_eq!(store.cookies(&url).unwrap(), "osu_session=accepted");
        }
    }

    #[test]
    fn deletion_clears_session() {
        for deletion in [
            "osu_session=deleted; Path=/; Max-Age=0",
            "osu_session=deleted; Path=/; Max-Age=-1",
            "osu_session=deleted; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
            "osu_session=; Path=/",
        ] {
            let store = OsuCookie::default();
            let url = osu_url();
            set(&store, &url, "osu_session=original; Path=/");
            set(&store, &url, deletion);
            assert!(store.cookies(&url).is_none(), "{deletion}");
            assert_eq!(store.to_bytea().unwrap(), [1, 0]);
        }
    }

    #[test]
    fn max_age_takes_precedence_over_expires() {
        let store = OsuCookie::default();
        let url = osu_url();
        let before = time::OffsetDateTime::now_utc().unix_timestamp();
        set(
            &store,
            &url,
            "osu_session=alive; Path=/; Max-Age=3600; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
        );
        let after = time::OffsetDateTime::now_utc().unix_timestamp();
        let expires_at = store.session.lock().unwrap().as_ref().unwrap().expires_at;
        assert!((before + 3600..=after + 3600).contains(&expires_at));
        assert_eq!(store.cookies(&url).unwrap(), "osu_session=alive");
        set(
            &store,
            &url,
            "osu_session=deleted; Path=/; Max-Age=0; Expires=Fri, 01 Jan 2100 00:00:00 GMT",
        );
        assert!(store.cookies(&url).is_none());
    }

    #[test]
    fn expires_attribute_is_preserved() {
        let store = OsuCookie::default();
        set(
            &store,
            &osu_url(),
            "osu_session=alive; Path=/; Expires=Fri, 01 Jan 2100 00:00:00 GMT",
        );
        assert_eq!(
            store.session.lock().unwrap().as_ref().unwrap().expires_at,
            4_102_444_800
        );
    }

    #[test]
    fn bytea_round_trip_preserves_value_expiry_and_sensitive_header() {
        for expires_at in [
            i64::MAX,
            time::OffsetDateTime::now_utc().unix_timestamp() + 3600,
        ] {
            let bytes = encoded(b"abc%2Fdef=", expires_at);
            let store = OsuCookie::from_bytea(&bytes).unwrap();
            let header = store.cookies(&osu_url()).unwrap();
            assert_eq!(header, "osu_session=abc%2Fdef=");
            assert!(header.is_sensitive());
            assert_eq!(store.to_bytea().unwrap(), bytes);
        }
        let store = OsuCookie::default();
        set(&store, &osu_url(), "osu_session=value; Path=/");
        assert_eq!(store.to_bytea().unwrap(), encoded(b"value", i64::MAX));
    }

    #[test]
    fn expired_sessions_are_discarded_on_load_read_and_save() {
        let expired = time::OffsetDateTime::now_utc().unix_timestamp() - 1;
        let restored = OsuCookie::from_bytea(&encoded(b"old", expired)).unwrap();
        assert!(restored.cookies(&osu_url()).is_none());
        assert_eq!(restored.to_bytea().unwrap(), [1, 0]);
        for read_first in [true, false] {
            let store = OsuCookie {
                session: Mutex::new(Some(SessionCookie::new(b"old", expired).unwrap())),
            };
            if read_first {
                assert!(store.cookies(&osu_url()).is_none());
            } else {
                assert_eq!(store.to_bytea().unwrap(), [1, 0]);
            }
            assert!(store.session.lock().unwrap().is_none());
        }
    }

    #[test]
    fn rejects_invalid_bytea() {
        for bytes in [
            vec![],
            vec![1],
            vec![2, 0],
            vec![1, 2],
            vec![1, 0, 0],
            vec![1, 1, 0],
            encoded(b"", i64::MAX),
            encoded(b"a;b", i64::MAX),
            encoded(b"a\r\nb", i64::MAX),
            encoded(b"a b", i64::MAX),
            encoded(b"\xff", i64::MAX),
        ] {
            assert!(OsuCookie::from_bytea(&bytes).is_err(), "{bytes:?}");
        }
    }

    #[test]
    fn invalid_set_cookie_does_not_replace_session() {
        let store = OsuCookie::default();
        let url = osu_url();
        set(&store, &url, "osu_session=original; Path=/");
        for value in ["not-a-cookie", "osu_session=invalid value; Path=/"] {
            set(&store, &url, value);
            assert_eq!(store.cookies(&url).unwrap(), "osu_session=original");
        }
        let invalid = HeaderValue::from_bytes(b"osu_session=\xff; Path=/").unwrap();
        store.set_cookies(&mut std::iter::once(&invalid), &url);
        assert_eq!(store.cookies(&url).unwrap(), "osu_session=original");
    }
}
