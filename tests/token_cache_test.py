"""What Pelagic asks each provider to cache, and the requests it saves; no AI provider is ever called."""
import json
import os
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
os.environ.setdefault("QT_QPA_PLATFORM", "offscreen")

from PySide6.QtWidgets import QApplication
from PySide6.QtWebEngineWidgets import QWebEngineView

from atlasbrowser import providers, tools
from atlasbrowser.agent import Agent
from atlasbrowser.panel import cache_hints, page_excerpt
from atlasbrowser.tools import distinct_texts

EPHEMERAL = {"type": "ephemeral"}
BREAKPOINT = {"mode": "explicit"}
AGENT = [{"role": "user", "content": "TASK: find it"}, {"role": "assistant", "content": '{"action":"back"}'},
         {"role": "user", "content": "RESULT: Went back."},
         {"role": "user", "content": "CURRENT PAGE\n[1] <a> \"Next\"", "fresh": True}]
CHAT = [{"role": "user", "content": "q1"}, {"role": "assistant", "content": "a1"}, {"role": "user", "content": "q2"}]


class Requests(unittest.TestCase):
    def setUp(self):
        self.real, self.sent, self.usage = providers._http, [], {"prompt_tokens": 100, "completion_tokens": 5}

        def fake(url, headers, body, timeout, retries=3):
            self.sent.append(json.loads(json.dumps(body)))
            if url.endswith("/messages"):
                return {"content": [{"type": "text", "text": "ok"}], "usage": {"input_tokens": 9, "output_tokens": 1}}
            if url.endswith(":generateContent"):
                return {"candidates": [{"content": {"parts": [{"text": "ok"}]}}]}
            return {"choices": [{"message": {"content": "ok"}}], "usage": self.usage}
        providers._http = fake

    def tearDown(self):
        providers._http = self.real

    def ask(self, pid, messages, model="", base="", saver=True, **kw):
        p = providers.Provider(**{**next(x for x in providers.PRESETS if x.id == pid).__dict__})
        p.model, p.base_url, p.token_saver = model or p.model, base or p.base_url, saver
        providers.chat(p, "test-key", [dict(m) for m in messages], kw.pop("system", "INSTRUCTIONS"), **kw)
        return self.sent[-1]

    def test_claude_caches_the_history_but_not_the_page_that_changes(self):
        body = self.ask("anthropic", AGENT, images=["QUJD"], session="s1")
        self.assertNotIn("cache_control", body, "an automatic breakpoint would sit on the changing page")
        self.assertEqual(body["system"], [{"type": "text", "text": "INSTRUCTIONS", "cache_control": EPHEMERAL}])
        last = body["messages"][-1]["content"]
        self.assertEqual(last[0], {"type": "text", "text": "RESULT: Went back.", "cache_control": EPHEMERAL})
        self.assertEqual(last[1]["type"], "image")
        self.assertEqual(last[2], {"type": "text", "text": AGENT[-1]["content"]})
        self.assertEqual(json.dumps(body).count("cache_control"), 2)
        self.assertNotIn("session", json.dumps(body))

    def test_claude_conversation_and_one_off_requests(self):
        body = self.ask("anthropic", CHAT)
        self.assertEqual(body["cache_control"], EPHEMERAL)
        self.assertEqual([m["content"] for m in body["messages"]], ["q1", "a1", "q2"])
        body = self.ask("anthropic", [CHAT[0]])
        self.assertNotIn("cache_control", body)
        self.assertEqual(body["system"][0]["cache_control"], EPHEMERAL)
        for kw in ({"once": True}, {"saver": False}, {"base": "http://127.0.0.1:1"}):
            body = self.ask("anthropic", CHAT, **kw)
            self.assertNotIn("cache_control", json.dumps(body), kw)

    def test_a_changing_end_with_nothing_stable_before_it_caches_the_instructions_only(self):
        body = self.ask("anthropic", [{"role": "user", "content": "TASK", "fresh": True},
                                      {"role": "assistant", "content": "a"}, {"role": "user", "content": "page"}])
        self.assertEqual(json.dumps(body).count("cache_control"), 1)
        self.assertIn("cache_control", body["system"][0])

    def test_openai_gets_a_cache_key_and_nothing_older_models_do_not_know(self):
        body = self.ask("openai", AGENT, session="s1")
        self.assertEqual(body["prompt_cache_key"], "s1")
        self.assertNotIn("prompt_cache_options", body)
        self.assertEqual(body["messages"][0], {"role": "system", "content": "INSTRUCTIONS"})
        self.assertTrue(all(set(m) == {"role", "content"} for m in body["messages"]))
        self.assertNotIn("breakpoint", json.dumps(body))
        self.assertNotIn("prompt_cache_key", self.ask("openai", AGENT, session="s1", saver=False))
        self.assertNotIn("prompt_cache_key", self.ask("openai", AGENT, session="s1", once=True))

    def test_gpt_5_6_writes_its_cache_only_where_it_will_be_read(self):
        body = self.ask("openai", AGENT, model="gpt-5.6-terra", session="s1", images=["QUJD"])
        self.assertEqual(body["prompt_cache_options"], {"mode": "explicit"})
        self.assertEqual(body["messages"][0]["content"][0]["prompt_cache_breakpoint"], BREAKPOINT)
        last = body["messages"][-1]["content"]
        self.assertEqual(last[0], {"type": "text", "text": "RESULT: Went back.", "prompt_cache_breakpoint": BREAKPOINT})
        self.assertEqual([part["type"] for part in last], ["text", "text", "image_url"])
        self.assertEqual(json.dumps(body).count("prompt_cache_breakpoint"), 2)
        body = self.ask("openai", CHAT, model="gpt-6.2-sol", once=True)
        self.assertEqual(body["prompt_cache_options"], {"mode": "explicit"})
        self.assertNotIn("prompt_cache_breakpoint", json.dumps(body))
        body = self.ask("openai", CHAT, model="gpt-5.6-terra")    # a conversation: OpenAI's own caching suits it
        self.assertNotIn("prompt_cache", json.dumps(body))
        for model in ("gpt-4o-mini", "gpt-5", "gpt-5.4-mini", "o3"):
            self.assertNotIn("prompt_cache_options", self.ask("openai", AGENT, model=model), model)

    def test_openrouter_asks_claude_to_cache_and_keeps_a_task_on_one_server(self):
        body = self.ask("openrouter", AGENT, model="anthropic/claude-sonnet-5-5", session="s1")
        self.assertEqual(body["session_id"], "s1")
        self.assertEqual(body["messages"][0]["content"][0]["cache_control"], EPHEMERAL)
        self.assertEqual(body["messages"][-1]["content"][0],
                         {"type": "text", "text": "RESULT: Went back.", "cache_control": EPHEMERAL})
        self.assertEqual(json.dumps(body).count("cache_control"), 2)
        body = self.ask("openrouter", CHAT, model="anthropic/claude-sonnet-5-5")
        self.assertEqual(body["messages"][-1]["content"],
                         [{"type": "text", "text": "q2", "cache_control": EPHEMERAL}])
        for kw in ({"once": True}, {"saver": False}):
            body = self.ask("openrouter", CHAT, model="anthropic/claude-sonnet-5-5", session="s1", **kw)
            self.assertNotIn("cache_control", json.dumps(body), kw)
        body = self.ask("openrouter", AGENT, model="openai/gpt-4o-mini", session="s1")
        self.assertNotIn("cache_control", json.dumps(body))
        self.assertEqual(body["session_id"], "s1")

    def test_other_services_get_the_plain_request(self):
        for pid in ("groq", "deepseek", "ollama"):
            body = self.ask(pid, AGENT, session="s1")
            self.assertEqual(set(body), {"model", "messages", "max_tokens"}, pid)
            self.assertEqual(body["messages"][-1],
                             {"role": "user", "content": "RESULT: Went back.\n\n" + AGENT[-1]["content"]})
        body = self.ask("gemini", AGENT, session="s1")
        self.assertNotIn("fresh", json.dumps(body))
        self.assertNotIn("stable", json.dumps(body))

    def test_reported_cache_writes_are_counted_and_kept_consistent(self):
        class Meter:
            def add(self, *a, **k):
                self.seen = k
        meter = Meter()
        self.usage = {"prompt_tokens": 100, "completion_tokens": 5,
                      "prompt_tokens_details": {"cached_tokens": 60, "cache_write_tokens": 70}}
        self.ask("openai", CHAT, meter=meter)
        self.assertEqual((meter.seen["cached_in"], meter.seen["cache_write"]), (60, 40))


