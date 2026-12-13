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
- **Dark mode for websites** is now drawn by the web engine itself, as in the Python Pelagic, instead of by a filter
  that inverted the page's colours. On Amazon and similar shops the filter washed colours out, showed some pictures
  (video posters) as negatives and made each picture a layer of its own, so long pages drew slowly and could use up
  the graphics memory of a smaller computer. Pictures now look as they are; switching dark mode, for one site or for
  all of them, takes effect at once without a reload; Pelagic's own pages are left alone. Frames from other sites
  inside a page (robot checks, sign-in boxes, players, ads) are darkened with it, where they used to stay white.
  (The filter is still used with a WebView2 older than version 100, or when `PELAGIC_DARKMODE_SCRIPT=1` is set.)
- **When part of the web engine stops**, Pelagic recovers instead of leaving a blank page or a window that does
  nothing:
  - a page whose process crashed or ran out of memory loads again by itself. If it crashes again within a minute, a
    bar offers *Reload* instead. A tab in the background is put to sleep and loads when it's opened;
  - a page that stops responding gets a bar with **Reload** (which ends the stuck page) or **Wait**. The bar mentions
    the processor limit if it's on and goes away when the page responds again. It belongs to its tab: it's hidden
    when you switch away, and it comes back if the page is still stuck when you return, or 30 seconds after *Wait*;
  - a crashed toolbar is drawn again;
  - if the engine itself stops, Pelagic saves the tabs and starts again with them. If the engine stops again right
    after, Pelagic says so and closes.
- **No page loaded any more** once the web engine's network process had ended (it can crash, or be stopped by
  security software), until Pelagic was restarted, and meanwhile the engine kept trying to start it again hundreds of
  times a second. Pelagic had put the engine in its processor-limit job only after the network process was running,
  and the engine can't start that process again inside the job. Pelagic now joins the job itself before the engine
  starts: a new network process is up within seconds and open pages carry on. The processor limit still covers the
  whole engine; what Pelagic opens itself (Explorer, a private window, another profile) isn't held by it.
- Crashes, hangs and Pelagic's own errors are written to `problems.log` in the profile folder, with the Pelagic and
  WebView2 versions and the site's name (not the full address). This helps find out what went wrong on another
  computer. A process that every tab shares (the graphics or network process) is written down once, not once per tab.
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
- The AI agent now asks before it places an order. It missed buttons such as *Place your order*, *Book now* and
  *Cancel subscription*, and Amazon-style buttons whose words sit in a separate element. It now reads every name a
  button has, and asks before sending a checkout or card form whatever the button says.
- A web page can no longer give the browser commands. Any site, even in a background tab, could close the window, open
  and close tabs, add bookmarks, bring up the save and print dialogs or start *Summarize* on your AI key, by sending
  the message Pelagic's shortcut script sends or by making up a key press. Only keys you really press count now. The
  blocked-site page's *Unblock* works only from that page, and no other page can be loaded into the toolbar, the AI
  panel, the limiter or the downloads views (by dropping a link on one, say).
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
