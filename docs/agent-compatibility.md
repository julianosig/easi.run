# Agent compatibility

Measured 2026-10-18 on one x86-64 host (Linux 6.12, Docker 29.9, Yama `ptrace_scope=1`) with Cua Driver
`cua-driver-rs` 0.36.0, Debian Chromium 155.0.8059.79 (Wayland, kiosk, software rendering), and this repository's
compositor. The probes ran in throwaway containers; the hardened topology is proven again by the security tests
(`tests/tests/security.rs`). The browser image has since moved to Google Chrome in an ordinary window (kiosk only
with `BROWSER_KIOSK=1`), and the pinned driver to `cua-driver-rs` 0.88.2, built from its source (commit
`f5c4e1bfbe292157595242c554881ab4505c30e0`) with three changes, below: the probes were not run again with them, and the
agents end-to-end tests (`tests/tests/agents.rs`) drive that browser through that driver's desktop tools.

That driver is compiled once for each version, commit and set of patches (the root Dockerfile's `driver` target) and
published as `ghcr.io/julianosig/easi.run-driver`, with the patches and its recipe beside the binary (`/cua/`); the
agent image takes it from there by digest, its build stops unless the recipe is this repository's, and `--build-arg
CUA_DRIVER=driver` compiles it in place ([`CONTRIBUTING.md`](../CONTRIBUTING.md), Releases).

## What the driver binds

`CUA_DRIVER_RS_ENABLE_WAYLAND=1` selects its native Wayland backend. On a compositor it does not recognize, it refuses
window-targeted input and the page-changing `browser_*` tools unless the compositor attests window identity. The
compositor provides that through the driver's own route, the `cua-inject v1` control socket (`CUA_INJECT_SOCKET`),
plus these globals, offered on the privileged socket only:

| Global | Version | Used for |
|---|---|---|
| `zwlr_foreign_toplevel_manager_v1` | 3 | window listing joined to AT-SPI by title; without it the driver falls back to Chrome's several AT-SPI top-levels and cannot bind a tab |
| `ext_foreign_toplevel_list_v1` | 1 | fallback listing |
| `zwlr_screencopy_manager_v1` | 3 | `get_desktop_state` |
| `zwlr_virtual_pointer_manager_v1` | 2 | desktop-scope pointer input |
| `zwp_virtual_keyboard_manager_v1` | 1 | desktop-scope keys |

The browser's window is maximized over the whole screen, tab strip included, so `get_desktop_state` shows the
window's pixels.

## The pace of an agent's input

A page times every event. The driver sends a click to the display as a point, and a text as one line: applied as they
come, the pointer was on its target in one jump, the button went down and up within a millisecond, and nine characters
were typed in three. The display now plays each line of `cua-inject v1` at a person's pace (`display/src/pace.rs`) and
answers it once that is done, as it always answered once the effect was in:

- **The pointer** travels from where it is, along a slightly curved, eased path of 120 to 650 ms by the distance, with
  a move every 8 to 16 ms, and rests 90 to 220 ms before a press. A button stays down 55 to 125 ms, and a double
  click presses again 70 to 140 ms after its first release. While a button is held (a drag, whose driver spreads its
  own moves), it goes to each point at once.
- **The wheel** turns a notch every 25 to 70 ms, for 3 seconds at most: the rest of a longer scroll turns at once.
- **A text** of up to 600 characters is typed key by key: a key is down 35 to 75 ms, the gaps are uneven and longer
  after a word or a clause, and Shift is pressed around what needs it. It takes about 0.12 s a character, and less
  each when the whole would pass 12 seconds. A longer text goes in at once, as a paste would.
- **A click by element** (`element_token`) moves the pointer too. The driver's release makes the element's accessible
  action, which a page hears as a click that no pointer made, and which for a right or a double click is that same
  plain action. The first change made to the driver here (`scripts/patches/cua-driver-pointer-click.patch`) sends the
  display the element's frame, as the browser gives it now (the `l` line). The pointer goes to its centre, and the
  display asks the browser's launcher (`aim` of `easi_files_v1`) whether the element is on top there, as
  accessibility does not say what covers it: the page shown is asked in a world of its own, which changes nothing it can
  read (`browser/launch/src/aim.js`). It is when what is on top has that frame, or is inside what has it with no
  other control between, through open shadow trees and frames of the same site; in a frame of another site, when the
  frame is on top and nothing of that size is under it. Otherwise (covered, by a popup of the browser's too, as a
  field's suggestions are, off screen, in the browser's own bars, a page that does not answer in half a second) nothing
  is pressed, and the driver makes the accessible action as before: an agent that wants its click to come from the
  pointer scrolls the element into view first. That change also has the driver wait 20 seconds for a line's answer,
  where the release waits 5.

Each session's rhythm is drawn anew, from the system's randomness. The driver's desktop-scope input takes the same
lines, and the same pace; `hover` moves only the agent's drawn cursor, which no page hears. A person's input is never
paced.
`hostile::an_injected_click_travels_rests_and_holds_and_a_scroll_turns_notch_by_notch`,
`hostile::an_injected_text_is_typed_key_by_key_with_a_real_shift` and
`agents::a_click_by_element_goes_by_the_pointer_unless_something_covers_it` check this.

## What the admin does around the driver

Four things the admin does for the driver under this compositor (`admin/src/assist.rs`; the pause read in the
pinned driver's source, the others measured with 0.36.0 and again with 0.88.2).
All but the pause go on the display's injection link: one `cua-inject v1` line on a stream connection of its own
(`Link::Inject`), served as the agent's own socket serves it, refused while a person holds control, and sent only
within the agent's call, which holds the agent's link, so a takeover waits for it.

- **Text beyond ASCII.** The driver's injection client types only printable ASCII, tab and newline (`cua-compositor
  cannot type '—'`). A window-targeted `type_text` of other text goes to the driver with no text, so the driver
  targets it as any (the element focused, or the point clicked, the window's binding checked; the display takes a `t`
  of no text), and the display then types the text with its `u` line, the way it types a person's: a character the
  keymap lacks with the spare key. The `u` line names the same target the driver's `t` does (the process, which the
  display holds to the window the driver's `t` bound it to, refusing one that replaced it), so a window mapped in between gets none of it;
  a call that names no process, nor an element of a snapshot read of one, is left to the driver. The agent gets the driver's answer, counting the characters typed. At most a person's
  text message (1,024 bytes) per call: a longer text is refused (`text_too_long`) before the driver is asked. Text in
  `run_steps`, and into the focused application (below), still reaches the driver's own refusal.
- **A pause between characters.** The driver applies `type_text`'s `delay_ms` only when it types into the focused
  application; into a window it sends the whole text to the display at once. A window-targeted `type_text` that asks
  a pause is refused (`delay_unsupported`) before the driver is asked, rather than typed at the display's pace as if
  the pause had been kept. A `type_text` step inside `run_steps` still reaches the driver alone, whose
  text the display types at its own pace whatever pause the step asks.
- **A click by element that has no action here.** For an element with no press (a menu item that only selects), the
  driver resolves the element, then falls back to an X11 pointer, which the agent's container has none of (`X11
  connection failed`). The admin clicks the centre of the element's frame in the last snapshot it relayed (read with
  `tree_format` `elements` or `both`: the default Markdown carries no frames), and answers as the driver's pixel click.
- **A click or scroll by window pixels.** The driver proves no window screenshot here: it cannot tell that a capture
  is the window's own surface on a compositor it does not know, so a click or scroll by window pixels is refused
  (`screenshot_context_missing`). Only when the driver's reason is that its latest read of the very window the call
  names had no screenshot (`no_screenshot`), or had one it could not prove (`capture_failed` with
  `surface_identity_unproven`, which every capture here is), does the admin click or scroll at that pixel of the window
  (and at an element's centre when a scroll by element falls back to X11); a window never read, read by another
  session, or another than the one named keeps the driver's refusal. Desktop pixels from `get_desktop_state` work
  through the driver itself (its `d` click, `e` wheel, and, for a drag, `n` move and `p` button lines on `cua-inject
  v1`).

Keys and text into the focused application (`scope` `desktop` with no process) the driver sends itself, to the process
the display says has the keyboard (its `q 0` line, answered with the browser's while a window of it shows); with several
windows the display refuses them (`ambiguous-root-pid`), and a call that names the window works (below).

Either click or scroll is the display's `c` or `s` line, which names the process the driver targets the window by, as
`t` does: the display acts only while that process's window is the one shown, what is under the point is its own, and
no pointer grab, held button or drag of files would take the press or wheel elsewhere.

Where the agent acts (a click's point, an element's centre, for keys the last such place) goes to the session's
viewers as `AgentPointer`, at most ten a second each, and the viewer draws the agent's cursor there; no picture the
display composes, records or gives the agent holds it.

## The keyboard while the browser has several windows

A site may open a window of its own (to sign in, to share). Every window of the browser shares its PID, which is all the
driver's release gives the display of the window a keyboard call names, so `type_text`, `press_key` and `hotkey` were
all refused until one window was left (`ambiguous-root-pid`). With the second change made to the driver here
(`scripts/patches/cua-driver-window-keyboard.patch`) they reach the window shown, for a call that names it by its
`window_id` or by an element of it:

- The driver asks the display how many windows are mapped, the number of the one shown, and whether the browser
  acknowledged it as the active one (the `v` line of `cua-inject v1`).
- It then asks the browser, by accessibility, which of its windows is active, and goes on only when that is the call's
  own: the one named and, with an element, the one that is in, whatever window its snapshot was read of. Nothing is
  focused before that. A window that just came up has a second to become the active one.
- The line it then sends names the window by the display's number (`root:<pid>:<number>`). The display refuses it
  (`window-not-shown`) when another one shows by then, and a text or a shortcut under way ends (`target-changed`) when
  one comes up: the keys it holds are let go on the window it was for, and the new one gets none of it.

With one window the same holds, for another may have taken its place since the agent read it: a call that names a window
that closed is refused, and so is one for an element that is gone, which the release looks for again by its place in the
tree.

A call for a window under the one shown is refused (`window-not-shown`, which names the one shown) with nothing pressed
or focused; `close_window` closes the one over it. So is any call for a window while a bubble of the browser's own (a
permission asked, what the lock in the address bar shows) is over one of several: the browser then says none is active.
A window's number is its own: in the release it is the window's place among those open, and named another window once
one before it closed. The first one, and the first snapshot's, are drawn for each run of the driver, so one from before
a restart names nothing. A listing by process has every window of it, also while one of them alone plays sound. A
key for a process alone is one that names no window, even where the driver picked one for it. The change also has the
driver take the
names of the navigation keys (`delete`, `insert`, `home`, `end`, `pageup`, `pagedown` and their aliases), which its
tools advertise and its injection client refused. Clicks and scrolls are as they were: by element, or on the desktop's
pixels.
`hostile::with_several_windows_the_keyboard_reaches_the_one_named_while_it_shows` and
`agents::with_two_windows_the_keyboard_goes_to_the_one_shown_and_only_for_a_call_that_names_it` check this.

## The window list while a tab plays sound, shows an error page, or after its page crashed

The driver finds a listed window's process, its own number for it and its size by matching the window's title to its
accessible title, exactly. Chrome adds a tab's state to the accessible title alone: "Audio playing" while the tab shown
plays sound, "Network error" while it shows the browser's own error page (a host that does not answer, a site that is
down), "Crashed" once its page's process ended (all in the browser's language). The driver then lists the window
with no process, another number and no size, and its tools that name a window take neither: an agent that listed its
windows at such a moment could not act on them.

The admin sees to the listing (`admin/src/agent.rs` `relisted`, `admin/src/assist.rs`). When the driver left a window of
a listing of every window without its process, the admin asks it again for the windows of the browser's process alone,
which the driver lists by their accessibility, with the numbers and sizes its tools take: that answer is given when
each window in it has its process and a size, and otherwise the listing is asked once more as it first was. Nothing
more is asked once a person took control. The admin then fills the listing in (`listed`). The display says, on its `w`
line, the browser's process (which the launcher tells it at each launch, `easi_files_v1` `browser_started`), how many
toplevels are mapped, and the number and size of the one shown. A window listed alone with its process is remembered with that toplevel;
listed without one while that toplevel still shows, it is given back with the process and number it had and the size
the display says. With nothing remembered of the toplevel shown, or with several windows, a window gets the browser's
process alone, which the keyboard tools go by while it is the only one. A display that does not
answer leaves the listing as the driver gave it.
`agents::a_window_first_listed_on_an_error_page_is_one_the_tools_take` and
`agents::a_window_keeps_its_process_in_the_agents_list_while_its_tab_plays_sound` check these.

The driver's own binding of a window to its tab (`get_browser_state`'s `binding_quality`, in a session with Developer
tools) goes by the same titles and is not the admin's to fill in: on an error page it stays `exact` while the browser
has that one window, and falls to `heuristic` (which allows no change to the page) once a second one opens beside it,
as Chrome's downloads bubble does when a navigation from that page turns into a download. A session that starts on an
empty page (`about:blank`, which `start_url` admits beside http(s) addresses) shows no error page to begin with, and
keeps its binding through such a download
(`agents::a_session_started_on_an_empty_page_keeps_its_window_bound_through_a_download`).

## What a page's text field holds

Chrome tells assistive technology what an `<input>`, a `<textarea>`, its address bar or a `role="textbox"` editor holds
through the field's text and an editable state, not through the editable-text interface the driver's release looks for.
Since 0.88 the driver's release reads that state too (trycua/cua#8517 by kruschdev, which a change made here carried
before): their text is their `value`, in `elements[]` and on their row of `tree_markdown`, and a password field's text
is never shown. The third change made to the driver here (`scripts/patches/cua-driver-editable-value.patch`) keeps two
things the release does not. A text area's line breaks show as `\n` on its row (and its backslashes as `\\`, as JSON
escapes them), so its row stays one line where the release breaks it at each; its `elements[]` keep the text as it is.
And a closed `<select>`, a `combo box` that says what it holds only by which option is selected in its list, which
Chrome keeps under it and hides: that option's text is its `value`.
`agents::what_an_agent_typed_into_a_labelled_field_is_its_value_and_a_password_never_shows` checks this against the
running stack.

## Acting on what a read saw

Since 0.61.0, a `get_window_state` read that returns its tree gives it a revision: `ui_tree_revision`, an integer in
`structuredContent` and after `snapshot_id=` on the answer's first line. It stays while later reads of the same window
and view return the tree the latest one did, and moves when a read sees the tree change (a `since` read compares with
the snapshot it names, so its `no_change` can come with a newer revision): an action names the revision of the latest
read. A read of the screenshot alone leaves it. `click`, `type_text`, `press_key`, `hotkey` and `scroll` take it as an
optional argument: named, the driver compares it with the window's current one before any input and refuses the action
with `isError` and `structuredContent.refusal.code` `stale_revision` (`reason` `changed`; `no_revision` when the driver
has none for the window, as after its restart; `unknown_window` when the action names no window, nor a token from a
read it remembers) when a later read moved past it. It guards against what a read
saw change, not against changes no read has seen yet: an agent that wants that reads again first. Left out, the action
runs as before. The admin passes it through as it comes, and an action it refuses never reaches the admin's own typing
of characters outside ASCII. `agents::an_action_on_a_revision_a_later_read_moved_past_is_refused_before_any_input`
checks, against the running stack, that a refused action leaves the page without a single event.

## Rich-text `contenteditable` editors

Two things come up when driving rich-text `<div contenteditable="true">` editors through the desktop tools:

- **Editors whose token is not an `entry`.** Draft.js and Lexical set `role="textbox"` on the editable root, which
  exposes an AT-SPI `entry` that `type_text` can focus by `element_token`. ProseMirror (`<div class="ProseMirror"
  contenteditable="true">` without `role="textbox"`) and inner blocks of a rich-text editor resolve to `paragraph` or
  `section`, and `type_text` by that token is refused with `AT-SPI Component.GrabFocus returned false`. Clicking inside
  the editor first and calling `type_text` with `pid` and `window_id` alone works.
- **Long `type_text` calls.** A window-targeted `type_text` has 4.5 s from when its line began, besides the pace of a
  short one, for the window to read its keys, inside the driver's 20 s wait, and Chrome reads about 4,000 characters a
  second at `idle_fps=5`. A text of up to about 17,000 characters is typed whole (measured on a `<textarea>`, Draft.js
  and Lexical); a longer one is cut with `target-not-reading` when that time is up, and what was typed until then stays
  in the page, so longer texts go in parts. A window that reads nothing at all for 2 s is given up on at once. An answer
  of `ok` says the keys were sent, and that Chrome said it handled them or the time for it to say so ran out: a heavy
  editor can keep the page's main thread busy applying them for much longer before the whole text shows (45 to 90 s for
  8,000 characters on the Lexical playground with its debug tree open).

## Screenshots

The driver answers `get_desktop_state` with a 32-bit PNG that it barely compresses: about 300 kB for a page at
1280x800. The admin answers the same picture as a PNG of 256 colours (`admin/src/shots.rs`), about a quarter of that
(11 pages: 2,930 kB as the driver made them, 802 kB as answered), for some 50 ms of one processor a screenshot, one
at a time. It is still a PNG of the display's own size, so a point read from it is the same point for the driver,
whose own capture the click is checked against.

It loses colour: the 256 are chosen for each picture, so two colours that are close (two shades of a status, the
bands of a heatmap, a faint marker) can come out as one. Text reads the same: both programs' models transcribed 64
codes of 64 from it, at 10 to 16 pixels and several contrasts, as from the driver's own. Nothing asks for the
driver's own picture instead (its `screenshot_out_file` writes one, to a file in the agent's own container that
nothing here reads back; one that could not be made smaller is answered as the driver made it): an agent that needs
what a colour is exactly has what the page says of it (a style in its markup, read
with `inspect_page`), which a canvas or an image does not say. A `capture_id` binds a click to the driver's capture,
which the answered picture is in everything but its colours.

What it saves is mostly not on the wire: Codex and Claude Code keep every tool answer in the conversation's file for
good, and screenshots were 11 of the 14.5 GB of one conversation of eleven days. A picture that is not a still PNG
of eight bits a channel in colour, that has anything see-through or says how its colours are to be read, or that
would not come out smaller, is answered as it came.

## The DevTools finding

`inspect_page` needs none of this: it reads a page over the launcher's private pipe in every session. `run_javascript`,
which an agent gets only here, runs a script over that same pipe, in the page's own world. The driver's `browser_*` tools (exact tab binding,
navigation, DOM refs), which no agent is given, need Chrome's DevTools endpoint and prove its
ownership by reading `/proc/<chromium>/fd`. Linux allows that only to the same uid, or to `CAP_SYS_PTRACE` **and**
`CAP_DAC_READ_SEARCH` (the directory is mode 0500). A Cua Driver in its own uid E, as the design ([`design.md`](design.md) §3.1) first
proposed, is refused (`browser_binding_ambiguous`); `CAP_SYS_PTRACE` alone was measured insufficient, and
`CAP_DAC_READ_SEARCH` is the capability behind the `open_by_handle_at` container escape, so it is not granted.

The resulting design choice: DevTools is a per-session choice, off by default.

- **Without DevTools (default).** The design's arrangement: the driver runs as uid E with no capability and no DevTools
  port exists. Measured working: `list_windows`, `get_window_state` (AT-SPI tree), `click` by element and at desktop
  coordinates, `type_text` and `press_key`/`hotkey` through `cua-inject`, desktop-scope `scroll`, and
  `get_desktop_state` (measured in kiosk mode). Chrome now shows its tab strip and omnibox, so the agent navigates as
  a person does (`Ctrl+L`, typing, `Enter`).
- **With DevTools.** Chrome listens on loopback only, in its own namespace; the driver reaches it through the
  launcher's endpoint on the browser container's loopback, which Chrome also holds. The driver runs in a separate `agent`
  container with Chrome's uid and no capability, which Chrome's uid cannot reach into; [security](security.md#boundaries)
  (Agent) and [topology](topology.md) say how it is kept apart. Measured working: `browser_prepare` (`listening_socket_pid` ownership proof),
  `binding_quality: exact`, `browser_cdp` (`Page.navigate` to an HTTPS page, `Runtime.evaluate`, the methods its own
  policy lets through), plus everything of the default mode. Since 0.88 the release has `browser_cdp` in place of
  `browser_type`, `browser_click` and `browser_navigate`, and reads a page as the browser's accessibility tree in place
  of `semantic_v2`.
  A page read (`get_browser_state` with `include_snapshot`) is the tab's tree as text, a line for each node with its
  role, name, DOM node and bounds, in 0.1 to 0.25 s on the pages measured (a feed, a catalog of 200 entries, a page
  nested 200 deep, which comes whole). A long one is cut, ending `… refine with query`, with no continuation, and a
  `query` keeps only the lines that match. `agents::a_page_read_comes_at_once_and_a_query_reaches_what_it_cut` checks
  this against the running stack. The release binds a window's selected tab by asking its tabs whether their page is
  visible (`document.visibilityState`, trycua/cua#10418), which a change made here did for tabs that share a title;
  that change and the one for a dense page's read (`page_occluded`, which the release no longer computes) were
  dropped with 0.88.2, as was the person's pace of the page tools' input: `browser_cdp` sends what it is asked at once,
  and no agent is given it.
  The driver's release removed its `page` tool's script action (0.47.20), which `run_javascript` ran on. A script
  now goes the way `inspect_page`'s question does: from the admin to the display to the browser's launcher, which
  evaluates it in the page shown, in the page's own world, over its private DevTools pipe, and only in a session with
  Developer tools (`browser/launch/src/cdp.rs`, `Pages::run_script`). Its answer reads as the driver's did
  (`cdp.runtime.evaluate.user_gesture: ...`). With several tabs it runs on the page of the one that shows, and one
  that waits for ever (a promise nothing settles) is given up within about forty seconds, its call answering so and
  the session going on. One that runs on without yielding (a loop that does not end) keeps its page from answering
  anyone while it runs, a person who took control meanwhile too: the browser ends that evaluation when its thirty
  seconds are over (`Runtime.evaluate`'s `timeout`, which ends that script's own run and nothing else the page
  executes), and the page answers again. What a script set going and left (a timer, a promise's continuation) is the
  page's from then on, and is not ended.
  `agents::developer_tools_let_an_agent_run_a_script_on_the_page`,
  `agents::a_script_runs_on_the_page_of_the_tab_that_shows`,
  `agents::a_script_that_never_ends_is_given_up_and_the_session_goes_on` and
  `agents::a_script_that_never_yields_is_ended_in_its_page_when_its_time_is_over` check these.
