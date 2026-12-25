//! GitLab REST v4. Construct every request locally, including subsequent pages.
use super::*;
use pipeline::{id, instant, week};
use reqwest::{Url, blocking::Client, header::HeaderMap};

const PAGING: &str = "GitLab — разрыв или повтор пагинации";
fn more(h: &HeaderMap, page: usize, size: usize) -> Result<bool> {
    let get = |key: &str| h.get(key).map(|v| v.to_str()).transpose();
    ensure!(get("x-page")?.is_none_or(|v| v == page.to_string()), PAGING);
    let expected = (page + 1).to_string();
    let mut next = get("x-next-page")?;
    let mut links =
        re!(r#"(?i)<([^>]+)>\s*;\s*rel="?next"?"#).captures_iter(get("link")?.unwrap_or(""));
    if let Some(link) = links.next() {
        let u = Url::parse(&link[1]).context(PAGING)?;
        let cursors = u
            .query_pairs()
            .filter(|(k, _)| k == "page")
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        ensure!(
            cursors == [expected.as_str()] && links.next().is_none() && next != Some(""),
            PAGING
        );
        next.get_or_insert(&expected);
    }
    ensure!(next.is_none_or(|v| v.is_empty() || v == expected), PAGING);
    if let Some(raw) = get("x-total-pages")?.filter(|s| !s.is_empty()) {
        ensure!(re!("^[0-9]{1,9}$").is_match(raw), PAGING);
        let last = raw.parse::<usize>()?.max(1);
        ensure!(
            last >= page && next.is_none_or(|v| v.is_empty() == (page == last)),
            PAGING
        );
        return Ok(page < last);
    }
    Ok(next.map_or(size >= 100, |s| !s.is_empty()))
}
type Guard<'a> = std::cell::RefCell<&'a mut dyn FnMut() -> Result<Duration>>;
struct Reader<'a> {
    guard: Option<Guard<'a>>,
    client: Client,
    token: String,
}
impl Reader<'_> {
    fn read(&self, url: &Url) -> Result<(HeaderMap, Vec<V>)> {
        // Goal runs reserve each HTTP request and handle fallback themselves.
        let retries = if self.guard.is_some() { 0 } else { 2 };
        for attempt in 0..=retries {
            let timeout = match &self.guard {
                Some(guard) => guard.borrow_mut()()?.min(Duration::from_secs(20)),
                None => Duration::from_secs(20),
            };
            let mut wait = 1 << attempt;
            if let Ok(resp) = self
                .client
                .get(url.clone())
                .timeout(timeout)
                .header("PRIVATE-TOKEN", &self.token)
                .header("Accept", "application/json")
                .send()
            {
                let code = resp.status().as_u16();
                if code == 200 {
                    let headers = resp.headers().clone();
                    let V::Array(data) = parse(&read_limited(resp, 32 * 1024 * 1024)?)? else {
                        bail!("Ожидался массив GitLab");
                    };
                    ensure!(data.iter().all(V::is_object), "Неверный ответ GitLab");
                    return Ok((headers, data));
                }
                ensure!(
                    matches!(code, 408 | 429 | 500 | 502 | 503 | 504) && attempt < retries,
                    "GitLab HTTP {code}"
                );
                if let Some(delay) = resp.headers().get("retry-after") {
                    let delay = delay.to_str()?;
                    ensure!(
                        re!("^[0-9]{1,2}$").is_match(delay) && delay.parse::<u64>()? <= 20,
                        "Повторите выгрузку позднее"
                    );
                    wait = wait.max(delay.parse()?);
                }
            }
            if attempt < retries {
                std::thread::sleep(Duration::from_secs(wait))
            }
        }
        bail!("Не удалось получить ответ GitLab")
    }
    fn pages(
        &self,
        url: Url,
        mut visit: impl FnMut(usize, Vec<V>, bool) -> Result<()>,
    ) -> Result<()> {
        let mut total = None;
        let mut count = 0;
        for page in 1..=100 {
            let mut u = url.clone();
            u.query_pairs_mut()
                .append_pair("page", &page.to_string())
                .append_pair("per_page", "100");
            let (h, data) = self.read(&u)?;
            count += data.len();
            if let Some(v) = h.get("x-total").filter(|v| !v.is_empty()) {
                let v = v.to_str()?;
                ensure!(re!("^[0-9]{1,12}$").is_match(v), PAGING);
                let n = v.parse::<usize>()?;
                ensure!(total.replace(n).is_none_or(|old| old == n), PAGING)
            }
            let next = more(&h, page, data.len())?;
            ensure!(
                (!next || !data.is_empty())
                    && total.is_none_or(|n| count <= n && next == (count < n)),
                PAGING
            );
            visit(page, data, next)?;
            if !next {
                return Ok(());
            }
        }
        bail!("GitLab — превышен предел в 100 страниц")
    }
    fn first(&self, url: Url) -> Result<Option<String>> {
        let mut first = None;
        let mut missing = false;
        self.pages(url, |_, commits, _| {
            for c in commits {
                let date = c.get("committed_date").context("Нет committed_date")?;
                if date.is_null() {
                    missing = true;
                    continue;
                }
                let t = instant(date)?;
                if first.is_none_or(|v| v > t) {
                    first = Some(t)
                }
            }
            Ok(())
        })?;
        Ok(first.filter(|_| !missing).map(iso))
    }
}
fn iso(d: DateTime<Utc>) -> String {
    d.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
fn endpoint(base: &str, group: &str) -> Result<String> {
    let root = base.trim_end_matches('/');
    let url = Url::parse(root)?;
    ensure!(
        root.starts_with("https://")
            && !root.starts_with("https:///")
            && url.scheme() == "https"
            && url.host_str().is_some()
            && !base.contains(['\\', '@', '?', '#'])
            && !base.contains(char::is_whitespace)
            && re!("^[/A-Za-z0-9_.-]*$").is_match(url.path())
            && !root.split('/').any(|p| matches!(p, "." | ".."))
            && !root.ends_with("/api/v4"),
        "Укажите корневой HTTPS-адрес GitLab"
    );
    ensure!(
        re!("^[A-Za-z0-9_./-]+$").is_match(group)
            && !group.split('/').any(|p| matches!(p, "" | "." | "..")),
        "Укажите путь группы GitLab или числовой ID"
    );
    Ok(format!("{root}/api/v4"))
}
pub fn fetch(base: &str, group: &str, period: &str, bots: Vec<u64>) -> Result<V> {
    let api = endpoint(base, group)?;
    let token = std::env::var("GITLAB_TOKEN").unwrap_or_default();
    ensure!(re!("^[!-~]+$").is_match(&token), "Проверьте GITLAB_TOKEN");
    collect(&reader(token)?, &api, group, period, bots)
}

pub fn fetch_guarded(
    base: &str,
    group: &str,
    period: &str,
    bots: Vec<u64>,
    mut guard: impl FnMut() -> Result<Duration>,
) -> Result<V> {
    let api = endpoint(base, group)?;
    let token = std::env::var("GITLAB_TOKEN").unwrap_or_default();
    ensure!(re!("^[!-~]+$").is_match(&token), "Проверьте GITLAB_TOKEN");
    let mut r = reader(token)?;
    r.guard = Some(std::cell::RefCell::new(&mut guard));
    collect(&r, &api, group, period, bots)
}

fn reader<'a>(token: String) -> Result<Reader<'a>> {
    let reader = Reader {
        guard: None,
        token,
        client: Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .build()?,
    };
    Ok(reader)
}

fn collect(reader: &Reader, api: &str, group: &str, period: &str, mut bots: Vec<u64>) -> Result<V> {
    for b in &bots {
        id(&json!(b))?;
    }
    bots.sort_unstable();
    bots.dedup();
    let start = week(period)?.and_hms_opt(0, 0, 0).unwrap().and_utc();
    let end = start + chrono::Duration::days(7);
    let mut url = Url::parse(&format!(
        "{api}/groups/{}/merge_requests",
        group.replace('/', "%2F")
    ))?;
    url.query_pairs_mut()
        .append_pair("state", "merged")
        .append_pair("scope", "all")
        .append_pair("non_archived", "false")
        .append_pair("merged_after", &iso(start))
        .append_pair("merged_before", &iso(end))
        .append_pair("sort", "asc");
    let mut pages = vec![];
    let mut commits = HashMap::new();
    reader.pages(url, |cursor, batch, next| {
        let mut items = vec![];
        for mr in batch {
            let merged = instant(&mr["merged_at"])?;
            if !(start..end).contains(&merged) {
                continue;
            }
            let project = id(&mr["project_id"])?;
            let iid = id(&mr["iid"])?;
            let author = id(&mr["author"]["id"])?;
            ensure!(mr["draft"].is_boolean(), "Нет признака draft");
            if let std::collections::hash_map::Entry::Vacant(slot) = commits.entry((project, iid)) {
                let path = format!("{api}/projects/{project}/merge_requests/{iid}/commits");
                slot.insert(reader.first(Url::parse(&path)?)?);
            }
            items.push(json!({
                "project_id": project, "iid": iid, "draft": mr["draft"],
                "author": {"id": author}, "first_commit_at": commits[&(project, iid)],
                "merged_at": iso(merged)
            }));
        }
        pages.push(json!({"cursor": cursor, "next": next.then_some(cursor + 1), "items": items}));
        Ok(())
    })?;
    Ok(json!({"source":"gitlab","period":period,"bot_ids":bots,"pages":pages}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn configuration_rejects_ambiguous_hosts_and_groups() {
        for root in [
            "http://test.invalid",
            "https:///host",
            "https://user@host",
            "https://host/api/v4",
            "https://host/a/../b",
            "https://host?q=1",
        ] {
            assert!(endpoint(root, "org").is_err(), "{root}");
        }
        for group in ["", "../bad", "ab//cd", "bad?token"] {
            assert!(endpoint("https://test.invalid", group).is_err());
        }
        assert_eq!(
            endpoint("https://test.invalid:8443/gitlab/", "org/repo").unwrap(),
            "https://test.invalid:8443/gitlab/api/v4"
        );
    }

    #[test]
    fn pagination_requires_consistent_headers() {
        for (k, v) in [
            ("x-next-page", "1"),
            ("x-next-page", "3"),
            ("x-page", "2"),
            ("link", r#"<https://other.invalid/?page=1>; rel="next""#),
            (
                "link",
                r#"<https://other.invalid/?page=2&page=2>; rel="next""#,
            ),
        ] {
            let mut h = HeaderMap::new();
            h.insert(k, v.parse().unwrap());
            assert!(more(&h, 1, 1).is_err());
        }
        let mut h = HeaderMap::new();
        assert!(more(&h, 1, 100).unwrap());
        h.insert("x-total-pages", "0".parse().unwrap());
        assert!(!more(&h, 1, 0).unwrap());
        h.insert("x-next-page", "2".parse().unwrap());
        assert!(more(&h, 1, 1).is_err());
    }

    // Only the test fixture may substitute a loopback URL for the validated API root.
    fn mock(responses: Vec<(&'static str, &'static str, V)>) -> Result<(Result<V>, Vec<String>)> {
        let socket = TcpListener::bind("127.0.0.1:0")?;
        let api = format!("http://{}/api/v4", socket.local_addr()?);
        let token = "test-only-token";
        let reader = reader(token.into())?;
        let server = std::thread::spawn(move || -> Result<Vec<String>> {
            let mut paths = Vec::new();
            for (status, headers, data) in responses {
                let (mut stream, _) = socket.accept()?;
                let mut lines = BufReader::new(&stream).lines();
                let req = lines.next().unwrap()?;
                assert!(req.starts_with("GET /api/v4/") && !req.contains(token));
                assert!(
                    lines
                        .map_while(Result::ok)
                        .take_while(|l| !l.is_empty())
                        .any(|l| l.to_ascii_lowercase() == format!("private-token: {token}"))
                );
                paths.push(req);
                let body = data.to_string();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )?;
            }
            Ok(paths)
        });
        let result = collect(&reader, &api, "team/sub", "2026-W51", vec![88, 88]);
        Ok((result, server.join().unwrap()?))
    }

    #[test]
    fn guarded_page_checks_permission_before_dispatch() -> Result<()> {
        let mut guard = || -> Result<Duration> { bail!("revoked") };
        let mut r = reader("test".into())?;
        r.guard = Some(std::cell::RefCell::new(&mut guard));
        let err = r.read(&Url::parse("http://127.0.0.1:1/")?).unwrap_err();
        assert_eq!(err.to_string(), "revoked");
        Ok(())
    }

    #[test]
    fn projects_only_required_fields_and_reuses_commit_pages() -> Result<()> {
        let mr = json!({"project_id":5,"iid":12,"author":{"id":19,"name":"private"},
            "draft":false,"merged_at":"2026-12-15T07:00:00+03:00","description":"private"});
        let mut outside = mr.clone();
        outside["merged_at"] = json!("2026-12-21T00:00:00Z");
        let (snapshot, paths) = mock(vec![
            ("200 OK", "X-Next-Page: 2\r\nX-Total: 3\r\n", json!([mr])),
            (
                "200 OK",
                "Link: <https://other.invalid/?page=2>; rel=\"next\"\r\n",
                json!([{"committed_date":"2026-12-15T01:00:00Z"}]),
            ),
            (
                "200 OK",
                "X-Page: 2\r\n",
                json!([{"committed_date":"2026-12-15T03:00:00+03:00"}]),
            ),
            (
                "200 OK",
                "X-Page: 2\r\nX-Total: 3\r\n",
                json!([mr, outside]),
            ),
        ])?;
        let p = snapshot?;
        assert!(paths[0].contains("/groups/team%2Fsub/merge_requests?"));
        assert!(paths[2].contains("/projects/5/merge_requests/12/commits?page=2&"));
        assert!(!p.to_string().contains("private"));
        assert_eq!(p["bot_ids"], json!([88]));
        assert_eq!(list(&p["pages"][1]["items"])?.len(), 1);
        assert_eq!(
            pipeline::evaluate(&p, true)?.1,
            json!({"merged_count":1,"missing_duration_count":0,"avg_hours":4.0})
        );
        Ok(())
    }

    #[test]
    fn retries_same_page_and_accepts_empty_week() -> Result<()> {
        let (out, paths) = mock(vec![
            ("429 Busy", "Retry-After: 0\r\n", json!({})),
            ("200 OK", "X-Total: 0\r\nX-Total-Pages: 0\r\n", json!([])),
        ])?;
        assert_eq!(paths[0], paths[1]);
        assert_eq!(out?["pages"], json!([{"cursor":1,"next":null,"items":[]}]));
        Ok(())
    }

    #[test]
    fn bad_responses_abort_without_leaking_token() -> Result<()> {
        for response in [
            (
                "301 Moved",
                "Location: https://other.invalid/\r\n",
                json!("test-only-token"),
            ),
            ("403 Forbidden", "", json!("test-only-token")),
            ("429 Busy", "Retry-After: 21\r\n", json!({})),
            ("200 OK", "X-Total: 2\r\n", json!([])),
            ("200 OK", "", json!({"data":[]})),
            ("200 OK", "", json!([{"merged_at":"bad"}])),
        ] {
            let (out, _) = mock(vec![response])?;
            assert!(!out.unwrap_err().to_string().contains("test-only-token"));
        }
        Ok(())
    }
}
