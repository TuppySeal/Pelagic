//! Pelagic AI: provider registry and synchronous chat clients (OpenAI-compatible, Anthropic, Gemini), token/cost
//! metering, and always-on instruction sets. Ported from `providers.py`, `usage.py`, `pricing.py` and `context.py`.

use serde::{Deserialize, Serialize};

pub mod context;
pub mod pricing;
pub mod providers;
pub mod usage;

#[cfg(test)]
mod tests;

/// One chat turn. `role` is "user" or "assistant" (anything else is treated as "user").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    #[serde(default = "user_role")]
    pub role: String,
    #[serde(default)]
    pub content: String,
}

fn user_role() -> String {
    "user".into()
}

impl Message {
    pub fn user(content: impl Into<String>) -> Self {
        Message { role: "user".into(), content: content.into() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Message { role: "assistant".into(), content: content.into() }
    }
}

pub use context::{InstructionSet, Settings, active_set, core_enabled, core_system, estimate_context,
                  instruction_sets, save_sets};
pub use pricing::{PRICING_CHECKED, Rates, estimate_cost, lookup_rates, nonnegative_number, normalize_rates};
pub use providers::{CallEntry, ChatOptions, CustomProvider, FALLBACK_MODELS, Kind, PRESETS, Provider, ProviderConfig,
                    ProviderError, ProviderOverride, add_call_listener, all_providers, chat, chat_with, find_provider,
                    is_configured, is_model_gone, list_models, list_models_timeout, merge_roles, new_session_id,
                    pick_model, remove_call_listener, resolve_key, strip_think};
pub use usage::{CallUsage, CostData, Meter, MeterSnapshot, format_cost};