class History(unittest.TestCase):
    def state(self):
        s = type("Context", (), {})()
        s.token_saver, s.task, s.turns, s.no_context = True, "Compare sources.", [], False
        for name in ("_compact_messages", "_minimal_messages"):
            setattr(s, name, getattr(Agent, name).__get__(s))
        return s

    def requests(self, steps, extract_at=()):
        s, out = self.state(), []
        for n in range(steps):
            msgs = Agent._messages(s, f"CURRENT PAGE\nURL: https://example.test/{n}\n[{n}] <button> Next")
            out.append(providers._reuse(providers._merge_roles(msgs), False, ""))
            result = (f"Page text:\nSource: {n} (https://example.test/{n})\n" + "fact " * 800
                      if n in extract_at else f"Clicked [{n}].")
            s.turns.append((json.dumps({"action": "click", "args": {"id": n}}), result))
        return out

    @staticmethod
    def repeated(request):
        """The texts up to the cache mark."""
        msgs, reuse = request
        if reuse.mark is None:
            return []
        i, chars = reuse.mark
        return [(m["role"], m["content"]) for m in msgs[:i]] + [(msgs[i]["role"], msgs[i]["content"][:chars])]

    def check_every_mark_is_read(self, requests, surprises=()):
        """surprises: steps whose result (a new extract) rewrites the start in a way nobody could foresee."""
        marked = 0
        for step, (before, after) in enumerate(zip(requests, requests[1:])):
            prefix = self.repeated(before)
            if not prefix or step in surprises:
                continue
            marked += 1
            flat = [(m["role"], m["content"]) for m in after[0]]
            self.assertEqual(flat[:len(prefix) - 1], prefix[:-1])
            role, text = flat[len(prefix) - 1]
            self.assertEqual(role, prefix[-1][0])
            self.assertTrue(text.startswith(prefix[-1][1]))
        return marked

    def test_what_is_marked_for_the_cache_comes_back_unchanged(self):
        requests = self.requests(30)
        self.assertTrue(all(reuse.changing for _, reuse in requests))
        marked = self.check_every_mark_is_read(requests)
        self.assertGreaterEqual(marked, 20)   # three steps in four reuse the history

    def test_a_history_about_to_be_rewritten_is_not_marked(self):
        extracts = (2, 9, 10, 17)
        marked = self.check_every_mark_is_read(self.requests(24, extracts), extracts)
        self.assertGreaterEqual(marked, 10)

    def test_window_keeps_at_least_the_last_four_steps_in_full(self):
        for count in range(1, 20):
            s = self.state()
            s.turns = [(json.dumps({"action": "click", "args": {"id": n}}), f"Clicked [{n}].") for n in range(count)]
            msgs = Agent._messages(s, "CURRENT PAGE")
            full = [m["content"] for m in msgs[1:-1] if m["role"] == "assistant"]
            self.assertGreaterEqual(len(full), min(4, count))
            self.assertLessEqual(len(full), 7)
            self.assertIn(f'"id":{count - 1}', full[-1])
            self.assertTrue(msgs[-1]["fresh"])

    def test_no_context_caches_nothing_but_the_instructions(self):
        s = self.state()
        s.no_context = True
        s.turns = [('{"action":"back"}', "Went back.")] * 3
        _, reuse = providers._reuse(providers._merge_roles(Agent._messages(s, "CURRENT PAGE")), False, "")
        self.assertEqual((reuse.changing, reuse.mark), (True, None))


