// SPDX-License-Identifier: GPL-3.0-only
use super::compat::{self, Card, Query};
use crate::settings::Settings;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{SyncSender, sync_channel},
    },
    time::{Duration, Instant, SystemTime},
};

const API: &str = "https://www.shadertoy.com/api/v1/shaders";
const LIMIT: usize = 4 * 1024 * 1024;
pub const PAGE: usize = 12;
const NOT_FOUND: &str = "Shader not found. Check its ID and Public + API visibility.";
const INVALID: &str = "Unexpected Shadertoy response. Check your API key or try again later.";
const NETWORK: &str = "Shadertoy request failed. Check your connection and try again.";
const BLOCKED: &str =
    "Shadertoy denied access. Check the API key or try later if Cloudflare is blocking requests.";
const RATE: &str = "Shadertoy rate limit reached. Wait before trying again.";

pub const SORTS: [&str; 3] = ["popular", "newest", "love"];
pub struct Search {
    pub query: String,
    pub sort: usize,
    // None is a fresh submission. Even offset zero is a keyword search
    // when returning to the first page after an ambiguous ID missed.
    pub from: Option<usize>,
    pub key: String,
    pub cancelled: Arc<AtomicBool>,
}
pub struct Page {
    pub cards: Vec<Arc<Card>>,
    pub from: usize,
    pub total: usize,
    pub next: usize,
    pub skipped: usize,
}

fn endpoint(query: &str, sort: usize, from: usize) -> String {
    let mut url = API.to_owned();
    if !query.is_empty() {
        use std::fmt::Write;
        url.push_str("/query/");
        for b in query.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                url.push(b as char)
            } else {
                write!(url, "%{b:02X}").unwrap()
            }
        }
    }
    format!("{url}?sort={}&from={from}&num={PAGE}", SORTS[sort])
}

