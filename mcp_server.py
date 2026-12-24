"""Optional stdio adapter for local harnesses. No tools for granting permissions."""
import argparse
import os
from pathlib import Path
from typing import Any, Literal

from mcp.server.fastmcp import FastMCP

from engine import Conflict, Factory, load
from releases import read_example


def create_server(home):
    factory = Factory(home)
    mcp = FastMCP("Agent Fabric", log_level="WARNING")

    def get_run(rid):
        with factory.tx(False) as db:
            run = load(db, rid)
        # Keep snapshot contents, free-form fields and filesystem paths out of tool results.
        return {key: run[key] for key in ("id", "status", "step", "version", "source",
                                         "metrics", "output_hash", "deadline")}

    def process(rid):
        try:
            with factory.worker():
                while factory.tick():
                    pass
        except Conflict:
            # When the web service is online its worker owns the queue.
            pass
        return get_run(rid)

    @mcp.tool()
    def agent_status() -> dict[str, Any]:
        """Get the active weekly-report version and IDs of up to 10 latest runs."""
        state = factory.state()
        active = next(v for v in state["releases"] if v["version"] == state["active"])
        return dict(version=state["active"], exclude_bots=active["exclude_bots"],
                    recent=[{"id": r["id"], "status": r["status"]} for r in state["runs"][:10]])

    @mcp.tool()
    def start_report(event_key: str, example: Literal["gitlab", "s3", "empty"] | None = None,
                     payload: dict | None = None, header: str | None = None,
                     mode: Literal["ask", "auto"] = "ask") -> dict[str, Any]:
        """Run weekly-report with one example OR an inline JSON snapshot. Reuse event_key for retries.
        A waiting run requires a decision by the owner in the local UI or CLI."""
        if (example is None) == (payload is None) or not event_key.strip():
            raise ValueError("Нужны ключ события и ровно один вход")
        return process(factory.enqueue(read_example(example) if example else payload,
                                       mode, header, "mcp:" + event_key))

    @mcp.tool()
    def report_status(run_id: str) -> dict[str, Any]:
        """Get progress, aggregate metrics, output hash and any decision deadline."""
        return get_run(run_id)

    @mcp.tool()
    def retry_delivery(run_id: str) -> dict[str, Any]:
        """Retry only unconfirmed local deliveries for a partial run without recalculation."""
        factory.retry(run_id)
        return process(run_id)

    return mcp


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument("--home", required=True, type=Path)
    create_server(parser.parse_args().home).run(transport="stdio")
