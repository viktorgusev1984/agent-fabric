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

    async def test_learn_from_stdio_observation(self):
        from mcp import ClientSession, StdioServerParameters
        from mcp.client.stdio import stdio_client
        from learning import learn
        from test_learning import journal, user, TASK, TOOL

        with tempfile.TemporaryDirectory() as root:
            server = StdioServerParameters(command=sys.executable,
                args=[str(Path(__file__).with_name("mcp_server.py")), "--home", root])
            async with stdio_client(server) as (reader, writer):
                async with ClientSession(reader, writer) as session:
                    await session.initialize()
                    args = dict(event_key="observed", example="gitlab")
                    result = await session.call_tool("start_report", args)
                    self.assertFalse(result.isError)
                    self.assertEqual(result.structuredContent["status"], "done")
                    call = dict(id='m1', name=TOOL, args=args)
                    response = dict(id='m1', name=TOOL, response={'output': result.content[0].text})
                    transcript = journal(user(TASK + ' Колонку назови «Время до слияния, ч».'),
                        dict(type='assistant',message=dict(parts=[dict(functionCall=call)])),
                        dict(type='tool_result',message=dict(parts=[dict(functionResponse=response)])))
                    factory = Factory(root)
                    review = learn(factory, transcript)
                    self.assertEqual(review['source']['verified_reports'], 1)
                    learn(factory, transcript, approve=review['approval'])
                    next_run = await session.call_tool("start_report", dict(event_key="second", example="s3"))
                    self.assertEqual(next_run.structuredContent['version'], 2)
                    self.assertEqual(next_run.structuredContent['status'], 'done')
                    self.assertEqual(factory.state()['runs'][0]['header'], 'Время до слияния, ч')
