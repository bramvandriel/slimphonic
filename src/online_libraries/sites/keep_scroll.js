// BandLab: choosing Download in a sound's menu throws the sound list back
// to the top (the page re-renders the list once the sound is claimed). After
// a click that does not follow a link, any scroller that jumps up is put
// back where it was, for 2 s or until the user scrolls or clicks again.
(() => {
  const canScroll = e =>
    e.scrollHeight > e.clientHeight + 10 &&
    (e === document.scrollingElement || /auto|scroll/.test(getComputedStyle(e).overflowY));
  const scrollers = () =>
    [document.scrollingElement, ...document.querySelectorAll('*')].filter(e => e && canScroll(e));
  // The elements the user has scrolled, collected as they scroll: a click
  // reads these instead of styling the whole page (play buttons are clicks
  // too). The full scan runs only to find a re-rendered scroller's successor.
  const scrolled = new Set();
  addEventListener('scroll', event => {
    const e = event.target === document ? document.scrollingElement : event.target;
    if (e instanceof Element) scrolled.add(e);
  }, true);
  // A re-render may replace the scroller itself: find its successor by the
  // classes of it and its parents.
  const keyOf = e => {
    const parts = [];
    for (let n = e; n && parts.length < 4; n = n.parentElement)
      parts.push(n.tagName + '.' + (typeof n.className === 'string' ? n.className : ''));
    return parts.join('<');
  };

  let timer = 0;
  const stop = () => {
    clearTimeout(timer);
    timer = 0;
  };

  addEventListener('click', event => {
    const target = event.target instanceof Element ? event.target : null;
    if (target && target.closest('a[href]:not([download])')) return;
    for (const e of scrolled) if (!e.isConnected) scrolled.delete(e);
    const saved = [...scrolled]
      .filter(e => e.scrollTop > 0)
      .map(e => ({ el: e, key: keyOf(e), top: e.scrollTop }));
    if (!saved.length) return;
    stop();
    const until = performance.now() + 2000;
    const keep = () => {
      for (const s of saved) {
        if (!s.el.isConnected) s.el = scrollers().find(e => keyOf(e) === s.key) || s.el;
        if (s.el.isConnected && s.el.scrollTop < s.top - 40) s.el.scrollTop = s.top;
      }
      timer = performance.now() < until ? setTimeout(keep, 16) : 0;
    };
    timer = setTimeout(keep, 16);
  }, true);

  for (const type of ['wheel', 'keydown', 'touchstart', 'pointerdown'])
    addEventListener(type, stop, true);
})();
