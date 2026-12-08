"""Actions written as function-call markup instead of JSON are carried out, never shown as the answer; no paid calls."""
import json
import sys
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from atlasbrowser import agent

QUERY = "RTX 5090 under $1000"
SEARCH = f'<invoke name="search">\n<parameter name="query">{QUERY}</parameter>\n</invoke>'
NS = "antml:"
PREFIXED = (f'<{NS}function_calls>\n<{NS}invoke name="web_search">\n<{NS}parameter name="query">\n{QUERY}\n'
            f'</{NS}parameter>\n</{NS}invoke>\n</{NS}function_calls>')


def call(action, /, **params):
    body = "".join(f'<parameter name="{k}">{v}</parameter>\n' for k, v in params.items())
    return f'<invoke name="{action}">\n{body}</invoke>'


class ParseTests(unittest.TestCase):
    def test_a_search_written_as_call_markup_is_an_action(self):
        want = ("", [("search", {"query": QUERY})])
        for text in (SEARCH,
                     f"I'll look.\n\n<function_calls>\n{SEARCH}\n</function_calls>",
                     f"<function_calls>{SEARCH}",
                     f"  {SEARCH}",
                     PREFIXED,
                     SEARCH.replace('"search"', '" Web_Search "')):
            with self.subTest(text=text):
                self.assertEqual(agent.parse_plan(text), want)

    def test_markup_arguments_get_their_types(self):
        text = (call("type", id="4", text="5090", submit="true")
                + call("group_tabs", tabs="[0, 2]", name="2026")
                + '\n<invoke name="extract">\n</invoke>')
        self.assertEqual(agent.parse_plan(text), ("", [
            ("type", {"id": 4, "text": "5090", "submit": True}),
            ("group_tabs", {"tabs": [0, 2], "name": "2026"}),
            ("extract", {})]))
        self.assertEqual(len(agent.parse_plan(text, max_steps=1)[1]), 1)
        self.assertEqual(len(agent.parse_plan("\n".join([call("back")] * 9))[1]), 6)

    def test_text_arguments_stay_strings_and_others_are_read_as_json(self):
        words = ("url", "query", "text", "value", "answer", "summary", "question", "name", "key", "target", "label",
                 "direction", "color", "format", "ask", "task", "thought")
        for key in words:
            for raw in ("5", "true", "null", '{"a": 1}'):
                with self.subTest(key=key, raw=raw):
                    self.assertEqual(agent.parse_plan(call("x", **{key: raw}))[1][0][1], {key: raw})
        args = agent.parse_plan(call("watch", every="60", repeat="false", when='\n{"type": "text"}\n',
                                     then='["notify"]', mode="plain words", broken="[1,"))[1][0][1]
        self.assertEqual(args, {"every": 60, "repeat": False, "when": {"type": "text"}, "then": ["notify"],
                                "mode": "plain words", "broken": "[1,"})
        # Only the newline the markup adds around a value is dropped: typed text keeps its own spacing.
        self.assertEqual(agent.parse_plan(call("type", text="\n  two\nlines \n\n"))[1][0][1]["text"], "  two\nlines \n")

    def test_whichever_comes_first_counts(self):
        # JSON inside a markup argument is text, and so is markup inside a JSON answer.
        watch = call("watch", when='{"type": "text", "name": "x"}')
        self.assertEqual(agent.parse_plan(watch)[1], [("watch", {"when": {"type": "text", "name": "x"}})])
        done = json.dumps({"action": "done", "args": {"answer": "like this:\n" + call("back")}})
        self.assertEqual([a for a, _ in agent.parse_plan(done)[1]], ["done"])
        raw = '{"action": "done", "answer": "x"}\n' + call("back")
        self.assertEqual(agent.parse_plan(raw)[1], [("done", {"answer": "x"})])
        batch = '{"thought": "t", "actions": [{"action": "forward"}]}\n' + call("back")
        self.assertEqual(agent.parse_plan(batch), ("t", [("forward", {})]))
        after = call("back") + '\n{"action": "forward"}'
        self.assertEqual(agent.parse_plan(after), ("", [("back", {})]))
        # An earlier object with no action doesn't hide the call that follows it.
        self.assertEqual(agent.parse_plan('{"note": 1}\n' + call("back"))[1], [("back", {})])

    def test_quoted_or_cut_markup_is_not_run(self):
        for text in ('A call looks like <invoke name="back"></invoke> in some tools.',
                     'For example:\n```\n<invoke name="back"></invoke>\n```',
                     "The <invoker> pattern is unrelated."):
            with self.subTest(text=text):
                self.assertIsNone(agent.parse_plan(text))
                self.assertFalse(agent.unread_call(text))
        for text in ('<invoke name="search">\n<parameter name="query">RTX 50',
                     "<function_calls>\n",
                     "Searching now.\n<function_calls>\n<invoke name=",
                     "<invoke name='search'></invoke>",
                     '<invoke name="back"/>',
                     "<tool_call>search cats</tool_call>",
                     "<tool_use>\n</tool_use>",
                     f'<{NS}invoke name="search">'):
            with self.subTest(text=text):
                self.assertIsNone(agent.parse_plan(text))
                self.assertTrue(agent.unread_call(text))

    def test_history_keeps_a_markup_action_as_compact_json(self):
        self.assertEqual(agent._compact_action(SEARCH), '{"action":"search","args":{"query":"%s"}}' % QUERY)


