// The page's skeleton for tuning a site's compact stylesheet: every
// landmark element (semantic tag, role, id, data-testid or data-qa) with its class
// and box, indented by depth. Repeated lines (list rows) are kept 3 times.
(() => {
  const lines = [];
  const walk = (el, depth) => {
    if (depth > 14) return;
    for (const c of el.children) {
      const tag = c.tagName.toLowerCase();
      if (['script', 'style', 'link', 'meta', 'noscript', 'svg', 'path', 'img'].includes(tag)) continue;
      const tid = c.getAttribute('data-testid') ? 'data-testid=' + c.getAttribute('data-testid') : c.getAttribute('data-qa') ? 'data-qa=' + c.getAttribute('data-qa') : '';
      const role = c.getAttribute('role') || '';
      const landmark = ['header', 'nav', 'aside', 'footer', 'main', 'section', 'table'].includes(tag);
      if (landmark || role || tid || c.id) {
        const r = c.getBoundingClientRect();
        const cls = typeof c.className === 'string' ? c.className.slice(0, 80) : '';
        lines.push(
          '  '.repeat(depth) + tag + (c.id ? '#' + c.id : '') + (role ? ' role=' + role : '') +
          (tid ? ' ' + tid : '') + (cls ? ' .' + cls : '') +
          ` [${Math.round(r.x)},${Math.round(r.y)} ${Math.round(r.width)}x${Math.round(r.height)}]`
        );
      }
      walk(c, depth + 1);
    }
  };
  walk(document.body, 0);
  const seen = new Map();
  return [location.href, `viewport ${innerWidth}x${innerHeight}`]
    .concat(lines.filter(l => {
      const key = l.replace(/ \[.*\]$/, '');
      seen.set(key, (seen.get(key) || 0) + 1);
      return seen.get(key) <= 3;
    }).slice(0, 800))
    .join('\n');
})()
