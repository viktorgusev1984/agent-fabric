"""GitLab contract tests. Mock the HTTP connection, never credentials or a live server."""
from contextlib import nullcontext
from email.message import Message
from http.client import RemoteDisconnected
import json
import ssl
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import gitlab_reader as reader


TOKEN = "test-only-private-token"
MR = dict(project_id=5, iid=12, author=dict(id=19, name="sensitive"),
          draft=False, merged_at="2026-12-15T07:00:00+03:00", description="sensitive")


class Response:
    def __init__(self, data, status=200, **headers):
        self.body = json.dumps(data).encode()
        self.status, self.length = status, None
        self.headers = Message()
        for key, value in headers.items():
            self.headers[key.replace("_", "-")] = str(value)

    def getheader(self, key):
        return self.headers.get(key)

    def read(self, n):
        return self.body[:n]


def response(data, status=200, **headers):
    return nullcontext(Response(data, status, **headers))


class GitLabReaderTest(unittest.TestCase):
    def setUp(self):
        self.https = self.enterContext(patch.object(reader, "HTTPSConnection"))
        self.sleep = self.enterContext(patch.object(reader.time, "sleep"))
        self.conn = self.https.return_value

    def fetch(self, *events, **override):
        self.conn.getresponse.side_effect = events
        args = dict(base_url="https://git.example.test:8443/gitlab/", group="team/subgroup",
                    period="2026-W51", token=TOKEN, bot_ids={88})
        args.update(override)
        return reader.fetch(**args)

    def test_group_and_commit_pages_utc_projection_and_boundary(self):
        batch = self.fetch(
            response([MR], X_Page=1, X_Next_Page=2, X_Total=3),
            response([dict(committed_date="2026-12-15T01:00:00Z", message="sensitive")],
                     Link='<https://other.invalid/?page=2>; rel="next"'),
            response([dict(committed_date="2026-12-15T03:00:00+03:00")], X_Page=2),
            response([dict(MR, iid=13, author=dict(id=88)),
                      dict(MR, iid=14, merged_at="2026-12-21T00:00:00Z")],
                     X_Page=2, X_Total=3, X_Next_Page=""),
            response([]),
        )
        self.https.assert_called_once_with("git.example.test", 8443, timeout=20)
        self.assertNotIn(TOKEN, json.dumps(batch))
        self.assertNotIn("sensitive", json.dumps(batch))
        self.assertEqual(batch["bot_ids"], [88])
        self.assertEqual(len(batch["pages"]), 2)
        first, second = batch["pages"]
        self.assertEqual(first["next"], 2)
        self.assertEqual(first["items"][0]["first_commit_at"], "2026-12-15T00:00:00Z")
        self.assertEqual(first["items"][0]["merged_at"], "2026-12-15T04:00:00Z")
        self.assertIsNone(second["next"])
        self.assertIsNone(second["items"][0]["first_commit_at"])
        self.assertEqual(len(second["items"]), 1)
        requests = self.conn.request.call_args_list
        self.assertEqual(len(requests), 5)
        for call in requests:
            method, path = call.args
            self.assertEqual(method, "GET")
            self.assertTrue(path.startswith("/gitlab/api/v4/"))
            self.assertNotIn(TOKEN, path)
            self.assertEqual(call.kwargs["headers"]["PRIVATE-TOKEN"], TOKEN)
        self.assertIn("/groups/team%2Fsubgroup/merge_requests?", requests[0].args[1])
        self.assertIn("/projects/5/merge_requests/12/commits?", requests[2].args[1])
        self.assertIn("page=2&", requests[2].args[1])
        filters = parse_qs(urlsplit(requests[0].args[1]).query)
        self.assertEqual(filters["merged_after"], ["2026-12-14T00:00:00Z"])
        self.assertEqual(filters["merged_before"], ["2026-12-21T00:00:00Z"])
        self.assertEqual(filters["state"], ["merged"])

    def test_retries_preserve_requested_page(self):
        self.fetch(RemoteDisconnected(), response({}, 429, Retry_After=4), response([]))
        calls = self.conn.request.call_args_list
        self.assertEqual(len(calls), 3)
        self.assertEqual(calls, [calls[0]] * 3)
        self.sleep.assert_called_with(4)

    def test_no_partial_output_after_last_retry(self):
        with self.assertRaisesRegex(ValueError, "Исчерпаны"):
            self.fetch(response([MR]), response({}, 503), TimeoutError(), TimeoutError())
        self.assertEqual(self.conn.request.call_count, 4)

    def test_refuse_redirect_access_denied_and_bad_tls(self):
        for event in (response(TOKEN, 301, Location="https://other.invalid"),
                      response(TOKEN, 403), ssl.SSLCertVerificationError(TOKEN)):
            with self.subTest(event=event), self.assertRaises(ValueError) as err:
                self.fetch(event)
            self.assertNotIn(TOKEN, str(err.exception))
            self.conn.request.assert_called_once()
            self.conn.reset_mock()
        self.sleep.assert_not_called()

    def test_invalid_configuration_precedes_network(self):
        for bad in (dict(period="2026-W61"), dict(group="../bad"), dict(token="a\nb"),
                    dict(base_url="http://git.example.test"), dict(bot_ids={True}),
                    dict(base_url="https://user@other.invalid")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.fetch(**bad)
        self.https.assert_not_called()

    def test_pagination_loop_gap_and_missing_items(self):
        for bad in (dict(X_Next_Page=1), dict(X_Next_Page=3), dict(X_Page=2), dict(X_Total=2),
                    dict(Link='<https://git.example.test?page=1>; rel="next"')):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "пагинации"):
                self.fetch(response([MR], **bad))
        with patch.object(reader, "MAX_PAGES", 1), self.assertRaisesRegex(ValueError, "предел"):
            self.fetch(response([MR], X_Next_Page=2), response([]))

    def test_schema_or_commits_failure_aborts_entire_export(self):
        for events in ((response({"data": []}),), (response([dict(MR, draft="false")]),),
                       (response([MR]), response([{"committed_date": "2026-12-15"}])),
                       (response([MR]), response({}, 404))):
            with self.subTest(events=events), self.assertRaises(ValueError):
                self.fetch(*events)

    def test_empty_week(self):
        result = self.fetch(response([], X_Total=0, X_Total_Pages=0, X_Next_Page=""))
        self.assertEqual(result["pages"], [{"cursor": 1, "next": None, "items": []}])

    def test_pipeline_contract(self):
        from pipeline import calculate, normalize

        known = dict(committed_date="2026-12-15T00:00:00Z")
        snapshot = self.fetch(response([MR, dict(MR, iid=13), dict(MR, iid=14, author=dict(id=88))]),
                              response([known]), response([known, dict(committed_date=None)]),
                              response([]))
        _, metrics = calculate(normalize(json.loads(json.dumps(snapshot))))
        self.assertEqual(metrics, dict(merged_count=2, missing_duration_count=1, avg_hours=4.0))


if __name__ == "__main__":
    unittest.main()
