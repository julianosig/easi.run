<script module lang="ts">
  /** What is being written for one chat in the box under its terminal: the draft, whether a request is being sent, what
   *  became of the last that did not arrive (a message's key), and those that may have reached the program. */
  class Composed {
    draft = $state('');
    sending = $state(false);
    note: '' | 'chat.compose.failed' | 'chat.compose.tooLong' = $state('');
    unsure: string[] = $state([]);
  }
  /** By `<session>:<chat>`, for as long as this page is open: a panel that closes, or shows another session, loses
   *  none of it. */
  const composed = new Map<string, Composed>();
  function composedFor(key: string): Composed {
    let found = composed.get(key);
    if (!found) composed.set(key, (found = new Composed()));
    return found;
  }
</script>

<script lang="ts">
  // A session's chat (admin/src/chat.rs): its program's own terminal over the screen, at the bottom or at the side, as this
  // browser last left it (chatPanel.ts). Hiding it leaves the program running, and only that program exiting or the session stopping ends it; the screen stays under it. What the terminal shows comes from the program, and may
  // quote a page: its links open only as web pages, and it may write the clipboard, never read it.
  import { isDark, watchTheme } from '../../../i18n/theme.ts';
  import { i18n, t } from '../i18n/index.svelte.ts';
  import Button from './Button.svelte';
  import { clampShare, clampTransparency, loadPanel, MAX_SHARE, MAX_TRANSPARENCY, savePanel, SIDE_FROM_WIDTH } from './chatPanel.ts';
  import Icon from './Icon.svelte';
  import { covering } from './covering.svelte.ts';
  import { ICONS } from './icons.ts';
  import ProductLogo from './ProductLogo.svelte';
  import { api, formatSize, statusOf, type ChatInfo } from './api.ts';
  import { feedsComposition } from '../input.ts';

  let {
    id,
    chat,
    shown,
    ducked = false,
    live = true,
    coversBottom = $bindable(0),
    coversSide = $bindable(0),
    left = 0,
    onHide,
    onSwitch,
    onEnded,
  }: { id: string; chat: ChatInfo; shown: boolean; /** Out of sight for a moment, at once and without ending anything: the session's bar is out. */ ducked?: boolean; /** Whether the session's stream is connected, which tells it what the admin changes. */ live?: boolean; /** What the page's left keeps from it, in pixels: a sidebar's. */ left?: number; coversBottom?: number; coversSide?: number; onHide: () => void; /** Another account is asked for, to open in this chat's place. */ onSwitch: () => void; onEnded: () => void } = $props();

  /** The terminal on the page's own paper: ink, its cursor coral, the person's, its selection the brand's. Each colour reads
   *  on white, and the terminal keeps whatever a program asks for readable (`minimumContrastRatio`). */
  const TERMINAL = {
    // Clear: the panel behind it is its paper, and how much of the screen shows through.
    background: '#ffffff00',
    foreground: '#14284b',
    cursor: '#f06445',
    cursorAccent: '#ffffff',
    selectionBackground: 'rgba(36, 87, 245, 0.2)',
    selectionForeground: '#14284b',
    black: '#14284b',
    red: '#b91c1c',
    green: '#15803d',
    yellow: '#b45309',
    blue: '#2457f5',
    magenta: '#7c3aed',
    cyan: '#0e7490',
    white: '#44546e',
    brightBlack: '#5b6b85',
    brightRed: '#dc2626',
    brightGreen: '#16a34a',
    brightYellow: '#d97706',
    brightBlue: '#1a45d6',
    brightMagenta: '#9333ea',
    brightCyan: '#0891b2',
    brightWhite: '#5b6b85',
  };

  /** The same on the dark paper. */
  const TERMINAL_DARK = {
    // Clear as well, its colour what programs' text is kept readable against.
    background: '#0c0c0e00',
    foreground: '#ededef',
    cursor: '#f06445',
    cursorAccent: '#ffffff',
    selectionBackground: 'rgba(79, 129, 255, 0.35)',
    selectionForeground: '#ededef',
    black: '#3f3f46',
    red: '#ff7b72',
    green: '#3fb950',
    yellow: '#d29922',
    blue: '#79a6ff',
    magenta: '#c297ff',
    cyan: '#39c5cf',
    white: '#d4d4d8',
    brightBlack: '#8b8b93',
    brightRed: '#ffa198',
    brightGreen: '#56d364',
    brightYellow: '#e3b341',
    brightBlue: '#a5c2ff',
    brightMagenta: '#d2a8ff',
    brightCyan: '#56d4dd',
    brightWhite: '#fafafa',
  };
  const palette = () => (isDark() ? TERMINAL_DARK : TERMINAL);

  let panel = $state(loadPanel());
  // Every background a program paints in the terminal shows the screen through as much as the panel does (see
  // `clearTerminalCells` in vite.config.ts), read by the renderer each time it draws.
  $effect(() => {
    (globalThis as { __terminalCellOpacity?: number }).__terminalCellOpacity = 1 - panel.transparency / 100;
    redraw();
  });
  let windowWidth = $state(window.innerWidth);
  const uid = $props.id();
  // What the session's folder takes on disk (admin/src/chat.rs, `folder`), every account's chat in the session working
  // in it, and what this chat's account's home takes besides. Asked as the chat shows and each minute while it does, for
  // this session and account: another account's chat starts again from nothing. A count that did not come shows nothing.
  let folderBytes: number | null = $state(null);
  let accountBytes: number | null = $state(null);
  // The account alone, not the chat's whole record, which every change of the session's state replaces.
  const account = $derived(chat.account);
  /** Whether this chat collaborates with the other chats that do: as the admin last told every page of it. */
  const collaborating = $derived(chat.collaborate === true);
  /** Set while a change is asked: one at a time. */
  let collaborateAsking = $state(false);
  async function collaborate(on: boolean) {
    // What it lets the agent do is said before it is turned on, on a touch screen too, where no tooltip shows.
    if (on && !confirm(t('chat.collaborate.confirm'))) return;
    collaborateAsking = true;
    try {
      // The box changes as the admin tells this page, as it tells every other page of this chat.
      await api('PUT', `/api/sessions/${id}/chat/collaborate`, { chat: chat.opened, on });
    } catch {
      // Not changed: the box keeps what was last told.
    } finally {
      collaborateAsking = false;
    }
  }
  let aboutFolder = $state(false);
  // Escape closes its explanation under a pointer too, until the pointer has left.
  let folderHushed = $state(false);
  $effect(() => {
    if (!shown) return;
    // Read here, so another account's chat in this place asks anew.
    void account;
    let gone = false;
    folderBytes = null;
    accountBytes = null;
    const count = (bytes: unknown) => (typeof bytes === 'number' && Number.isFinite(bytes) && bytes >= 0 ? bytes : null);
    const ask = () =>
      api<{ bytes?: unknown; account_bytes?: unknown }>('GET', `/api/sessions/${id}/chat/folder`).then(
        (answer) => {
          if (gone) return;
          folderBytes = count(answer?.bytes);
          accountBytes = count(answer?.account_bytes);
        },
        () => {},
      );
    void ask();
    const timer = setInterval(ask, 60_000);
    return () => {
      gone = true;
      clearInterval(timer);
    };
  });
  let windowHeight = $state(window.innerHeight);
  /** At the bottom, the space it leaves at either side (its right one is `right-2`), so it reads as a card. */
  const BOTTOM_GAP = 8;
  // Too narrow for the side, it sits at the bottom, and goes back when there is room.
  const roomy = $derived(windowWidth >= SIDE_FROM_WIDTH);
  const view = $derived(roomy ? panel.view : 'bottom');
  const length = $derived(view === 'side' ? windowWidth : windowHeight);
  const share = $derived(clampShare(panel.shares[view], view, length));
  const place = $derived(
    view === 'side'
      ? `inset-y-0 right-0 rounded-l-2xl border-l shadow-[-24px_0_60px_-24px_var(--chat-shadow)] ${shown ? '' : 'invisible translate-x-full'}`
      : `right-2 bottom-0 rounded-t-2xl border-x border-t shadow-[0_-24px_60px_-24px_var(--chat-shadow)] ${shown ? '' : 'invisible translate-y-full'}`,
  );

  $effect(() => {
    coversBottom = view === 'bottom' ? share * windowHeight : 0;
    coversSide = view === 'side' ? share * windowWidth : 0;
  });

  const resize = (to: number) => {
    panel.shares[view] = clampShare(to, view, length);
  };
  const dragged = (e: PointerEvent) => {
    const handle = e.currentTarget as HTMLElement;
    if (!handle.hasPointerCapture(e.pointerId)) return;
    resize(view === 'side' ? (windowWidth - e.clientX) / windowWidth : (windowHeight - e.clientY) / windowHeight);
  };
  const stepped = (e: KeyboardEvent) => {
    const grows = view === 'side' ? 'ArrowLeft' : 'ArrowUp';
    const shrinks = view === 'side' ? 'ArrowRight' : 'ArrowDown';
    if (e.key !== grows && e.key !== shrinks) return;
    e.preventDefault();
    resize(share + (e.key === grows ? 0.02 : -0.02));
    savePanel(panel);
  };

  /** The pictures a paste may bring (a screenshot, a picture copied from a page), and the largest the admin takes
   *  (admin/src/chat.rs, `MAX_PICTURE`). One past SHRINK_FROM goes at most SHRUNK_SIDE pixels on its longer side, as
   *  much as the programs look at (Claude reads 1568, Codex less), as a JPEG (a PNG when it has clear parts): a
   *  screenshot of a large screen goes in a few hundred kilobytes, quick over a slow way up (a phone's, a tunnel's),
   *  where it shares the connection with the screen, and the chats' pictures share a few megabytes on the server. */
  /** The most a request may take as it is sent, in bytes of its JSON string: the admin types at most 60 KiB
   *  (admin/src/collab.rs, `MAX_TYPED`), and the whole body stays within the API's 64 KiB. */
  const MAX_DRAFT_BYTES = 61_000;
  const PICTURE_TYPES = new Set(['image/png', 'image/jpeg', 'image/gif', 'image/webp']);
  const MAX_PICTURE = 5_000_000;
  const SHRINK_FROM = 400_000;
  const SHRUNK_SIDE = 1568;
  /** What became of the last picture pasted, when it did not reach the chat: shown a moment. */
  let pictureNote = $state('');
  let pictureNoteTimer = 0;
  const notePicture = (text: string) => {
    pictureNote = text;
    window.clearTimeout(pictureNoteTimer);
    pictureNoteTimer = window.setTimeout(() => (pictureNote = ''), 6000);
  };
  /** Whether `picture` moves, or may: a GIF, an animated PNG (an `acTL` chunk before its first frame, or chunks that do
   *  not reach a frame) or an animated WebP (its extended header's animation flag), which a still would cut to one
   *  frame. */
  async function moving(picture: File): Promise<boolean> {
    if (picture.type === 'image/gif') return true;
    if (picture.type !== 'image/png' && picture.type !== 'image/webp') return false;
    // A WebP says it in its first 21 bytes; a PNG's chunks are walked to its first frame.
    const head = new Uint8Array(await (picture.type === 'image/webp' ? picture.slice(0, 32) : picture).arrayBuffer());
    const text = (at: number, length: number) => String.fromCharCode(...head.subarray(at, at + length));
    if (picture.type === 'image/webp') return text(12, 4) === 'VP8X' && ((head[20] ?? 0) & 0x02) !== 0;
    // The chunks before the first frame: length, type, data, checksum.
    for (let at = 8; at + 8 <= head.length; ) {
      const length = (((head[at] ?? 0) << 24) | ((head[at + 1] ?? 0) << 16) | ((head[at + 2] ?? 0) << 8) | (head[at + 3] ?? 0)) >>> 0;
      const type = text(at + 4, 4);
      if (type === 'acTL') return true;
      if (type === 'IDAT') return false;
      at += 12 + length;
    }
    return true;
  }
  /** `picture`, smaller when it is large (not an animation, which a still would cut short). */
  async function smaller(picture: File): Promise<Blob> {
    if (picture.size <= SHRINK_FROM) return picture;
    try {
      if (await moving(picture)) return picture;
      const bitmap = await createImageBitmap(picture);
      const scale = Math.min(1, SHRUNK_SIDE / Math.max(bitmap.width, bitmap.height));
      const canvas = document.createElement('canvas');
      canvas.width = Math.max(1, Math.round(bitmap.width * scale));
      canvas.height = Math.max(1, Math.round(bitmap.height * scale));
      const drawn = canvas.getContext('2d', { willReadFrequently: true });
      if (!drawn) return picture;
      drawn.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
      bitmap.close();
      // A JPEG has no transparency: a picture with clear parts stays a PNG, only smaller.
      const pixels = drawn.getImageData(0, 0, canvas.width, canvas.height).data;
      let clear = false;
      for (let alpha = 3; alpha < pixels.length && !clear; alpha += 4) clear = (pixels[alpha] ?? 255) < 255;
      const type = clear ? 'image/png' : 'image/jpeg';
      const shrunk = await new Promise<Blob | null>((done) => canvas.toBlob(done, type, 0.85));
      return shrunk && shrunk.size < picture.size ? shrunk : picture;
    } catch {
      return picture;
    }
  }
  /** Sends a pasted picture to the folder of the chat it was pasted into (`opened`, the one its terminal is for: another
   *  opened in its place meanwhile gets nothing), then pastes its path there (`paste`, which says whether the terminal
   *  the picture was pasted into is still the one open, and pastes nothing given none): Claude Code and Codex take a
   *  picture's path pasted as the picture itself, and any program can open it. */
  async function sendPicture(picture: File, opened: string, paste: (path: string | null) => boolean) {
    const sent = await smaller(picture);
    if (sent.size > MAX_PICTURE) {
      notePicture(t('chat.picture.tooLarge', { size: formatSize(MAX_PICTURE, i18n.locale) }));
      return;
    }
    if (!paste(null)) {
      notePicture(t('chat.picture.failed'));
      return;
    }
    try {
      const into = `/api/sessions/${id}/chat/pictures?chat=${encodeURIComponent(opened)}`;
      const { path } = await api<{ path: string }>('POST', into, sent);
      if (!paste(path)) notePicture(t('chat.picture.failed'));
    } catch {
      notePicture(t('chat.picture.failed'));
    }
  }

  /** How the admin ends a terminal (admin/src/chat.rs). */
  const CLOSE_ENDED = 4000;
  const CLOSE_REPLACED = 4001;

  let host: HTMLDivElement | undefined = $state();
  let status: 'opening' | 'open' | 'replaced' | 'lost' = $state('opening');
  /** The chat the open terminal is for (`ChatInfo.opened`), which the admin checked as it opened. */
  let socketChat = $state('');
  /** What is being written in the box under the terminal for this chat, kept apart from this panel (see `Composed`), so
   *  that switching sessions loses none of it; a chat that took this one's place has its own. */
  const box = $derived(composedFor(`${id}:${chat.opened}`));
  let draftBox: HTMLTextAreaElement | undefined = $state();
  /** Sends what was written to the chat's program, as the admin types a message from another chat into it
   *  (admin/src/chat.rs, `say`): out of the terminal's history, as a paste, then Enter. Kept until it arrived. */
  async function sendDraft() {
    const entry = box;
    // Only from the terminal this page holds, and only while it is the chat the page shows: one opened in another window
    // is that window's, and one that took this one's place is not yet the terminal seen here.
    if (entry.draft.trim() === '' || entry.sending || status !== 'open' || socketChat !== chat.opened) return;
    // A request put back with what was written since may be longer than the admin types.
    if (new TextEncoder().encode(JSON.stringify(entry.draft)).length > MAX_DRAFT_BYTES) {
      entry.note = 'chat.compose.tooLong';
      return;
    }
    const text = entry.draft;
    // Out of the box at once: what is written next is the next request.
    entry.draft = '';
    entry.note = '';
    entry.sending = true;
    try {
      await api('POST', `/api/sessions/${id}/chat/say`, { chat: chat.opened, text });
    } catch (failure) {
      // Refused as asked (a 4xx), it never reached the program: back in the box, before whatever was written since,
      // whatever its length. Any other failure may have come after it was typed: kept apart, said so, and put back
      // only when asked, so that it is never sent twice unseen.
      const code = statusOf(failure);
      if (code !== undefined && code >= 400 && code < 500) {
        entry.draft = entry.draft === '' ? text : `${text}\n${entry.draft}`;
        entry.note = 'chat.compose.failed';
      } else {
        entry.unsure = [...entry.unsure, text];
      }
    } finally {
      entry.sending = false;
    }
  }
  let connect = () => {};
  let fit = () => {};
  /** Draws the terminal's cells again. */
  let redraw = () => {};
  let focus = () => {};

  const web = (uri: string) => {
    try {
      const { protocol } = new URL(uri);
      if (protocol === 'https:' || protocol === 'http:') window.open(uri, '_blank', 'noopener');
    } catch {
      // Not an address: nothing to open.
    }
  };

  $effect(() => {
    const element = host;
    if (!element) return;
    let gone = false;
    let socket: WebSocket | null = null;
    let cleanup = () => {};
    void (async () => {
      const [{ Terminal }, { FitAddon }, { WebLinksAddon }, { ClipboardAddon }, { WebglAddon }] = await Promise.all([
        import('@xterm/xterm'),
        import('@xterm/addon-fit'),
        import('@xterm/addon-web-links'),
        import('@xterm/addon-clipboard'),
        import('@xterm/addon-webgl'),
      ]);
      // Measured once, as the terminal opens: the font must be there by then.
      await document.fonts.load("13px 'Geist Mono Variable'").catch(() => {});
      if (gone) return;
      const terminal = new Terminal({
        allowProposedApi: true,
        allowTransparency: true,
        cursorBlink: true,
        fontFamily: "'Geist Mono Variable', monospace",
        fontSize: 13,
        minimumContrastRatio: 4.5,
        scrollback: 0,
        linkHandler: { activate: (_, uri) => web(uri) },
        theme: palette(),
      });
      // Told the background, a program paints its own shades of it, which no transparency reaches: left to guess, it
      // leaves the cells clear, and the panel shows through all of them.
      terminal.parser.registerOscHandler(11, (data) => data === '?');
      const sizing = new FitAddon();
      terminal.loadAddon(sizing);
      terminal.loadAddon(new WebLinksAddon((_, uri) => web(uri)));
      terminal.loadAddon(
        new ClipboardAddon(undefined, {
          readText: async () => '',
          writeText: async (_, text) => navigator.clipboard.writeText(text),
        }),
      );
      terminal.open(element);
      // A picture pasted has no text the terminal could send: it goes to the chat as a file, and its path is pasted.
      // Text, when the clipboard has some too, goes as text, as before.
      const pasted = (e: ClipboardEvent) => {
        const data = e.clipboardData;
        if (!data || data.getData('text/plain') !== '') return;
        const picture = [...data.files].find((file) => PICTURE_TYPES.has(file.type));
        if (!picture) return;
        e.preventDefault();
        e.stopImmediatePropagation();
        // Into the terminal it was pasted into alone, open then: one that closed or was opened again meanwhile gets
        // nothing.
        const into = socket;
        if (into?.readyState !== WebSocket.OPEN) {
          notePicture(t('chat.picture.failed'));
          return;
        }
        void sendPicture(picture, socketChat, (path) => {
          if (gone || socket !== into || into.readyState !== WebSocket.OPEN) return false;
          if (path !== null) terminal.paste(path);
          return true;
        });
      };
      element.addEventListener('paste', pasted, true);
      // The page's style rules allow no <style> element, which the terminal's other renderer writes: without WebGL it
      // still shows its text, plainer.
      try {
        const webgl = new WebglAddon();
        webgl.onContextLoss(() => webgl.dispose());
        terminal.loadAddon(webgl);
      } catch {
        // No WebGL here.
      }
      const sendSize = () => {
        if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ cols: terminal.cols, rows: terminal.rows }));
      };
      fit = () => {
        if (element.clientWidth > 0 && element.clientHeight > 0) sizing.fit();
      };
      focus = () => terminal.focus();
      // Under a program that reads the mouse, the terminal reports a wheel turn as one step however far it went, where
      // a desktop terminal reports one per line: a program that scrolls a few lines a step (Codex) crawls. Each turn
      // goes on as one step per line it covers, a trackpad's as a wheel's.
      let partial = 0;
      let stepping = false;
      terminal.attachCustomWheelEventHandler((ev) => {
        // Tracking that reports the wheel at all (X10 does not), and a vertical turn (Shift makes it horizontal).
        const reports = ['vt200', 'drag', 'any'].includes(terminal.modes.mouseTrackingMode);
        if (stepping || !reports || ev.deltaY === 0 || ev.shiftKey) return true;
        const target = ev.currentTarget;
        const cell = element.clientHeight / Math.max(1, terminal.rows);
        if (!target || cell <= 0) return true;
        let lines = ev.deltaY;
        if (ev.deltaMode === WheelEvent.DOM_DELTA_PIXEL) lines /= cell;
        else if (ev.deltaMode === WheelEvent.DOM_DELTA_PAGE) lines *= terminal.rows;
        partial += lines;
        const steps = Math.trunc(partial);
        partial -= steps;
        stepping = true;
        for (let i = 0; i < Math.min(Math.abs(steps), terminal.rows); i++) {
          const one = {
            deltaY: Math.sign(steps),
            deltaMode: WheelEvent.DOM_DELTA_LINE,
            clientX: ev.clientX,
            clientY: ev.clientY,
            ctrlKey: ev.ctrlKey,
            altKey: ev.altKey,
            metaKey: ev.metaKey,
          };
          target.dispatchEvent(new WheelEvent('wheel', { ...one, bubbles: true, cancelable: true }));
        }
        stepping = false;
        return false;
      });
      terminal.onResize(sendSize);
      const encoder = new TextEncoder();
      const typed = terminal.onData((data) => {
        if (socket?.readyState === WebSocket.OPEN) socket.send(encoder.encode(data));
      });
      const raw = terminal.onBinary((data) => {
        if (socket?.readyState === WebSocket.OPEN) socket.send(Uint8Array.from(data, (c) => c.charCodeAt(0)));
      });
      connect = () => {
        status = 'opening';
        terminal.reset();
        const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
        socketChat = chat.opened;
        const opened = new WebSocket(`${scheme}://${location.host}/ws/sessions/${id}/chat?chat=${encodeURIComponent(socketChat)}`);
        opened.binaryType = 'arraybuffer';
        socket = opened;
        opened.onopen = () => {
          status = 'open';
          fit();
          sendSize();
          // Not away from the box a request is being written in.
          if (shown && document.activeElement !== draftBox) terminal.focus();
        };
        opened.onmessage = (e) => {
          if (e.data instanceof ArrayBuffer) terminal.write(new Uint8Array(e.data));
        };
        opened.onclose = (e) => {
          if (gone || socket !== opened) return;
          if (e.code === CLOSE_ENDED) onEnded();
          else status = e.code === CLOSE_REPLACED ? 'replaced' : 'lost';
        };
      };
      const looks = watchTheme(() => (terminal.options.theme = palette()));
      redraw = () => terminal.refresh(0, terminal.rows - 1);
      redraw();
      const observer = new ResizeObserver(() => fit());
      observer.observe(element);
      fit();
      connect();
      cleanup = () => {
        element.removeEventListener('paste', pasted, true);
        window.clearTimeout(pictureNoteTimer);
        looks();
        observer.disconnect();
        typed.dispose();
        raw.dispose();
        terminal.dispose();
      };
    })();
    return () => {
      gone = true;
      socket?.close();
      cleanup();
    };
  });

  $effect(() => {
    if (shown) {
      fit();
      focus();
    }
  });
