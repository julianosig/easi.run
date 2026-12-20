# What sites see

The browser is meant to read, to any site, as an ordinary desktop Google Chrome, without spoofing a single value from
JavaScript: everything a site measures is what this Chrome really is. This page lists what that takes and how public
bot and fingerprint detectors judge it.

## What makes it ordinary

- **Google Chrome** (stable, from Google's signed package), in a normal maximized window with its tab strip and
  omnibox, its own sandbox on, no automation flag (`navigator.webdriver` false; no DevTools TCP endpoint unless the
  session asks for one, only the launcher's private DevTools pipe, for download sizes, the pages a session opens, the agent's reading
  of a page (`inspect_page`) and, where the session has Developer tools, its scripts).
- **WebGL** on Mesa's llvmpipe through ANGLE, a real (software) renderer, never SwiftShader.
- **Online** in every session, with DevTools too: Chrome runs in a network namespace whose only link reaches nothing,
  so `navigator.onLine` is true and the network quality estimate is measured from real requests
  (`navigator.connection.rtt`), while every byte still leaves only through the session's proxy
  ([security](security.md#boundaries)).
- **Storage**: the profile reads as an ordinary disk, so `navigator.storage.estimate()` reports the usual quota.
- **Fonts**: colour emoji, and Chinese, Japanese, and Korean, besides the Latin families.
- **Place**: the time zone and the languages (pages, workers, `Accept-Language`, `Intl`) are those stated
  for where the traffic leaves: the deployment's settings, or those of the egress the person picks for the session
  (what the administrator gave it, or what the country its check found suggests).
  Location, once a page is allowed it, comes from Chrome's own service, which places the browser by the address its
  requests leave from ([security](security.md#boundaries)).
- **Permissions** read as in a fresh profile: notifications, location, and camera read as asked for (`prompt`).

- **A hand**: an agent's desktop tools (`click`, `type_text`, `scroll`, keys) reach the page as a person's input does.
  The display plays them (`display/src/pace.rs`): the pointer travels to where it clicks or scrolls along a slightly
  curved, eased path of 120 to 650 ms, rests 90 to 220 ms, and holds the button 55 to 125 ms; a wheel turns notch by
  notch; a text of up to 600 characters is typed key by key with a typist's uneven gaps and a real Shift, at about
  eight characters a second, faster when it would take more than 12 seconds. A click by element goes by the pointer too,
  when the page shown says the element is on top there
  ([agent compatibility](agent-compatibility.md#the-pace-of-an-agents-input)). That costs about half a second a click.
  An agent needs no Developer tools for any of it, and the page tools (`browser_*`), which only a session with Developer
  tools has, evaluate code in the page's own world, which a page can notice: a session that must read as a person's has
  none.

One thing a page can measure is not an ordinary desktop's by default: how often its screen refreshes (the pace of
`requestAnimationFrame`). A session's screen refreshes at its idle rate while nobody watches (5 frames a second unless
its start says) and at what its viewer takes while someone does (30 unless its start says), where a desktop screen
refreshes at 60 or more. A session that must read as one in this too starts with `idle_fps` and `max_fps` at 60, the
rate the detectors below were first run at. Run again on 2026-11-14 in sessions at the default rates with nobody
watching (5 frames a second), each of them gave the result below.

Against the running stack, `security::pages_see_an_ordinary_chrome` checks the automation flag, Google's brands, WebGL
through ANGLE and not SwiftShader, `navigator.onLine`, the fonts, the permissions, and the deployment's time zone and
languages; `security::a_site_sees_an_ordinary_quota_but_stores_only_a_bounded_amount` checks the storage quota; and
`security::an_egress_is_checked_before_use_and_a_session_leaves_only_through_it` checks an egress's place.

## Detectors (2026-10-21, from a datacenter address, no person at the controls)

| Detector | Result |
|---|---|
| BrowserScan bot detection | every check Normal, no bot detected |
| BrowserScan fingerprint | top authenticity score |
| CreepJS | 0% headless, 0% stealth |
| rebrowser bot detector | every check green |
| deviceandbrowserinfo.com | "You are human" |
| bot.sannysoft.com | every check passed |
| bot.incolumitas.com | `connectionRTT` OK |
| iphey.com | Trustworthy |
| Cloudflare managed challenge (scrapingcourse.com) | passed, mostly without interaction |
