# Changelog

All notable changes to Pelagic are listed here, newest first. Downloads for each version are on the
[Releases page](https://github.com/TuppySeal/Pelagic/releases). For everything Pelagic can do, see
[FEATURES.md](FEATURES.md). The Rust preview, Pelagic: Project Manta, has its own list in
[pelagic-rs/CHANGELOG.md](pelagic-rs/CHANGELOG.md).

Versions are three-part numbers, x.y.z, the same for Windows (`PelagicSetup-<version>.exe`) and Linux
(`Pelagic-<version>-linux-x86_64.tar.gz`), with release tags `v<version>`. The first release, 1.0.0.0, was the only
one numbered with four parts.

<!--
How to add a version:
1. Put changes under "Unreleased" as you make them, in the sections below (delete empty sections).
2. When you publish a release, rename "Unreleased" to "[x.y.z] - YYYY-MM-DD", add a fresh empty
   "Unreleased" above it, and add a link for the new version at the bottom of this file.
Sections: Added (new features), Changed (existing features that work differently), Fixed (bugs),
Removed (features taken out), Security (anything that affects safety or privacy).
-->

## [Unreleased]

### Changed
- Fewer AI tokens are paid for, without the model being told any less. With *Save tokens* on, a provider's prompt cache
  is only asked to keep what the next request sends again: Anthropic was being paid extra to cache the page the agent
  reads afresh at every step, and Claude through OpenRouter wasn't cached at all. The agent now shortens its history
  four steps at a time (keeping the last four to seven in full), so the cached part stays the same between steps, and
  requests to OpenAI and OpenRouter carry a random id for the task or chat so they reach the same cache.
- Page translation sends a string that appears several times on a page only once, without the page source's
  indentation.

### Fixed
- The agent could print a search as text (`<invoke name="search">…`) instead of doing it, when a model answered in its
  own function-call markup. That markup is now carried out like any other action, with the same questions before risky
  steps; markup that's cut off or can't be read is asked for again, not shown as the answer.

## [1.1.0] - 2026-12-03

### Added
- **Site logos** for bookmarks, the bookmarks bar and homepage shortcuts, even for sites you haven't opened in
  Pelagic yet: fetched from the sites themselves (their declared icon, then favicon.ico), never through a
  third-party service.
- **Downloads button** on the toolbar, and a setting (Settings → General → *Show downloads*) for how Downloads opens:
  an overlay under the toolbar (new default, like Chrome), a Downloads tab, or the small window.
- **Sign in with OpenRouter** (Settings → AI providers): log in instead of pasting an API key. One sign-in gives
  Pelagic AI Claude, GPT, Gemini and hundreds of other models through your OpenRouter account; the key is saved
  encrypted like any other.
- **Always-on instruction sets**: keep several named sets (one per activity), switch between them from the AI
  panel, and pause or resume them with the *Always-on* tick box. Your existing instructions become the first set.
- **The agent can group tabs**: into a named, coloured group, by site, or ungroup them; it also sees which group
  each tab is in.
- **No context** in the AI panel's Options and usage: for repetitive tasks, sends only your request and your
  always-on instructions. The agent still sees the page it's working on but remembers only its last step; questions
  leave out earlier messages, page text and notes.
- **Formatted text from the AI agent**: the agent can paste text with formatting (bold, italics, headings, lists,
  links, paragraphs), written as Markdown or HTML, into rich text editors, including ones inside other sites'
  frames. Plain text boxes get the text without the markup, and your clipboard isn't used.
- **Blocked domains (like Pi-hole)**: Settings → Privacy → *Edit blocked domains…*, or the puzzle menu → *Block
  example.com everywhere…*. Blocks whole domains and their subdomains as pages and inside other pages, with your own
  list, downloadable hosts-file or domain blocklists (StevenBlack, OISD, Hagezi), a *Never block* list, and a
  *This site is blocked* page with *Unblock*. Works in private windows and whether or not the ad blocker is on.
- **Proxy and VPN connection**: Settings → *Connection* sends Pelagic's browsing through a SOCKS5, SOCKS4, HTTP or
  HTTPS proxy (such as a VPN service's proxy or Tor) or a PAC address, with a bypass list, *Test proxy*, proxy
  sign-in for HTTP proxies, and WebRTC kept from going around the proxy. The default still follows the computer's
  settings and any VPN app. Takes effect after a restart.

### Changed
- **Toolbar**: the right side is now the AI sidebar, Extensions, Downloads and ⋮. Settings moved into the ⋮ menu.
- **⋮ menu** works like Chrome's: icons, the everyday items first, a zoom row with − / + / full screen, and the
  rest under *Tabs* and *More tools*.
- **AI sidebar is less cluttered**: one top row (provider, a gear for model, always-on instructions and options, and
  a *New chat* button), a shorter welcome, and one rounded message box with a send / stop button. The status line
  counts the seconds while the AI works and suggests stopping a slow reply after 30 seconds.

### Fixed
- Saying hello (or any plain question) to the agent shows its answer instead of retrying three times and ending
  with "No complete JSON action".
- The AI agent can type a whole block of text into a field that has no id in its element list, such as a rich text editor
  (TinyMCE) inside another site's frame: it clicks into the field, then types the text in one action instead of
  one key at a time. Password and card fields are still refused.

## [1.0.0.0] - 2026-11-05

The first public release of Pelagic.

### Added
- **Windows installer**: `PelagicSetup-1.0.0.0.exe`, with Start menu and Desktop shortcuts and an uninstaller.
- **Linux build** (added to this release on 2026-11-09): `Pelagic-1.0.0-linux-x86_64.tar.gz`. Unpack it and run
  `./install.sh`. Needs Ubuntu 24.04 (glibc 2.39) or newer; saved passwords, cards and API keys are protected by
  the system keyring.
- Everything listed in [FEATURES.md](FEATURES.md): a Chromium-based browser with the built-in AI assistant and
  browsing agent, automations, ad blocker and userscripts, built-in dark mode for websites, tab groups, sleeping
  tabs, split view, profiles, saved passwords with checkup, address and card autofill, folder sync, unsafe-site
  warnings, reader mode, YouTube downloads and more.
- Download site at [pelagicbrowser.app](https://pelagicbrowser.app).

[Unreleased]: https://github.com/TuppySeal/Pelagic/compare/v1.1.0...HEAD
[1.1.0]: https://github.com/TuppySeal/Pelagic/releases/tag/v1.1.0
[1.0.0.0]: https://github.com/TuppySeal/Pelagic/releases/tag/v1.0.0.0
