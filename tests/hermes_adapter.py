"""Host-boundary regressions for the installed Hermes plugin (invoked by adapters.test.ts)."""

import io
import json
import runpy
import threading
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

register = runpy.run_path(str(Path(__file__).resolve().parents[1] / "cli/harness/hermes/__init__.py"))["register"]


class Review:
    def __init__(self):
        events = [
            {"event": "open", "url": "http://example.invalid/private"},
            {"event": "feedback", "receipt": "receipt", "text": "comments", "file": "saved"},
        ]
        self.stdout = io.StringIO("".join(json.dumps(event) + "\n" for event in events))
        self.stderr = io.StringIO("")
        self.finished = threading.Event()

    def wait(self):
        self.finished.wait(3)
        return 0

    def poll(self):
        return 0 if self.finished.is_set() else None

    def terminate(self):
        self.finished.set()


class Hermes(unittest.TestCase):
    def setUp(self):
        self.ctx = Mock()
        self.hooks = {}
        self.ctx.register_hook.side_effect = self.hooks.__setitem__
        self.ctx.session_cwd.return_value = "/workspace"
        self.ctx.post_message.return_value.ok = True
        self.ctx.inject_message.return_value = True
        register(self.ctx)
        self.command = self.ctx.register_command.call_args.kwargs["handler"]
        self.review = Review()
        child_processes = patch("subprocess.Popen", return_value=self.review)
        self.spawn = child_processes.start()
        self.addCleanup(child_processes.stop)
        self.addCleanup(self.review.terminate)
        self.addCleanup(self.ctx.on_unload.call_args.args[0])

    def edit(self, sid, path):
        self.hooks["post_tool_call"](
            tool_name="patch", args={"mode": "patch"}, result=json.dumps({"files_modified": [path]}),
            session_id=sid, session_key="",
        )

    def open(self, sid, route=""):
        return self.command("", session_id=sid, session_key=route, platform="telegram", source={"chat_type": "dm"})

    def test_no_cross_chat_edit(self):
        self.edit("other", "/other/repo")
        self.open("new", "route")
        self.assertNotIn("--near", self.spawn.call_args.args[0])
        self.assertEqual(self.spawn.call_args.kwargs["cwd"], "/workspace")

    def test_successful_paths_and_empty_key(self):
        self.edit("mine", "/mine/repo/file")
        self.edit("other", "/other/repo")
        self.hooks["post_tool_call"](tool_name="write_file", args={"path": "wrong"}, session_id="mine",
                                     result={"error": "failed"})
        self.open("mine")
        self.assertEqual(self.spawn.call_args.args[0][-2:], ["--near", "/mine/repo/file"])

    def test_shared_and_unknown_channels(self):
        for source in (SimpleNamespace(chat_type="group"), {"chat_type": "channel"}, None):
            reply = self.command("", source=source, session_id="s", session_key="r", platform="discord")
            self.assertIn("direct message", reply)
        self.spawn.assert_not_called()
        self.ctx.post_message.assert_not_called()

    def test_reset_before_delivery(self):
        notice = threading.Event()
        self.ctx.post_message.return_value.edit.side_effect = lambda _: notice.set()
        self.open("old", "route")
        self.hooks["on_session_reset"](session_key="route", old_session_id="old", session_id="new")
        self.review.finished.set()
        self.assertTrue(notice.wait(2))
        self.ctx.inject_message.assert_not_called()
        self.spawn.assert_called_once()

    def test_help_needs_no_working_directory(self):
        self.ctx.session_cwd.return_value = ""
        self.review.stdout = io.StringIO(json.dumps({"event": "help", "text": "the options"}) + "\n")
        self.review.finished.set()
        self.assertEqual(self.command("help", session_id="mine", session_key="route", platform="telegram",
                                      source={"chat_type": "dm"}), "the options")
        self.assertEqual(self.spawn.call_args.kwargs["cwd"], "/")

    def test_reset_of_another_session_allows_delivery(self):
        ack = threading.Event()
        def spawn(argv, **_kwargs):
            if argv[1:] == ["hook", "delivered", "receipt"]:
                ack.set()
            return self.review
        self.spawn.side_effect = spawn
        self.open("mine", "route")
        self.hooks["on_session_reset"](session_key="other", old_session_id="theirs", session_id="new")
        self.review.finished.set()
        self.assertTrue(ack.wait(2))
        self.ctx.inject_message.assert_called_once_with("comments", role="user", session_key="route")


if __name__ == "__main__":
    unittest.main()
