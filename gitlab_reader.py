"""Read-only GitLab REST v4 export. Only the CLI supplies the trusted origin."""
from contextlib import closing
from datetime import datetime, timedelta, timezone
from http.client import HTTPSConnection, HTTPException, IncompleteRead
import json
import re
import ssl
import time
from urllib.parse import parse_qs, quote, urlencode, urlsplit

MAX_PAGES = 100
PER_PAGE = 100
MAX_BYTES = 32 * 1024 * 1024
PAGING_ERROR = "GitLab: разрыв или повтор пагинации."
SCHEMA_ERROR = "GitLab: неверная схема ответа."


def _read(conn, path, token):
    # HTTPSConnection never follows Location. Avoid including even error bodies
    # in exceptions, since GitLab and proxies can return sensitive information.
    for attempt in range(3):
        wait = 2 ** attempt
        try:
            conn.request("GET", path, headers={"PRIVATE-TOKEN": token, "Accept": "application/json"})
            with conn.getresponse() as response:
                status = response.status
                if status == 200:
                    raw = response.read(MAX_BYTES + 1)
                    if len(raw) > MAX_BYTES:
                        raise ValueError("GitLab: страница превышает лимит 32 МиБ.")
                    if response.length:
                        raise IncompleteRead(raw)
                    try:
                        data = json.loads(raw)
                    except (ValueError, RecursionError):
                        raise ValueError("GitLab: неверный JSON.") from None
                    if not isinstance(data, list) or not all(isinstance(x, dict) for x in data):
                        raise ValueError(SCHEMA_ERROR)
                    return data, response.headers
                error = f"GitLab: HTTP {status}."
                if status not in (408, 429, 500, 502, 503, 504):
                    raise ValueError(error)
                delay = response.getheader("Retry-After")
                if delay:
                    if not re.fullmatch(r"[0-9]{1,2}", delay) or int(delay) > 20:
                        raise ValueError(error + " Повторите выгрузку позднее.")
                    wait = max(wait, int(delay))
        except ssl.SSLError:
            raise ValueError("GitLab: ошибка TLS.") from None
        except (OSError, HTTPException):
            error = "GitLab: ошибка соединения."
        conn.close()
        if attempt == 2:
            raise ValueError(error + " Исчерпаны попытки чтения.")
        time.sleep(wait)


def _more(headers, page, size):
    if headers.get("X-Page", str(page)) != str(page):
        raise ValueError(PAGING_ERROR)
    nxt = headers.get("X-Next-Page")
    # Use only the cursor. Neither authority, path nor filters are taken from Link.
    links = re.findall(r'<([^>]+)>\s*;\s*rel="?next"?', headers.get("Link", ""), re.I)
    if links:
        try:
            linked = parse_qs(urlsplit(links[0]).query).get("page")
        except ValueError:
            raise ValueError(PAGING_ERROR) from None
        if len(links) != 1 or linked != [str(page + 1)] or nxt == "":
            raise ValueError(PAGING_ERROR)
        if nxt is None:
            nxt = str(page + 1)
    if nxt and nxt != str(page + 1):
        raise ValueError(PAGING_ERROR)
    total_pages = headers.get("X-Total-Pages")
    if total_pages:
        if not re.fullmatch("[0-9]{1,9}", total_pages):
            raise ValueError(PAGING_ERROR)
        last = max(1, int(total_pages))
        if last < page or (nxt is not None and bool(nxt) != (page < last)):
            raise ValueError(PAGING_ERROR)
        return page < last
    # Without metadata a full page cannot prove that the result is complete.
    return bool(nxt) if nxt is not None else size >= PER_PAGE


def _pages(conn, token, endpoint, **filters):
    count, total = 0, None
    for page in range(1, MAX_PAGES + 1):
        params = urlencode(dict(filters, page=page, per_page=PER_PAGE))
        data, headers = _read(conn, f"{endpoint}?{params}", token)
        count += len(data)
        reported = headers.get("X-Total")
        if reported:
            if not re.fullmatch("[0-9]{1,12}", reported) or total not in (None, int(reported)):
                raise ValueError(PAGING_ERROR)
            total = int(reported)
        more = _more(headers, page, len(data))
        if (more and not data) or (total is not None and (count > total or more != (count < total))):
            raise ValueError(PAGING_ERROR)
        yield page, data, page + 1 if more else None
        if not more:
            return
    raise ValueError(f"GitLab: превышен предел в {MAX_PAGES} страниц.")


