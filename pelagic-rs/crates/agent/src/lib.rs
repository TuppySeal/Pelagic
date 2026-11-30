//! Pelagic's browsing agent without any UI (port of `agent.py`, `pagejs.py` and `localai.py`).
//!
//! The [`Agent`] is a synchronous state machine. Every method returns what the app should do next ([`Next`]); the
//! app owns the webview, timers, dialogs and the worker thread. One turn, all on the UI thread except the chat call:
//!
//! 1. `agent.start(&page)` → `Next::Observe { tab }`: run `pagejs::AGENT_BADGE`, then `pagejs::CAPTCHA`, and call
//!    `agent.on_captcha(kind, &page)` → `Next::Snapshot` (or `Next::Ask` for a CAPTCHA).
//! 2. Run `pagejs::SNAPSHOT`; `agent.on_snapshot(raw, &page)` → `Observed::Retry` (wait, then `agent.observe`) or
//!    `Observed::Ready(obs)`. Capture a screenshot when `obs.screenshot` (mask `obs.masks`).
//! 3. `agent.think(obs, screenshot)` → `Think::Request(req)` (or `Think::Finish` at the step limit). On a worker
//!    thread: `req.send(&provider, &key, meter)`; back on the UI thread:
//!    `agent.on_reply(req.generation, reply, &page)`.
//! 4. `Next::Act { tab, step, confirm, delay_ms }`: select the tab, wait, ask `confirm` if set (No →
//!    `agent.declined`), execute the step with the `pagejs` scripts (for clicks, ask
//!    `agent.needs_confirmation(&step, Some(label))` after PREPARE_CLICK; result texts are in [`msg`]), then
//!    `agent.on_result(ActionResult, &page)` → `Next::Settle` (wait for loading, then `agent.after_settle`) or the
//!    next planned `Act`, or `Observe` again.
//! 5. `Next::Ask` → show the question; `agent.user_replied(answer, &page)`. `Next::Finish` → show the message and run
//!    `pagejs::AGENT_BADGE_OFF` in every tab. `agent.stop()` ends a run; `agent.take_log()` gives progress lines.
//!
//! `PageState` is a fresh list of the window's tabs (id, title, url, group) and the selected tab, taken whenever the
//! agent is called.

pub mod agent;
pub mod localai;
pub mod msg;
pub mod observe;
pub mod ojson;
pub mod pagejs;
pub mod prompt;
pub mod pyjson;
pub mod reply;
pub mod step;

#[cfg(test)]
mod tests;

pub use agent::{ActionResult, Agent, AgentSettings, ChatRequest, Finish, Next, Observation, Observed, Status, Think,
                compact_messages, full_messages, minimal_messages, needs_resolve};
pub use prompt::system_prompt;
pub use reply::{compact_action, head_tail, parse_action, parse_plan};
pub use step::{ClickAt, PageState, Step, TabId, TabView, Target, TextFormat, WatchRequest};
