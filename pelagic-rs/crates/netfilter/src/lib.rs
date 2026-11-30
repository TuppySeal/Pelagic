//! netfilter: Pelagic's request filtering — the EasyList-style ad/tracker blocker ([`adblock`]) and the
//! Pi-hole-style domain blocker ([`blocklist`]).

pub mod adblock;
pub mod blocklist;
mod http;

pub use adblock::{FilterEngine, FilterLists, ResourceType, host_parents, paused_on};
pub use blocklist::{DomainBlocker, DomainSettings, Lists, build_page, parse_domain, parse_text};