class Chat(unittest.TestCase):
    def reuse(self, msgs):
        return providers._reuse(providers._merge_roles(msgs), False, "")[1]

    def test_a_whole_conversation_is_worth_caching(self):
        msgs, once = cache_hints(CHAT, 3, "INSTRUCTIONS", False)
        self.assertEqual((msgs, once), (CHAT, False))

    def test_only_what_the_next_question_repeats_is_marked(self):
        msgs, once = cache_hints(CHAT, 9, "INSTRUCTIONS", False)     # older exchanges were left out
        self.assertFalse(once)
        self.assertEqual(self.reuse(msgs).mark, (0, len("q1")))
        msgs, once = cache_hints(CHAT[-1:], 3, "INSTRUCTIONS", True)   # No context
        self.assertEqual((self.reuse(msgs).changing, self.reuse(msgs).mark, once), (True, None, False))
        self.assertNotIn("fresh", CHAT[-1], "the history itself is not marked")

    def test_a_page_excerpt_picked_for_the_question_is_not_cached(self):
        text = "\n".join(f"line {n} about something" for n in range(900))
        self.assertTrue(cache_hints(CHAT, 3, "I\nPage text:\n" + page_excerpt(text, "something"), False)[1])
        self.assertFalse(cache_hints(CHAT, 3, "I\nPage text:\n" + page_excerpt("short page", "q"), False)[1])


