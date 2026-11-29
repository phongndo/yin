"""Hermes Agent's `/patch`, written by `patchr install`: runs `patchr review`
beside the session instead of inside a model turn, then injects the feedback
as the user's message.
"""

from __future__ import annotations

import atexit
import json
import logging
import os
import re
import shlex
import subprocess
import threading
from pathlib import Path
from typing import Any

PATCHR = "patchr"  # install writes the binary's full path here
# What `patchr review` says on stderr when a review passed: nothing is sent, so no turn starts.
PASSED = "The review passed."
_OPEN_RE = re.compile(r"Patch is open at (\S+)\s")
_EDIT_TOOLS = {"write_file", "patch"}
_logger = logging.getLogger("patch")


def _edited_path(result: Any, args: Any) -> str | None:
    if isinstance(result, str):
        try:
            result = json.loads(result)
        except ValueError:
            return None
    if not isinstance(result, dict) or result.get("error") or result.get("status") == "error":
        return None
    if result.get("success") is False or result.get("no_change"):
        return None
    paths = result.get("files_modified")
    if isinstance(paths, list):
        return next((p for p in reversed(paths) if isinstance(p, str) and p.strip()), None)
    # Older single-file tool results lack files_modified.
    path = result.get("resolved_path") or (args.get("path") if isinstance(args, dict) else None)
    return path if isinstance(path, str) and path.strip() else None


