# Changelog: Pelagic: Project Manta (the Rust Pelagic)

Newest first. The Python Pelagic has its own changelog in [`../CHANGELOG.md`](../CHANGELOG.md). Release tags are
`rust-v<version>`.

## Unreleased

Changes since the 0.1.2 preview. The version number has not been raised yet.

### Changed
- Fewer AI tokens are paid for, without the model being told any less. With *Save tokens* on, a provider's prompt cache
  is only asked to keep what the next request sends again (Anthropic was being paid extra to cache the page the agent
  reads afresh at every step, and Claude through OpenRouter wasn't cached at all); the agent shortens its history four
  steps at a time, keeping the last four to seven in full; requests to OpenAI and OpenRouter carry a random id for the
  task or chat; and page text sent to the chat leaves out empty lines and long runs of one repeated line.
- Renamed from "Pelagic Rust Preview" to **Pelagic: Project Manta**. Setup upgrades the old preview, and "Open with"
  entries made under the old name are renamed.
- The Pelagic AI entry in the ⋮ menu has Pelagic's wave icon, as in the sidebar.
- Background tabs sleep after 30 minutes by default. Waking one reloads it and loses its back and forward history; tabs
  with typed text are only paused.
- A new tab puts the cursor in the address bar.

### Added
- What the Python Pelagic had and this one didn't:
  - **Pages**: find in page (Ctrl+F, Ctrl+G or F3 for the next match, with *Match case*), view source (Ctrl+U), save
    the page (Ctrl+S) or as a PDF into Downloads, screenshots of the visible part, the whole page or a selected area
    (Ctrl+Shift+S, into Pictures\Pelagic Screenshots), picture-in-picture, reader view (F9), and *Open file…* (Ctrl+O).
  - **Reading list** (Alt+Shift+R, `pelagic://reading-list`), **Summarize this page with AI**, and **Translate page**
    into 18 languages, with *Show the original page*. The translation keeps the page's links and layout; each different
    text is sent once.
  - **Tabs**: pin (pinned tabs sit first and small), mute and unmute (the speaker shows on a tab that plays sound),
    drag tabs to move them, duplicate, *New tab to the right*, reload, Ctrl+1 to Ctrl+9, Ctrl+Shift+PageUp/PageDown, and
    site logos in the strip.
  - **Your tabs come back** after a restart, with pins, groups and the page that was in front (tabs other than the front
    one come back asleep and load when opened). After a crash the notice says so. The window's size, place and maximized
    state are remembered too.
  - **Workspaces**: named sets of tabs to switch between (⋮ → Tabs → Workspaces). **Split view** (Ctrl+Shift+E): two
    tabs side by side; click into either half to use it.
  - **Markdown and text files** from the computer (Ctrl+O, a path in the address bar, "Open with", a link in another
    file) open in a readable page: Markdown formatted (headings, lists and task lists, tables, code, links and
    pictures, GitHub's alerts, harmless HTML) with *Show source*, text files (.txt, .log, .json laid out, .csv, code…) as
    written, in the reader's dark, light or sepia colours. Scripts in a file never run. The address bar and Reload go by
    the file, so F5 shows changes made to it. Markdown and text files are offered in "Open with" too.
  - **Private window** (Ctrl+Shift+N): its own window with a throw-away profile (no history, cookies, passwords or saved
    tabs; it is gone when the window closes). **Delete browsing data** (Ctrl+Shift+Delete): the last hour, day, week,
    month or everything, for history, cookies and site data, cache and the downloads list.
  - **Token usage** (⋮ → More tools → Token usage): this session's calls, tokens and cost, and a list of the tasks, from
    a `usage.log` written in the Python Pelagic's format.
  - The first start from the Python Pelagic's profile also takes over the reading list, the open tabs, and the choice of
    AI service with its settings.
- Close several tabs at once: Ctrl+click or Shift+click to select them, then Ctrl+W or *Close selected tabs* in a tab's
  menu. *Close other tabs* and *Close tabs to the right* too.
- Open files with Pelagic (they go to the window that is already open), "Open with…" for downloads, and a button in
  Settings that adds Pelagic to Windows' "Open with" lists.
- Resource limiter (gauge button or Ctrl+Shift+L): limits for memory, processor and network use. Pelagic also gives up
  memory when it's idle or minimized.
- API keys can be added in the AI panel as well as in Settings.
- Keyboard use of the tab strip, menus and the question bar: arrow keys move between tabs, Enter opens one,
  Ctrl+Space marks it for closing, Delete closes it and Shift+F10 opens its menu; menus work with the arrow keys and
  hand the focus back when they close. F6 moves between the page, a question or notice in the toolbar, and the address
  bar. Tabs, buttons and menu items have names for screen readers.
- The installer doesn't offer to start Pelagic when the WebView2 Runtime is missing.

### Fixed
- Browser shortcuts typed on a web page (Ctrl+F, Ctrl+S, Ctrl+U and the like) now give way to the page's own
  handling: a page that uses the key for itself keeps it, as in other browsers.
- A video's full screen (YouTube and others) only filled the page area, with the toolbar, bookmarks bar and side panel
  still around it. The page now gets the whole screen, and the toolbar comes back when it leaves (Esc, the video's own
  button, or F11, which now also works while a page has the keyboard). Changing or closing the tab ends it too.
- The agent could print a search as text (`<invoke name="search">…`) instead of doing it, when a model answered in its
  own function-call markup. That markup is now carried out like any other action, with the same questions before risky
  steps; markup that's cut off is asked for again, not shown as the answer.
- Downloads that never finished: programs and scripts now ask **Keep** or **Delete**, and closing the tab a download
  came from no longer loses track of it.
- Pause, Resume, Cancel and Retry act on the download itself, and each entry in the list stays with its own transfer.
- When bookmarks, settings or history can't be saved, Pelagic says so, keeps trying, and asks before closing without
  them. A damaged file is kept aside instead of being overwritten.
- The proxy setting now covers Pelagic's own requests (site logos, AI, lists, password check, sign-in, extension
  updates) as well as web pages, including SOCKS5. Settings says what it covers, and that it isn't available off
  Windows.

### Security and privacy
- A site's permission question is answered for that request and that site (scheme, host and port), even with several
  waiting, after switching tabs or navigating; a question from an embedded frame says which page it is in. *Not now*
  isn't remembered. Answers the engine had saved by itself in the earlier preview are cleared once.
- The agent asks before steps that could send, submit, buy or delete, including pressing Enter, and does nothing if the
  tab, page or button changed before you answered. This is on by default (AI panel: *Ask before risky actions*); there
  is also *Ask before every action*.
- Importing from Google Password Manager reports the download, the import and the removal of the exported file
  separately. A leftover export is removed at the next start.

### Building
- Pinned compiler (`rust-toolchain.toml`) and crates (`Cargo.lock`); the build script works on a clean machine and
  stops when a resource is missing. Added a smoke test, third-party notices, a Windows workflow and a script that
  fills in the website's download details from the installer.