class Translation(unittest.TestCase):
    def test_repeated_page_strings_are_sent_once_without_source_indentation(self):
        texts = ["\n    Read more\n  ", "Title", "Read more", "  Two\n      lines", "Title "]
        unique, nodes = distinct_texts(texts)
        self.assertEqual(unique, ["Read more", "Title", "Two\nlines"])
        self.assertEqual(nodes, [[0, 2], [1, 4], [3]])

    @classmethod
    def setUpClass(cls):
        cls.app = QApplication.instance() or QApplication([])   # must outlive the page

    def test_one_translation_fills_every_copy_on_a_real_page(self):
        app = self.app
        view = QWebEngineView()
        view.resize(800, 600)
        view.show()
        page = view.page()

        def wait(call):
            got = []
            call(got.append)
            deadline = time.monotonic() + 8
            while not got and time.monotonic() < deadline:
                app.processEvents()
                time.sleep(0.005)
            self.assertTrue(got, "local page callback timed out")
            return got[0]
        html = "<b>Read more</b><i>\n   Read more\n </i><p>Last words</p><u> Read more</u>"
        wait(lambda cb: (page.loadFinished.connect(cb), page.setHtml(html)))
        texts = json.loads(wait(lambda cb: page.runJavaScript(tools.COLLECT_JS, cb)))
        unique, nodes = distinct_texts(texts)
        self.assertEqual(unique, ["Read more", "Last words"])
        changes = [[node, new.upper()] for new, where in zip(unique, nodes) for node in where]
        wait(lambda cb: page.runJavaScript(tools.APPLY_JS % json.dumps(changes), cb))
        shown = wait(lambda cb: page.runJavaScript("document.body.textContent", cb))
        self.assertEqual(shown.count("READ MORE"), 3)
        self.assertIn("\n   READ MORE\n ", shown, "each copy keeps its own spacing")
        self.assertIn("LAST WORDS", shown)
        wait(lambda cb: page.runJavaScript(tools.RESTORE_JS, cb))
        self.assertEqual(wait(lambda cb: page.runJavaScript("document.body.textContent", cb)).count("Read more"), 3)
        view.close()
        view.deleteLater()
        app.processEvents()


if __name__ == "__main__":
    unittest.main()
