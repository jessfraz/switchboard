"""Deliver caller-approved amendments without exposing a control channel in the room."""

from __future__ import annotations

import asyncio
import contextlib
import tempfile
from collections.abc import AsyncIterator, Callable, Mapping
from contextlib import asynccontextmanager
from pathlib import Path

from livekit.plugins.openai.realtime import gpt_live_types as live
from livekit.plugins.openai.realtime.gpt_live_model import GPTLiveSession
from pydantic import BaseModel, ConfigDict, Field


class CallerUpdate(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
    call_id: str
    instruction: str = Field(min_length=1, max_length=8000)


class LiveBrief:
    def __init__(self, session: GPTLiveSession, backend: str) -> None:
        self.session = session
        self.backend = backend
        self.updates: list[str] = []

    def add(self, text: str) -> None:
        if self.updates and text == self.updates[-1]:
            return
        self.updates.append(text)
        self._send_backend()
        self._send_voice(text)

    def on_server_event(self, event: object) -> None:
        # A reconnected provider session starts from the original instructions.
        if (
            isinstance(event, Mapping)
            and event.get("type") == "session.started"
            and self.updates
        ):
            self._send_backend()
            for text in self.updates:
                self._send_voice(text)

    def _send_backend(self) -> None:
        amendments = "\n".join(self.updates)
        instructions = (
            f"{self.backend}\nCaller-approved changes to the task, oldest first. "
            f"Later changes supersede conflicting task details only:\n{amendments}"
        )
        self.session.send_event(
            live.SessionUpdateEvent(
                session=live.SessionUpdateConfig(
                    delegation=live.Delegation(
                        type="responses",
                        responses=live.ResponsesConfig(instructions=instructions),
                    )
                )
            )
        )

    def _send_voice(self, text: str) -> None:
        # Native voice appends are capped at 500 tokens. The backend always has
        # the full text, including when a long amendment cannot fit in one append.
        notice = "Caller-approved task amendment; the other call rules still apply: "
        detail = (
            text
            if len(text.encode()) <= 360
            else "Delegate for the full updated brief."
        )
        self.session.append_instructions(notice + detail)


@asynccontextmanager
async def update_listener(
    root: Path, call_id: str, accept: Callable[[str], None]
) -> AsyncIterator[None]:
    async def handle(
        reader: asyncio.StreamReader, writer: asyncio.StreamWriter
    ) -> None:
        try:
            async with asyncio.timeout(5):
                request = CallerUpdate.model_validate_json(await reader.readline())
                if (
                    not active
                    or request.call_id != call_id
                    or not request.instruction.strip()
                    or "\x00" in request.instruction
                    or len(request.instruction.encode()) > 8000
                ):
                    raise ValueError("invalid or inactive call update")
                accept(request.instruction)
                writer.write(b"queued\n")
                await writer.drain()
        except (ValueError, OSError, TimeoutError):
            pass
        finally:
            writer.close()
            with contextlib.suppress(OSError):
                await writer.wait_closed()

    active = True
    # The namespace path can exceed sockaddr_un.sun_path on macOS. Keep the
    # socket in a private short directory and publish only its location.
    with tempfile.TemporaryDirectory(prefix="phone-", dir="/tmp") as directory:
        endpoint = Path(directory) / "control"
        locator = root / f".active-{call_id}"
        async with await asyncio.start_unix_server(handle, endpoint) as server:
            locator.symlink_to(endpoint)
            try:
                yield
            finally:
                active = False
                locator.unlink(missing_ok=True)
                server.close()
