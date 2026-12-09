import asyncio
from pathlib import Path

import aiohttp
from livekit.plugins.openai.realtime import GPTLiveModel
from livekit.plugins.openai.realtime import gpt_live_types as live

from livekit_phone.updates import CallerUpdate, LiveBrief, update_listener


def test_only_an_active_call_can_queue_an_amendment(tmp_path: Path) -> None:
    async def test() -> None:
        received: list[str] = []
        locator = tmp_path / ".active-call-1"

        async def submit(call_id: str, instruction: str) -> bytes:
            reader, writer = await asyncio.open_unix_connection(locator.readlink())
            request = CallerUpdate(call_id=call_id, instruction=instruction)
            writer.write(request.model_dump_json().encode() + b"\n")
            await writer.drain()
            result = await reader.readline()
            writer.close()
            await writer.wait_closed()
            return result

        async with update_listener(tmp_path, "call-1", received.append):
            endpoint = locator.readlink()
            assert endpoint.parent.stat().st_mode & 0o077 == 0
            assert await submit("other-call", "unrelated") == b""
            assert await submit("call-1", " ") == b""
            assert await submit("call-1", "Proceed once.") == b"queued\n"
            assert received == ["Proceed once."]
        assert not locator.is_symlink()
        assert not endpoint.exists()

    asyncio.run(test())


def test_voice_and_backend_receive_approved_changes_after_reconnect() -> None:
    async def test() -> None:
        async with aiohttp.ClientSession() as http:
            model = GPTLiveModel(api_key="offline-fixture", http_session=http)
            session = model.session()
            session._main_atask.cancel()  # Keep the real SDK channel offline.
            brief = LiveBrief(session, "Original task: inquiry only.")
            try:
                brief.add("Proceed once.")
                brief.add("Proceed once.")
                for replay in (False, True):
                    if replay:
                        brief.on_server_event({"type": "session.started"})
                    backend = await session._msg_ch.recv()
                    voice = await session._msg_ch.recv()
                    assert isinstance(backend, live.SessionUpdateEvent)
                    config = backend.session.delegation.responses
                    assert config is not None and config.instructions is not None
                    assert config.instructions.startswith(
                        "Original task: inquiry only."
                    )
                    assert config.instructions.count("Proceed once.") == 1
                    assert isinstance(voice, live.InstructionsAppendEvent)
                    assert voice.content.endswith("Proceed once.")
                long_change = "Use the following details: " + ("x" * 600)
                brief.add(long_change)
                backend = await session._msg_ch.recv()
                voice = await session._msg_ch.recv()
                assert isinstance(backend, live.SessionUpdateEvent)
                config = backend.session.delegation.responses
                assert config is not None and config.instructions is not None
                assert long_change in config.instructions
                assert isinstance(voice, live.InstructionsAppendEvent)
                assert "Delegate" in voice.content
            finally:
                await session.aclose()
                await model.aclose()

    asyncio.run(test())
