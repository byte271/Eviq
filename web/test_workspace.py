"""Desktop regression: cargo build --locked, then python web/test_workspace.py.

Requires Playwright for Python and Chromium. Set CHROME_CDP_URL to reuse Chrome.
"""

import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from playwright.sync_api import expect, sync_playwright


def call(name, **args):
    return [{"type": "tool_use", "id": name, "name": name, "input": args}]


class WorkspaceTest(unittest.TestCase):
    def test_decision_replay_and_file_review(self):
        binary = Path(__file__).resolve().parents[1] / "target/debug/eviq"
        with tempfile.TemporaryDirectory() as tmp, sync_playwright() as pw:
            root = Path(tmp)
            ws = root / "Atlas"
            ws.mkdir()
            script = root / "turns.json"
            script.write_text(json.dumps([
                call("write", path="notes.md", content="Ready for review.\n"),
                call("shell", command="echo reviewed >> review.log"),
                call("ask", questions=[{"question": "Who should review?", "options": ["Maintainer", "Author"]}]),
                [{"type": "text", "text": "Review complete."}],
            ]))
            server = subprocess.Popen(
                [binary, "-C", ws, "--script", script, "serve", "--port", "0", "--allow-sleep"],
                env={**os.environ, "EVIQ_CONFIG_DIR": str(root / "config"), "EVIQ_DATA_DIR": str(root / "data")},
                stdout=subprocess.PIPE, text=True,
            )
            try:
                url = re.search(r"http://127\.0\.0\.1:\d+/", server.stdout.readline()).group()
                endpoint = os.environ.get("CHROME_CDP_URL")
                browser = pw.chromium.connect_over_cdp(endpoint) if endpoint else pw.chromium.launch()
                context = browser.new_context(viewport={"width": 1280, "height": 820}, reduced_motion="reduce")
                try:
                    page = context.new_page()
                    errors = []
                    page.on("pageerror", lambda e: errors.append(str(e)))
                    page.goto(url)
                    page.locator("#token").fill((root / "config/remote.token").read_text().strip())
                    page.locator("#connect-form button").click()
                    expect(page.locator("#input")).to_be_focused()
                    page.locator("#input").fill("Prepare the file for review")
                    page.locator("#model-btn").click()
                    expect(page.locator(".item[aria-current=true]")).to_be_focused()
                    page.locator("#model-input").press("Enter")
                    expect(page.locator("#status-text")).to_have_text("Idle")
                    page.keyboard.press("Escape")
                    expect(page.locator("#model-btn")).to_be_focused()
                    expect(page.locator("#input")).to_have_value("Prepare the file for review")
                    page.locator("#send").click()
                    allow = page.get_by_role("button", name="Allow once")
                    expect(allow).to_be_visible()
                    page.reload(wait_until="domcontentloaded")
                    expect(allow).to_have_count(1)
                    expect(page.locator("#requests button")).to_have_count(1)
                    page.locator("#changes").get_by_text("View edit").click()
                    expect(page.locator("#changes pre")).to_contain_text("+Ready for review.")
                    page.set_viewport_size({"width": 390, "height": 844})
                    page.locator("#requests button").click()
                    expect(page.locator("#review")).to_be_hidden()
                    self.assertTrue(page.evaluate("document.documentElement.scrollWidth <= document.documentElement.clientWidth"))
                    allow.click()
                    page.get_by_role("button", name="Maintainer").click()
                    page.get_by_role("button", name="Answer", exact=True).click()
                    expect(page.locator("#log")).to_contain_text("Review complete.")
                    expect(page.locator("#status-text")).to_have_text("Idle")
                    expect(page.locator("#requests button")).to_have_count(0)
                    self.assertEqual((ws / "notes.md").read_text(), "Ready for review.\n")
                    self.assertEqual((ws / "review.log").read_text(), "reviewed\n")
                    self.assertEqual(errors, [])
                finally:
                    context.close()
                    if not endpoint:
                        browser.close()
            finally:
                server.terminate()
                server.wait(timeout=5)
                server.stdout.close()


if __name__ == "__main__":
    unittest.main()
