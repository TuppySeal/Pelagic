//! Pelagic local automations ("watches"): repeat a check on a page in the background and wake the user (or the
//! AI) only when a condition is met. Zero tokens are spent until it fires. Ported from `automation.py` and
//! `watches.py`, without any UI or browser code.
//!
//! Driving a watcher from the app:
//! 1. `Watches::load(settings_path, now)` at start-up; `save(settings_path)` after every change
//!    (create, delete, stop, pause, resume, a match, a limit, a pause after errors).
//! 2. On a timer (e.g. every 250 ms, or armed at `next_due()`), for each id in `due(now)`:
//!    `begin(id, now)`. `Begin::Run(steps)`: run them in that watch's own invisible background tab (keep one per
//!    watch, close it when the watch stops or is deleted), stopping at the first failure ->
//!    `fail(id, why, now)`. On success, take a page snapshot (FULL_TEXT + SNAPSHOT scripts ->
//!    `Snapshot::from_scripts`) and call `check(id, &snap, now)`. If unreadable -> `fail(id, "could not read the
//!    page", now)`. `Begin::Ended(notice)`: show the notice, close the tab, save.
//! 3. `Outcome::wake` (a match): always show `wake.notice`; then beep / open the URL / ask the AI with
//!    `ask_prompt` / start the agent with `agent_task`. If `Outcome::stopped`, close the tab. Save.
//! 4. UI actions: `pause`, `resume`, `run_now`, `stop`, `delete`, `find`; `describe_spec` to confirm an
//!    AI-created watch; `Watcher::list_line` for the Automations window. `stop_all` on quit.

pub mod condition;
pub mod spec;
pub mod step;
pub mod util;
pub mod watches;

#[cfg(test)]
mod tests;

pub use condition::{CondKind, Condition, Element, Leaf, Op, Snapshot, check_condition, describe_condition,
                    normalize_condition, numbers_near};
pub use spec::{AI_MAX_HOURS, DEFAULT_MAX_RUNS, MAX_STEPS, MIN_INTERVAL_AI, MIN_INTERVAL_USER, NewSpec, Then,
               WatchSpec, describe_spec, new_spec, new_spec_at};
pub use step::{RawStep, Step, Target, WATCH_ACTIONS};
pub use util::now_secs;
pub use watches::{Begin, MAX_ERRORS, MAX_WATCHERS, Notice, Outcome, Wake, WatchId, Watcher, Watches};