</script>

<svelte:window bind:innerWidth={windowWidth} bind:innerHeight={windowHeight} />

<section
  class="fixed z-10 flex flex-col border-(--chat-line) {ducked ? 'invisible transition-none' : 'transition-[translate,visibility] duration-200 ease-out motion-reduce:transition-none'} {place}"
  style:height={view === 'bottom' ? `${share * 100}dvh` : undefined}
  style:width={view === 'side' ? `${share * 100}vw` : undefined}
  style:left={view === 'bottom' ? `${left + BOTTOM_GAP}px` : undefined}
  style:background-color="color-mix(in srgb, var(--color-paper) {100 - panel.transparency}%, transparent)"
  style:--chat-line="color-mix(in srgb, var(--color-line) {100 - panel.transparency}%, transparent)"
  style:--chat-shadow="rgb(20 40 75 / {0.45 * (1 - panel.transparency / 100)})"
  aria-label={t('chat.label')}
  aria-hidden={!shown || ducked}
  inert={!shown || ducked || covering.count > 0}
>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions: a separator that moves is a control. -->
  <div
    class="group absolute z-10 flex touch-none items-center justify-center outline-none {view === 'side'
      ? 'inset-y-0 -left-1.5 w-3 cursor-col-resize'
      : 'inset-x-0 -top-1.5 h-3 cursor-row-resize'}"
    role="separator"
    tabindex="0"
    aria-orientation={view === 'side' ? 'vertical' : 'horizontal'}
    aria-label={t('chat.resize')}
    aria-valuemin={0}
    aria-valuemax={MAX_SHARE * 100}
    aria-valuenow={Math.round(share * 100)}
    onpointerdown={(e) => {
      e.preventDefault();
      e.currentTarget.setPointerCapture(e.pointerId);
    }}
    onpointermove={dragged}
    onpointerup={() => savePanel(panel)}
    onkeydown={stepped}
  >
    <span
      class="rounded-full bg-line transition-colors group-hover:bg-accent group-focus-visible:bg-accent group-active:bg-accent {view === 'side'
        ? 'h-10 w-1'
        : 'h-1 w-10'}"
    ></span>
  </div>
  <header class="@container relative flex h-12 shrink-0 items-center gap-2.5 pl-4 pr-2">
    <ProductLogo product={chat.product} />
    <span class="flex min-w-0 flex-1 items-baseline gap-2">
      <!-- The account's name gives way first, then the product's: a narrow window keeps every control. -->
      <span class="truncate text-sm font-semibold">{t(`chat.product.${chat.product}`)}</span>
      <span class="shrink-[99999] truncate text-[13px] text-muted">{chat.name}</span>
    </span>
    <!-- The session's folder and the account's home: what each takes, and what they are on a hover or a tap. A narrow
         panel does without it. -->
    {#if folderBytes !== null || accountBytes !== null}
      <span class="group relative hidden shrink-0 @2xl:block">
        <button
          type="button"
          class="flex items-center gap-1.5 rounded-md px-1 py-0.5 text-[13px] tabular-nums text-muted transition-colors hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          aria-label={[
            folderBytes !== null ? t('chat.folder', { size: formatSize(folderBytes, i18n.locale) }) : '',
            accountBytes !== null ? t('chat.account', { size: formatSize(accountBytes, i18n.locale) }) : '',
          ]
            .filter(Boolean)
            .join('. ')}
          aria-describedby="{uid}-folder-help"
          aria-expanded={aboutFolder}
          onclick={() => (aboutFolder = !aboutFolder)}
          onblur={() => (aboutFolder = false)}
          onpointerleave={() => (folderHushed = false)}
          onkeydown={(e) => {
            if (e.key !== 'Escape') return;
            aboutFolder = false;
            folderHushed = true;
          }}
        >
          <Icon d={ICONS.folder} class="size-4" />
          <span aria-hidden="true">
            <!-- What each number is, by its initial: the full words are in the label and the help. -->
            {#if folderBytes !== null}<span class="text-[11px] font-semibold uppercase">{t('chat.folder.short')}</span>{' '}{formatSize(folderBytes, i18n.locale)}{/if}{#if folderBytes !== null && accountBytes !== null}{' · '}{/if}{#if accountBytes !== null}<span class="text-[11px] font-semibold uppercase">{t('chat.account.short')}</span>{' '}{formatSize(accountBytes, i18n.locale)}{/if}
          </span>
        </button>
        <span
          id="{uid}-folder-help"
          role="tooltip"
          class="pointer-events-none absolute right-0 top-full z-20 mt-2 w-72 rounded-xl bg-paper p-3 text-xs leading-snug text-ink shadow-lg ring-1 ring-line transition-opacity duration-150 {aboutFolder
            ? 'visible opacity-100'
            : folderHushed
              ? 'invisible opacity-0'
              : 'invisible opacity-0 group-hover:visible group-hover:opacity-100'}"
        >
          <!-- Each count by its name, so one shown alone says which it is. -->
          {#if folderBytes !== null}<span class="block font-semibold"><span class="uppercase">{t('chat.folder.short')}</span> · {t('chat.folder', { size: formatSize(folderBytes, i18n.locale) })}</span>{/if}
          {#if accountBytes !== null}<span class="block font-semibold"><span class="uppercase">{t('chat.account.short')}</span> · {t('chat.account', { size: formatSize(accountBytes, i18n.locale) })}</span>{/if}
          <span class="mt-1 block">{t('chat.folder.help')}</span>
        </span>
      </span>
    {/if}
    <!-- Auto hide: its box and its name, which gives way on a narrow panel, before the account's. Under the pointer, or
         reached by the keyboard, it says what it does. -->
    <span class="group flex min-w-4 shrink @md:relative">
      <label class="flex min-w-4 shrink cursor-pointer items-center gap-2 text-[13px] text-muted transition-colors hover:text-ink">
        <span class="relative grid size-4 shrink-0 place-items-center">
          <input
            type="checkbox"
            class="peer absolute inset-0 z-10 m-0 cursor-pointer opacity-0"
            aria-label={t('chat.hideOnTake')}
            aria-describedby="{uid}-hide-help"
            checked={panel.hideOnTake}
            onchange={(e) => {
              panel.hideOnTake = e.currentTarget.checked;
              savePanel(panel);
            }}
          />
          <span
            class="size-4 rounded-[5px] bg-paper ring-1 ring-line transition peer-checked:bg-accent peer-checked:ring-accent peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent"
            aria-hidden="true"
          ></span>
          <Icon d={ICONS.check} class="pointer-events-none absolute size-3 text-white opacity-0 transition-opacity peer-checked:opacity-100" />
        </span>
        <span class="hidden truncate @2xl:inline">{t('chat.hideOnTake')}</span>
      </label>
      <span
        id="{uid}-hide-help"
        role="tooltip"
        class="pointer-events-none invisible absolute inset-x-2 top-full z-20 mt-2 rounded-xl @md:right-auto @md:left-0 @md:w-64 bg-paper p-3 text-xs leading-snug text-ink opacity-0 shadow-lg ring-1 ring-line transition-opacity duration-150 group-hover:visible group-hover:opacity-100 group-has-[:focus-visible]:visible group-has-[:focus-visible]:opacity-100"
      >
        {t('chat.hideOnTake.help')}
      </span>
    </span>
    <!-- Collaboration with the other chats: its box and its name, as auto hide's. Not while the session's stream is
         away, which is what tells this page what holds. -->
    {#if live}
      <span class="group flex min-w-4 shrink @md:relative">
        <label class="flex min-w-4 shrink cursor-pointer items-center gap-1.5 text-[13px] text-muted transition-colors hover:text-ink">
          <!-- Its own sign, so its box is told from auto hide's on a narrow panel, where neither has its name. -->
          <Icon d={ICONS.link} class="size-4 shrink-0" />
          <span class="relative grid size-4 shrink-0 place-items-center">
            <input
              type="checkbox"
              class="peer absolute inset-0 z-10 m-0 cursor-pointer opacity-0"
              aria-label={t('chat.collaborate')}
              aria-describedby="{uid}-collaborate-help"
              checked={collaborating}
              disabled={collaborateAsking}
              onchange={(e) => {
                const wanted = e.currentTarget.checked;
                // The box shows what holds: it changes once the admin has changed it.
                e.currentTarget.checked = collaborating;
                void collaborate(wanted);
              }}
            />
            <span
              class="size-4 rounded-[5px] bg-paper ring-1 ring-line transition peer-checked:bg-accent peer-checked:ring-accent peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-accent"
              aria-hidden="true"
            ></span>
            <Icon d={ICONS.check} class="pointer-events-none absolute size-3 text-white opacity-0 transition-opacity peer-checked:opacity-100" />
          </span>
          <span class="hidden truncate @2xl:inline">{t('chat.collaborate')}</span>
        </label>
        <span
          id="{uid}-collaborate-help"
          role="tooltip"
          class="pointer-events-none invisible absolute inset-x-2 top-full z-20 mt-2 rounded-xl @md:right-auto @md:left-0 @md:w-72 bg-paper p-3 text-xs leading-snug text-ink opacity-0 shadow-lg ring-1 ring-line transition-opacity duration-150 group-hover:visible group-hover:opacity-100 group-has-[:focus-visible]:visible group-has-[:focus-visible]:opacity-100"
        >
          {t('chat.collaborate.help')}
        </span>
      </span>
    {/if}
    <!-- How much of the screen shows through: under the pointer, or reached by the keyboard, it says what it does. -->
    <!-- Not on the narrowest panel, which keeps its room for what it cannot do without. -->
    <span class="group relative hidden shrink-0 @lg:flex">
      <label class="flex shrink-0 items-center gap-1.5 text-muted">
        <Icon d={ICONS.transparency} class="size-4" />
        <input
          type="range"
          class="w-20 cursor-pointer accent-accent"
          min="0"
          max={MAX_TRANSPARENCY}
          step="5"
          aria-label={t('chat.transparency')}
          aria-describedby="{uid}-see-help"
          value={panel.transparency}
          oninput={(e) => (panel.transparency = clampTransparency(e.currentTarget.valueAsNumber))}
          onchange={() => savePanel(panel)}
        />
        <span class="w-8 text-right text-xs tabular-nums">{panel.transparency}%</span>
      </label>
      <span
        id="{uid}-see-help"
        role="tooltip"
        class="pointer-events-none invisible absolute right-0 top-full z-20 mt-2 w-64 rounded-xl bg-paper p-3 text-xs leading-snug text-ink opacity-0 shadow-lg ring-1 ring-line transition-opacity duration-150 group-hover:visible group-hover:opacity-100 group-has-[:focus-visible]:visible group-has-[:focus-visible]:opacity-100"
      >
        {t('chat.transparency.help')}
      </span>
    </span>
    <!-- The box to write a request in, under the terminal: what is typed there shows at once, however far the server. -->
    <Button
      variant="ghost"
      size="sm"
      icon={ICONS.keyboard}
      label={t(panel.compose ? 'chat.compose.hide' : 'chat.compose.show')}
      aria-pressed={panel.compose}
      onclick={() => {
        panel.compose = !panel.compose;
        savePanel(panel);
        if (panel.compose) requestAnimationFrame(() => draftBox?.focus());
        else focus();
      }}
    />
    {#if roomy}
      <Button
        variant="ghost"
        size="sm"
        icon={view === 'side' ? ICONS.dockBottom : ICONS.dockSide}
        label={t(view === 'side' ? 'chat.view.bottom' : 'chat.view.side')}
        onclick={() => {
          panel.view = view === 'side' ? 'bottom' : 'side';
          savePanel(panel);
          focus();
        }}
      />
    {/if}
    <Button variant="ghost" size="sm" icon={ICONS.replace} label={t('chat.switch')} onclick={onSwitch} />
    <Button variant="ghost" size="sm" icon={ICONS.collapse} label={t('chat.hide')} onclick={onHide} />
  </header>
  <div class="relative mx-2 mb-2 min-h-0 flex-1 overflow-hidden rounded-xl p-3 ring-1 ring-(--chat-line)">
    <div bind:this={host} class="size-full"></div>
    {#if pictureNote}
      <p class="absolute bottom-3 right-3 z-20 rounded-lg bg-paper px-3 py-1.5 text-xs text-ink shadow-md ring-1 ring-line" role="status">{pictureNote}</p>
    {/if}
    {#if status === 'opening'}
      <p class="absolute inset-0 grid place-items-center text-sm text-muted" role="status">{t('chat.opening')}</p>
    {:else if status === 'replaced' || status === 'lost'}
      <div class="absolute inset-0 z-10 grid place-items-center bg-paper/90 p-4">
        <div class="text-center text-sm" role="status">
          <p>{t(status === 'replaced' ? 'chat.replaced' : 'chat.lost')}</p>
          <div class="mt-3 flex justify-center">
            <Button size="sm" onclick={() => connect()}>{t(status === 'replaced' ? 'chat.here' : 'chat.reconnect')}</Button>
          </div>
        </div>
      </div>
    {/if}
  </div>
  {#if panel.compose}
    {#if box.unsure.length > 0}
      <p class="mx-3 mb-1 flex flex-wrap items-center gap-x-2 text-xs text-ink" role="status">
        <span>{t('chat.compose.unsure')}{box.unsure.length > 1 ? ` (${box.unsure.length})` : ''}</span>
        <button
          type="button"
          class="font-semibold text-accent underline-offset-2 hover:underline disabled:opacity-50"
          disabled={box.sending}
          onclick={() => {
            const kept = box.unsure.join('\n');
            box.draft = box.draft === '' ? kept : `${kept}\n${box.draft}`;
            box.unsure = [];
            draftBox?.focus();
          }}>{t('chat.compose.restore')}</button
        >
        <button type="button" class="text-muted underline-offset-2 hover:text-ink hover:underline" onclick={() => (box.unsure = [])}
          >{t('common.close')}</button
        >
      </p>
    {/if}
    {#if box.note}
      <p class="mx-3 mb-1 text-xs text-ink" role="status">{t(box.note)}</p>
    {/if}
    <form
      class="mx-2 mb-2 flex items-end gap-2"
      onsubmit={(e) => {
        e.preventDefault();
        sendDraft();
      }}
    >
      <!-- Enter sends, Shift+Enter starts a new line; Escape goes back to the terminal. -->
      <textarea
        bind:this={draftBox}
        bind:value={box.draft}
        oninput={() => {
          if (box.note === 'chat.compose.tooLong') box.note = '';
        }}
        rows="1"
        aria-label={t('chat.compose')}
        placeholder={t('chat.compose.placeholder')}
        class="field-sizing-content max-h-16 min-h-9 flex-1 resize-none rounded-xl bg-paper px-3 py-2 text-sm text-ink ring-1 ring-(--chat-line) outline-none focus-visible:ring-2 focus-visible:ring-accent"
        onkeydown={(e) => {
          // Nothing while an input method composes (Safari says so through keyCode 229 alone).
          if (feedsComposition(e)) return;
          // A held Enter sends once: what comes back after a failure waits for a press of its own.
          if (e.key === 'Enter' && !e.shiftKey && e.repeat) {
            e.preventDefault();
          } else if (e.key === 'Enter' && !e.shiftKey) {
            e.preventDefault();
            sendDraft();
          } else if (e.key === 'Escape') {
            e.preventDefault();
            focus();
          }
        }}
      ></textarea>
      <Button type="submit" size="sm" icon={ICONS.send} label={t('chat.compose.send')} disabled={box.draft.trim() === '' || box.sending || status !== 'open' || socketChat !== chat.opened} />
    </form>
  {/if}
</section>
