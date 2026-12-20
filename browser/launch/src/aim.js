// Whether a click at a point lands on the element with a given frame, as `Pages::aim` asks before the display clicks an
// element an agent named: in an isolated world the page cannot see, changing nothing. `q` is the point and the
// element's frame (x, y, width, height: the frame's centre and size), in the window's pixels. It answers `no`; `yes`
// when what is on top there is that element, or inside it with no other control between (a click there would be that
// control's); or a point of the document (`[x, y]`) when the page's own scripts cannot tell: what is on top may hold a
// closed shadow tree. Whatever is out of place (a zoomed page, a panel beside it) finds no element of that frame: `no`.
(function (q) {
  const CONTROL =
    'a[href],button,input,select,textarea,summary,label,[contenteditable=""],[contenteditable=true],[tabindex],' +
    '[role=button],[role=link],[role=checkbox],[role=radio],[role=switch],[role=tab],[role=menuitem],[role=option]';
  if (document.visibilityState !== 'visible') return 'no';
  // The page's pixels are the window's scaled by its zoom, and it fills the window below the browser's own bars.
  const scale = devicePixelRatio;
  const top = outerHeight - innerHeight * scale;
  const at = { x: q.x / scale, y: (q.y - top) / scale };
  if (!(at.x >= 0 && at.y >= 0 && at.x < innerWidth && at.y < innerHeight)) return 'no';
  const near = (a, b) => Math.abs(a - b) <= 2;
  // Whether `el`, of a document whose corner is at (dx, dy), has the frame asked for: its own, or that of its text.
  const fits = (box, dx, dy) =>
    near((box.left + box.width / 2 + dx) * scale, at.x * scale) &&
    near((box.top + box.height / 2 + dy) * scale, at.y * scale) &&
    near(box.width * scale, q.width) &&
    near(box.height * scale, q.height);
  const own = (el, dx, dy) => {
    if (fits(el.getBoundingClientRect(), dx, dy)) return true;
    return [...el.childNodes].some((node) => {
      if (node.nodeType !== Node.TEXT_NODE || !node.data.trim()) return false;
      const range = node.ownerDocument.createRange();
      range.selectNode(node);
      return fits(range.getBoundingClientRect(), dx, dy);
    });
  };
  let root = document;
  let [dx, dy] = [0, 0];
  for (;;) {
    const stack = root.elementsFromPoint(at.x - dx, at.y - dy);
    const el = stack[0];
    if (!el) return 'no';
    // Up from what is on top, out of the open shadow trees it is in, within its document.
    for (let up = el; up; up = up.assignedSlot || up.parentElement || up.getRootNode().host) {
      if (own(up, dx, dy)) return 'yes';
      if (up.matches(CONTROL)) break;
    }
    if (el.shadowRoot && el.shadowRoot !== root) {
      root = el.shadowRoot;
      continue;
    }
    // The element is in this document, under what is on top.
    if (stack.some((under) => own(under, dx, dy))) return 'no';
    const frames = stack.filter((under) => under.localName === 'iframe' || under.localName === 'frame');
    if (frames.length === 0) return [Math.floor(at.x + scrollX), Math.floor(at.y + scrollY)];
    // Else in a frame: the only one there, and on top.
    if (frames.length > 1 || frames[0] !== el) return 'no';
    let inner = null;
    try {
      inner = el.contentDocument;
    } catch {}
    // Another site's: what is on top inside it, only it could say.
    if (!inner) return 'yes';
    const box = el.getBoundingClientRect();
    [dx, dy] = [dx + box.left + el.clientLeft, dy + box.top + el.clientTop];
    root = inner;
  }
})
