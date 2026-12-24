import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

from engine import Factory


@unittest.skipUnless(importlib.util.find_spec("mcp"), "Optional requirements-mcp.txt")
class StdioTest(unittest.IsolatedAsyncioTestCase):
    async def test_real_client_and_local_owner(self):
        from mcp import ClientSession, StdioServerParameters
        from mcp.client.stdio import stdio_client
        with tempfile.TemporaryDirectory() as root:
            server = StdioServerParameters(command=sys.executable,
                args=[str(Path(__file__).with_name("mcp_server.py")), "--home", root])
            async with stdio_client(server) as (reader, writer):
                async with ClientSession(reader, writer) as session:
                    await session.initialize()
                    names = {t.name for t in (await session.list_tools()).tools}
                    self.assertEqual(names, {"start_report","report_status","agent_status","retry_delivery"})
                    args = dict(event_key="first", example="s3", header="Прошло, ч")
                    run = (await session.call_tool("start_report", args)).structuredContent
                    self.assertEqual(run["status"], "waiting")
                    f = Factory(root)
                    f.decide(run["id"], "once")
                    with f.worker():
                        f.tick()
                    data = await session.call_tool("report_status", {"run_id": run["id"]})
                    self.assertEqual(data.structuredContent["status"], "done")
                    self.assertEqual(data.structuredContent["metrics"]["avg_hours"], 6)
                    repeat = await session.call_tool("start_report", args)
                    self.assertEqual(repeat.structuredContent["id"], run["id"])
                    self.assertEqual(len(f.state()["runs"]), 1)