#[derive(Default)]
struct Session {
    retry: Option<Instant>,
    cache: VecDeque<Arc<Card>>,
}
impl Session {
    fn decode(
        &mut self,
        status: u16,
        retry: Option<&str>,
        body: &[u8],
    ) -> Result<Value, &'static str> {
        match status {
            429 => {
                let delay = retry
                    .and_then(|r| {
                        r.parse::<u64>().ok().map(Duration::from_secs).or_else(|| {
                            httpdate::parse_http_date(r)
                                .ok()?
                                .duration_since(SystemTime::now())
                                .ok()
                        })
                    })
                    .unwrap_or(Duration::from_secs(60));
                self.retry = Some(Instant::now() + delay.min(Duration::from_secs(31536000)));
                return Err(RATE);
            }
            401 | 403 => return Err(BLOCKED),
            404 => return Err(NOT_FOUND),
            200 => (),
            _ => return Err(INVALID),
        }
        if body.len() > LIMIT {
            return Err("Shadertoy response exceeds 4 MiB.");
        }
        if body.trim_ascii_start().starts_with(b"<") {
            return Err(BLOCKED);
        }
        let value: Value = serde_json::from_slice(body).map_err(|_| INVALID)?;
        if !value.is_object() {
            return Err(INVALID);
        }
        if let Some(error) = value.get("Error").or_else(|| value.get("error")) {
            if error.as_str().is_some_and(|s| {
                s.trim()
                    .trim_end_matches('.')
                    .eq_ignore_ascii_case("Shader not found")
            }) {
                return Err(NOT_FOUND);
            }
            return Err(
                "Shadertoy rejected the request. Check the API key and Public + API visibility.",
            );
        }
        Ok(value)
    }

    fn page(
        &mut self,
        job: &Search,
        mut fetch: impl FnMut(&mut Self, String) -> Result<Value, &'static str>,
    ) -> Result<Page, &'static str> {
        match compat::classify(&job.query)? {
            Query::Direct(id) => return self.load(job, Some(id), &mut fetch),
            Query::TryId(id) if job.from.is_none() => match self.load(job, Some(id), &mut fetch) {
                Err(NOT_FOUND) => (),
                result => return result,
            },
            _ => (),
        }
        self.load(job, None, &mut fetch)
    }

    fn load(
        &mut self,
        job: &Search,
        direct: Option<&str>,
        fetch: &mut impl FnMut(&mut Self, String) -> Result<Value, &'static str>,
    ) -> Result<Page, &'static str> {
        let check = || {
            if job.cancelled.load(Ordering::Acquire) {
                Err("Cancelled")
            } else {
                Ok(())
            }
        };
        check()?;
        if self.retry.is_some_and(|t| t > Instant::now()) {
            return Err(RATE);
        }
        let from = job.from.unwrap_or(0);
        let (ids, total) = if let Some(id) = direct {
            (vec![id.to_owned()], 1)
        } else {
            let result = fetch(self, endpoint(&job.query, job.sort, from))?;
            let total = result["Shaders"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(INVALID)?;
            let ids = result["Results"]
                .as_array()
                .ok_or(INVALID)?
                .iter()
                .take(PAGE)
                .map(|id| {
                    id.as_str()
                        .filter(|s| compat::valid_id(s))
                        .map(str::to_owned)
                        .ok_or(INVALID)
                })
                .collect::<Result<Vec<_>, _>>()?;
            (ids, total)
        };
        let next = from + ids.len();
        let mut page = Page {
            cards: vec![],
            from,
            total: if ids.is_empty() { from } else { total },
            next,
            skipped: 0,
        };
        for id in ids {
            check()?;
            let card = if let Some(card) = self.cache.iter().find(|c| c.id == id) {
                card.clone()
            } else {
                let mut detail = fetch(self, format!("{API}/{id}"))?;
                check()?;
                let shader = detail
                    .get_mut("Shader")
                    .map(Value::take)
                    .unwrap_or_default();
                let card = match compat::parse(shader, &id) {
                    Ok(card) => Arc::new(card),
                    Err(_) if next - from > 1 => {
                        page.skipped += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if self.cache.len() >= 24 {
                    self.cache.pop_front();
                }
                self.cache.push_back(card.clone());
                card
            };
            page.cards.push(card);
        }
        check()?;
        Ok(page)
    }
}

// One serial worker for the entire session, including across window closes.
// An in-flight read has a deadline; cancellation prevents subsequent requests
// and the UI checks the token again after dispatch.
pub fn start(ui: rune::AppHandle<Settings>) -> std::io::Result<SyncSender<Search>> {
    let (tx, rx) = sync_channel::<Search>(1);
    std::thread::Builder::new()
        .name("shadertoy".into())
        .spawn(move || {
            let mut session = Session::default();
            let agent = ureq::Agent::config_builder()
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(12)))
                .timeout_connect(Some(Duration::from_secs(10)))
                .timeout_per_read(Some(Duration::from_secs(10)))
                .build()
                .new_agent();
            for job in rx {
                let result = session.page(&job, |session, url| {
                    // Never forward URLs, response text or transport diagnostics to the UI.
                    let mut response = agent
                        .get(url)
                        .query("key", &job.key)
                        .call()
                        .map_err(|_| NETWORK)?;
                    let status = response.status().as_u16();
                    if status != 200
                        || response
                            .headers()
                            .get("content-type")
                            .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
                    {
                        let retry = response
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok());
                        return session.decode(status, retry, b"<html>");
                    }
                    let body = response
                        .body_mut()
                        .with_config()
                        .limit((LIMIT + 1) as u64)
                        .read_to_vec()
                        .map_err(|_| NETWORK)?;
                    session.decode(status, None, &body)
                });
                let token = job.cancelled;
                if !token.load(Ordering::Acquire) {
                    ui.update(move |s, _| {
                        s.shadertoy.finish(token, result);
                        s.sync_live_preview();
                    });
                }
            }
        })?;
    Ok(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn search() -> Search {
        Search {
            query: "blue #/λ".into(),
            sort: 2,
            from: Some(12),
            key: "secret".into(),
            cancelled: Default::default(),
        }
    }
    #[test]
    fn bounded_page_and_cached_detail() {
        let mut session = Session::default();
        let mut job = search();
        assert_eq!(
            endpoint("", 0, 0),
            format!("{API}?sort=popular&from=0&num=12")
        );
        let mut calls = 0;
        let page=session.page(&job,|s,url|{
            calls+=1;
            if calls==1{
                assert_eq!(url,format!("{API}/query/blue%20%23%2F%CE%BB?sort=love&from=12&num=12"));
                return s.decode(200,None,json!({"Shaders":57,"Results":(0..19).map(|n|format!("abc{n:03}")).collect::<Vec<_>>()}).to_string().as_bytes())
            }
            let id=url.strip_prefix(&format!("{API}/")).unwrap();
            s.decode(200,None,json!({"Shader":{"info":{"id":id,"name":"Stars","username":"Test","license":"MIT"},"renderpass":[{"type":"image","inputs":[],"code":"void mainImage() {}"}]}}).to_string().as_bytes())
        }).unwrap();
        assert_eq!(
            (calls, page.cards.len(), page.next, page.total),
            (13, 12, 24, 57)
        );
        job.query = "abc000".into();
        job.from = None;
        let direct = session
            .page(&job, |_, _| panic!("cached detail must not be fetched"))
            .unwrap();
        assert!(Arc::ptr_eq(&direct.cards[0], &page.cards[0]));
        assert!(
            std::str::from_utf8(direct.cards[0].artifact.as_ref().unwrap().bytes())
                .unwrap()
                .contains("// License: MIT\n")
        );
    }
    #[test]
    fn keywords_and_explicit_ids_use_only_the_requested_endpoint() {
        for word in ["forest", "clouds", "sunset", "plasma", "galaxy"] {
            let job = Search {
                query: word.into(),
                from: None,
                ..search()
            };
            Session::default()
                .page(&job, |_, url| {
                    assert_eq!(url, endpoint(word, job.sort, 0));
                    Ok(json!({"Shaders":0,"Results":[]}))
                })
                .unwrap();
        }
        for (query, id) in [
            ("https://www.shadertoy.com/view/Ms2SD1", "Ms2SD1"),
            ("id:forest", "forest"),
        ] {
            let job = Search {
                query: query.into(),
                from: None,
                ..search()
            };
            let result = Session::default().page(&job, |s, url| {
                assert_eq!(url, format!("{API}/{id}"));
                s.decode(404, None, b"")
            });
            assert_eq!(result.err(), Some(NOT_FOUND));
        }
    }
    #[test]
    fn ambiguous_id_only_falls_back_on_not_found() {
        let job = Search {
            query: "Ms2SD1".into(),
            from: None,
            ..search()
        };
        for (status, body, fallback) in [
            (404, "", true),
            (200, r#"{"Error":"Shader not found"}"#, true),
            (401, "", false),
            (403, "", false),
            (429, "", false),
            (200, r#"{"Error":"Invalid key"}"#, false),
            (0, "", false),
        ] {
            let mut calls = 0;
            let result = Session::default().page(&job, |s, url| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(url, format!("{API}/Ms2SD1"));
                    if status == 0 {
                        return Err(NETWORK);
                    }
                    return s.decode(status, None, body.as_bytes());
                }
                assert_eq!(url, endpoint("Ms2SD1", job.sort, 0));
                Ok(json!({"Shaders":0,"Results":[]}))
            });
            assert_eq!(result.is_ok(), fallback);
            assert_eq!(calls, if fallback { 2 } else { 1 });
        }
        for offset in [12, 0] {
            let job = Search {
                query: "Ms2SD1".into(),
                from: Some(offset),
                ..search()
            };
            Session::default()
                .page(&job, |_, url| {
                    assert_eq!(url, endpoint("Ms2SD1", job.sort, offset));
                    Ok(json!({"Shaders":0,"Results":[]}))
                })
                .unwrap();
        }
    }
    #[test]
    fn reject_bad_replies_without_echoing_secrets_or_contacting_service() {
        let mut session = Session::default();
        for (status, body) in [
            (403, "secret"),
            (200, " <html>secret"),
            (200, "secret"),
            (200, r#"{"Error":"Invalid key secret"}"#),
        ] {
            let error = session.decode(status, None, body.as_bytes()).unwrap_err();
            assert!(!error.contains("secret"));
            if status == 403 || body.contains("html") {
                assert_eq!(error, BLOCKED)
            }
        }
        assert!(session.decode(200, None, &vec![0; LIMIT + 1]).is_err());
        assert!(session.decode(200, None, br#"["secret"]"#).is_err());
        assert_eq!(session.decode(429, Some("120"), b"secret"), Err(RATE));
        assert!(session.retry.unwrap() > Instant::now() + Duration::from_secs(118));
        assert_eq!(
            session.page(&search(), |_, _| panic!("rate limited")).err(),
            Some(RATE)
        );
    }
    #[test]
    fn cancellation_between_query_and_detail() {
        let job = search();
        let mut session = Session::default();
        let result = session.page(&job, |_, url| {
            assert!(url.contains("/query/"));
            job.cancelled.store(true, Ordering::Release);
            Ok(json!({"Shaders":1,"Results":["abc123"]}))
        });
        assert!(result.is_err());
        assert!(
            session
                .page(&job, |_, _| panic!("cancelled before query"))
                .is_err()
        );
    }
}