class ReplyTests(unittest.TestCase):
    def state(self, batch=False):
        state = SimpleNamespace(_token=1, running=True, bad=0, turns=[], recent=[], batch=batch,
                                ended=[], acted=[], observed=0)
        state.log = SimpleNamespace(emit=lambda text: None)
        state._end = lambda status, message: state.ended.append((status, message))
        state._act = lambda action, args: state.acted.append((action, args))

        def observe():
            state.observed += 1
        state._observe = observe
        return state

    def test_a_first_reply_in_markup_runs_instead_of_being_shown(self):
        for text in (SEARCH, PREFIXED):
            with self.subTest(text=text):
                state = self.state()
                agent.Agent._thought(state, 1, text)
                self.assertEqual(state.acted, [("search", {"query": QUERY})])
                self.assertEqual(state.ended, [])
                # The model sees the step it took in the JSON form the prompt asks for.
                self.assertEqual(json.loads(state.turns[0][0]),
                                 {"thought": "", "action": "search", "args": {"query": QUERY}})

    def test_several_calls_follow_the_batch_setting(self):
        text = call("type", id="1", text="Ada") + "\n" + call("click", id="2")
        state = self.state(batch=True)
        agent.Agent._thought(state, 1, text)
        self.assertEqual(state.acted, [("type", {"id": 1, "text": "Ada"})])
        self.assertEqual(state._queue, [("click", {"id": 2})])
        state = self.state(batch=False)
        agent.Agent._thought(state, 1, text)
        self.assertEqual((len(state.acted), state._queue), (1, []))

    def test_cut_or_unreadable_markup_is_retried_never_shown(self):
        cut = f'<invoke name="search">\n<parameter name="query">{QUERY[:6]}'
        state = self.state()
        for attempt in (1, 2, 3):
            agent.Agent._thought(state, 1, cut)
            self.assertEqual(state.acted, [])
            self.assertEqual(state.observed, min(attempt, 2))
        self.assertEqual([status for status, _ in state.ended], ["error"])
        self.assertNotIn("<invoke", state.ended[0][1])
        self.assertNotIn("<invoke", str(state.turns))
        for text in ("<function_calls>\n", "<tool_call>search cats</tool_call>"):
            with self.subTest(text=text):
                state = self.state()
                agent.Agent._thought(state, 1, text)
                self.assertEqual((state.ended, state.acted, state.observed), ([], [], 1))

    def test_a_first_answer_that_only_quotes_markup_is_still_shown(self):
        text = 'Some tools write a call as <invoke name="back"></invoke>.'
        state = self.state()
        agent.Agent._thought(state, 1, text)
        self.assertEqual(state.ended, [("done", text)])
        self.assertEqual(state.acted, [])


class GuardTests(unittest.TestCase):
    """A step written as markup meets the same confirmation questions as the same step written as JSON."""

    def run_reply(self, text, confirm_all, label=""):
        results, done, scripts = [], [], []

        def run_js(script, callback=None):
            scripts.append(script)
            if callback:
                callback(json.dumps({"ok": True, "label": label, "kind": "button", "x": 1, "y": 1, "good": True}))
        tab = SimpleNamespace(run_js=run_js, url=lambda: SimpleNamespace(toString=lambda: "https://example.test/"))
        state = SimpleNamespace(_token=1, running=True, bad=0, turns=[], recent=[], batch=False,
                                guard=True, confirm_all=confirm_all)
        state.log = SimpleNamespace(emit=lambda message: None)
        state.win = SimpleNamespace(select_tab=lambda t: None, tab_list=lambda: [tab])
        state._live_tab = lambda: tab
        state._result = lambda message, settle=True, ok=None: results.append(message)
        state._act = lambda action, args: agent.Agent._act(state, action, args)
        state._allowed = lambda desc, sensitive=False: agent.Agent._allowed(state, desc, sensitive)
        state._int = lambda args, key="id": agent.Agent._int(state, args, key)
        state._do_search = lambda t, args: done.append(args)
        state._do_click = lambda t, args: agent.Agent._do_click(state, t, args)
        state._cursor_to = lambda *a: done.append("clicked")
        with patch.object(agent, "QMessageBox") as box:   # no dialog is ever opened
            box.question.return_value = box.StandardButton.No
            agent.Agent._thought(state, 1, text)
        return results, done, [c.args[2] for c in box.question.call_args_list]

    def test_confirm_each_action_asks_before_a_markup_step(self):
        json_reply = json.dumps({"action": "search", "args": {"query": QUERY}})
        for text in (SEARCH, PREFIXED, json_reply):
            with self.subTest(text=text):
                results, done, asked = self.run_reply(text, confirm_all=True)
                self.assertEqual(len(asked), 1)
                self.assertIn(QUERY, asked[0])
                self.assertEqual(done, [])
                self.assertEqual(results, ["The user declined this action. Try another approach or ask them."])

    def test_a_sensitive_click_written_as_markup_is_asked_about(self):
        for text in (call("click", id="4"), '{"action": "click", "args": {"id": 4}}'):
            with self.subTest(text=text):
                results, done, asked = self.run_reply(text, confirm_all=False, label="Buy now")
                self.assertEqual(len(asked), 1)
                self.assertIn("irreversible", asked[0])
                self.assertEqual(done, [])
                self.assertEqual(results, ["The user declined this click. Ask them how to proceed."])


if __name__ == "__main__":
    unittest.main()