def register(ctx: Any) -> None:
    lock = threading.Lock()
    open_runs: dict[tuple[str, str], dict[str, Any]] = {}
    last_edited: dict[tuple[str, str], tuple[str, str]] = {}

    def session_cwd() -> str:
        try:
            return str(ctx.session_cwd() or "")
        except Exception:
            return ""

    def on_post_tool_call(
        tool_name: str = "",
        args: Any = None,
        result: Any = "",
        session_id: str = "",
        session_key: str = "",
        status: str = "",
        **_kwargs: Any,
    ) -> None:
        if tool_name not in _EDIT_TOOLS or status == "error":
            return
        path = _edited_path(result, args)
        if not path:
            return
        resolved = Path(path).expanduser()
        if not resolved.is_absolute():
            cwd = session_cwd()
            if not cwd:
                return
            resolved = Path(cwd, resolved).resolve()
        # A route can survive /new. Prefer the conversation ID whenever Hermes has one.
        with lock:
            for kind, value in (("id", session_id), ("key", session_key)):
                if value:
                    last_edited[(kind, value)] = (session_id, str(resolved))
            while len(last_edited) > 64:
                del last_edited[next(iter(last_edited))]

    def reopen(url: str) -> None:
        try:
            subprocess.Popen(
                [PATCHR, "hook", "reopen", url],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except OSError:
            pass

    def edit_notice(handle: Any, text: str) -> None:
        if handle is not None and getattr(handle, "ok", False):
            try:
                handle.edit(text)
            except Exception:
                pass

    def set_notice(run: dict[str, Any], text: str) -> None:
        with lock:
            run["done_notice"] = text
            handle = run.get("handle")
        edit_notice(handle, text)

    def deliver(key: tuple[str, str], run: dict[str, Any], output: str) -> None:
        kept = ""
        try:
            payload = json.loads(output)
            receipt = payload["receipt"]
            text = payload["text"]
            saved = payload.get("file")
            kept = f" It is kept in {saved}." if saved else ""
            session_key, _ = key
            with lock:
                if open_runs.get(key) is not run or run.get("expired"):
                    return
                if not session_key and run["platform"] != "cli":
                    raise ValueError("Hermes supplied no route to the original session")
                accepted = ctx.inject_message(text, role="user", session_key=session_key or None)
            if accepted:
                try:
                    subprocess.Popen(
                        [PATCHR, "hook", "delivered", receipt],
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                except OSError:
                    pass
                return
            hint = (
                " In TUI/Desktop/gateway sessions, set"
                " plugins.entries.patch.allow_gateway_injection: true in ~/.hermes/config.yaml."
                if session_key
                else ""
            )
            message = f"Your feedback was not sent.{kept}{hint}"
        except Exception as exc:
            message = f"Your feedback was not sent ({exc}).{kept}"
        set_notice(run, message)
        _logger.warning("patch: %s", message)

    def handle_patch(
        raw_args: str,
        *,
        session_id: str = "",
        session_key: str = "",
        source: Any = None,
        platform: str = "",
        **_kwargs: Any,
    ) -> str | None:
        # post_message, a command reply and a reopened link all reach the calling chat.
        # Only a confirmed DM or a local client may see the credential.
        chat_type = source.get("chat_type") if isinstance(source, dict) else getattr(source, "chat_type", None)
        if source is not None:
            private = chat_type == "dm"
        else:
            private = platform in {"cli", "tui", "desktop", "local", "acp"}
        if not private:
            return "Open Patch in a direct message or a local Hermes session."
        if not session_id and not session_key:
            return "Open a Hermes session before starting a Patch review."

        key = (session_key, session_id)
        opened = threading.Event()
        run: dict[str, Any] = {"proc": None, "url": "", "error": "", "handle": None, "platform": platform}
        with lock:
            current = open_runs.get(key)
            edit = last_edited.get(("id", session_id)) if session_id else None
            if edit is None and session_key:
                edit = last_edited.get(("key", session_key))
            near = edit[1] if edit and (not session_id or not edit[0] or edit[0] == session_id) else None
            if current is None:
                if session_key and session_id:
                    for (route, sid), pending in open_runs.items():
                        if route == session_key and sid != session_id:
                            pending["expired"] = True
                open_runs[key] = run
        if current is not None:
            if current.get("expired"):
                return "This review belongs to a session that ended. Run /patch in the new conversation."
            url = current["url"]
            if url:
                reopen(url)
                return f"Patch is already open at {url}"
            return "Patch is already opening."

        argv = [PATCHR, "review", "--typed", raw_args]
        if near:
            argv.extend(["--near", near])
        cwd = session_cwd()
        if not cwd:
            # A gateway's process cwd belongs to no chat. Let patchr interpret an
            # explicit absolute directory and resolve --near from a neutral cwd.
            try:
                first = next(iter(shlex.split(raw_args)), "")
            except ValueError:
                first = ""
            if not near and not (first and os.path.isabs(os.path.expanduser(first))):
                with lock:
                    open_runs.pop(key, None)
                return "This session has no working directory. Use /patch /absolute/path/to/repository."
            cwd = os.path.abspath(os.sep)

        try:
            proc = subprocess.Popen(
                argv,
                cwd=cwd,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
            )
        except OSError as exc:
            with lock:
                if open_runs.get(key) is run:
                    open_runs.pop(key, None)
            return f"Could not run {PATCHR}: {exc}"

        run["proc"] = proc
        stdout_chunks: list[str] = []
        stderr_chunks: list[str] = []

        def read_stdout() -> None:
            assert proc.stdout is not None
            try:
                for chunk in iter(lambda: proc.stdout.read(8192), ""):
                    stdout_chunks.append(chunk)
            finally:
                proc.stdout.close()

        def read_stderr() -> None:
            assert proc.stderr is not None
            buf = ""
            try:
                for line in proc.stderr:
                    stderr_chunks.append(line)
                    buf += line
                    if not run["url"]:
                        match = _OPEN_RE.search(buf)
                        if match:
                            run["url"] = match.group(1)
                            opened.set()
            finally:
                proc.stderr.close()

        out_thread = threading.Thread(target=read_stdout, daemon=True)
        err_thread = threading.Thread(target=read_stderr, daemon=True)
        out_thread.start()
        err_thread.start()

        def watch() -> None:
            code = proc.wait()
            out_thread.join()
            err_thread.join()
            stdout_text = "".join(stdout_chunks)
            stderr_text = "".join(stderr_chunks)
            failure = ""
            if code != 0:
                failure = stderr_text.strip() or f"patchr ended with {code}."
            if not run["url"] and failure:
                run["error"] = failure
            opened.set()
            try:
                with lock:
                    active = open_runs.get(key) is run and not run.get("expired")
                if not active:
                    set_notice(run, "This Hermes session ended. Patch feedback was not sent.")
                elif failure and run["url"]:
                    set_notice(run, failure)
                elif not failure and stdout_text.strip():
                    deliver(key, run, stdout_text)
                elif not failure and run["url"]:
                    set_notice(run, PASSED if PASSED in stderr_text else "Patch closed without feedback.")
            finally:
                with lock:
                    if open_runs.get(key) is run:
                        open_runs.pop(key, None)

        threading.Thread(target=watch, daemon=True).start()

        if not opened.wait(timeout=15.0):
            with lock:
                if open_runs.get(key) is run:
                    open_runs.pop(key, None)
            try:
                proc.terminate()
            except OSError:
                pass
            return "patchr: the review did not open."

        if run["error"] and not run["url"]:
            return run["error"]
        url = run["url"]
        if not url:
            return "Patch closed without feedback."

        # On gateway surfaces (TUI/Desktop/messengers), post an editable notice so
        # completion or delivery errors update it in place.
        post_fn = getattr(ctx, "post_message", None)
        if callable(post_fn):
            try:
                handle = post_fn(f"Patch is open at {url}")
                if getattr(handle, "ok", False):
                    with lock:
                        run["handle"] = handle
                        finished = run.get("done_notice")
                    if finished:
                        edit_notice(handle, finished)
                    return None
            except Exception:
                pass
        return f"Patch is open at {url}"

    def expire(old_id: str, route: str, platform: str) -> None:
        with lock:
            last_edited.pop(("id", old_id), None)
            last_edited.pop(("key", route), None)
            for (key, sid), run in open_runs.items():
                if old_id and sid:
                    matches = sid == old_id
                elif route:
                    matches = route == key
                else:
                    # Classic Hermes has one REPL and may reset before it has an agent ID.
                    matches = platform == run["platform"] == "cli"
                if matches:
                    run["expired"] = True

    def on_finalize(session_id: str = "", session_key: str = "", platform: str = "", **_kwargs: Any) -> None:
        expire(session_id, session_key, platform)

    def on_reset(old_session_id: str = "", session_key: str = "", platform: str = "", **_kwargs: Any) -> None:
        expire(old_session_id, session_key, platform)

    def cleanup() -> None:
        with lock:
            runs = list(open_runs.values())
            open_runs.clear()
        for run in runs:
            proc = run.get("proc")
            if proc is not None and proc.poll() is None:
                try:
                    proc.terminate()
                except OSError:
                    pass

    ctx.register_hook("post_tool_call", on_post_tool_call)
    ctx.register_hook("on_session_finalize", on_finalize)
    ctx.register_hook("on_session_reset", on_reset)
    ctx.register_command(
        "patch",
        handler=handle_patch,
        description="Review the current changes in Patch, a browser diff viewer",
        args_hint="[directory] [--base ref]",
    )
    if hasattr(ctx, "on_unload"):
        ctx.on_unload(cleanup)
    atexit.register(cleanup)