def _id(value):
    if type(value) is not int or not 1 <= value < 10**15:
        raise ValueError(SCHEMA_ERROR)
    return value


def _utc(value):
    try:
        dt = datetime.fromisoformat(value)
        if dt.tzinfo is None:
            raise ValueError
        return dt.astimezone(timezone.utc)
    except (ValueError, TypeError, OverflowError):
        raise ValueError("GitLab: некорректная дата или отсутствует часовой пояс.") from None


def _iso(dt):
    return dt.isoformat().replace("+00:00", "Z")


def _first_commit(conn, token, path):
    first = None
    missing = False
    for _, commits, _ in _pages(conn, token, path):
        for commit in commits:
            if "committed_date" not in commit:
                raise ValueError(SCHEMA_ERROR)
            if commit["committed_date"] is None:
                # With an unknown date even the earliest known one may be wrong.
                missing = True
                continue
            dt = _utc(commit["committed_date"])
            if first is None or dt < first:
                first = dt
    return _iso(first) if first and not missing else None


def fetch(base_url: str, group: str, period: str, token: str, bot_ids: set[int]) -> dict:
    """Collect a complete weekly input or fail. Empty commit lists yield unknown duration."""
    origin = urlsplit(base_url)
    root = origin.path.rstrip("/")
    if (origin.scheme != "https" or not origin.hostname or origin.username is not None
            or origin.query or origin.fragment or re.search(r"[\s\\]", base_url)
            or not re.fullmatch(r"[/A-Za-z0-9_.-]*", root)
            or set(root.split("/")) & {".", ".."} or root.endswith("/api/v4")):
        raise ValueError("Укажите корневой HTTPS-адрес GitLab без /api/v4 и учётных данных.")
    if not token or not re.fullmatch(r"[!-~]+", token):
        raise ValueError("Отсутствует или некорректен токен GitLab.")
    if (not re.fullmatch(r"[A-Za-z0-9_./-]+", group)
            or set(group.split("/")) & {"", ".", ".."}):
        raise ValueError("Укажите путь группы GitLab или числовой ID.")
    bots = sorted(_id(x) for x in bot_ids)
    try:
        if not re.fullmatch(r"[0-9]{4}-W[0-9]{2}", period):
            raise ValueError
        start = datetime.fromisocalendar(int(period[:4]), int(period[-2:]), 1).replace(tzinfo=timezone.utc)
        end = start + timedelta(days=7)
    except (ValueError, OverflowError):
        raise ValueError("Ожидается ISO-неделя, например 2026-W51.") from None

    api = root + "/api/v4"
    endpoint = f"{api}/groups/{quote(group, safe='')}/merge_requests"
    pages, commits = [], {}
    with closing(HTTPSConnection(origin.hostname, origin.port, timeout=20)) as conn:
        listing = _pages(conn, token, endpoint, state="merged", scope="all", non_archived="false",
                         merged_after=_iso(start), merged_before=_iso(end), sort="asc")
        for cursor, batch, nxt in listing:
            items = []
            for mr in batch:
                merged = _utc(mr.get("merged_at"))
                # GitLab's upper bound is inclusive. Our week is half-open.
                if not start <= merged < end:
                    continue
                project, iid = _id(mr.get("project_id")), _id(mr.get("iid"))
                if not isinstance(mr.get("author"), dict) or type(mr.get("draft")) is not bool:
                    raise ValueError(SCHEMA_ERROR)
                author = _id(mr["author"].get("id"))
                key = project, iid
                if key not in commits:
                    path = f"{api}/projects/{project}/merge_requests/{iid}/commits"
                    commits[key] = _first_commit(conn, token, path)
                items.append(dict(project_id=project, iid=iid, draft=mr["draft"], author={"id": author},
                                  first_commit_at=commits[key], merged_at=_iso(merged)))
            pages.append(dict(cursor=cursor, next=nxt, items=items))
    return dict(source="gitlab", period=period, bot_ids=bots, pages=pages)
