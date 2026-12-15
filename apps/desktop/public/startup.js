/* Runs before module imports, so a failed bundle cannot leave an empty window. */
(() => {
  let ready = false;
  const warning = '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4"/><path d="M12 17h.01"/></svg>';
  const describe = failure => {
    if (!(failure instanceof Error)) return String(failure);
    const stack = failure.stack || '';
    return stack.includes(failure.message) ? stack : [failure.message, stack].filter(Boolean).join('\n');
  };
  const element = (tag, props, ...children) => {
    const node = Object.assign(document.createElement(tag), props);
    node.append(...children);
    return node;
  };
  const fail = failure => {
    if (ready) return;
    const root = document.getElementById('root');
    if (!root) { document.addEventListener('DOMContentLoaded', () => fail(failure), {once:true}); return; }
    const text = describe(failure);
    const mark = element('span', {className: 'cadpad-failure-mark', innerHTML: warning});
    mark.setAttribute('aria-hidden', 'true');
    const reload = element('button', {type: 'button', className: 'primary', textContent: 'Reload Cadpad'});
    reload.addEventListener('click', () => location.reload());
    const copy = element('button', {type: 'button', className: 'cadpad-failure-copy', textContent: 'Copy details'});
    copy.addEventListener('click', () => {
      navigator.clipboard?.writeText(text).then(() => {
        copy.textContent = 'Copied';
        setTimeout(() => { copy.textContent = 'Copy details'; }, 1600);
      }, () => {});
    });
    const main = element('main', {className: 'cadpad-startup'},
      element('div', {className: 'cadpad-failure'},
        mark,
        element('h1', {textContent: 'Cadpad couldn’t start'}),
        element('p', {textContent: 'Something went wrong while loading the app. Your projects are safe on disk, and reloading usually fixes this.'}),
        element('div', {className: 'cadpad-failure-actions'}, reload),
        element('details', {},
          element('summary', {textContent: 'Error details'}),
          element('pre', {textContent: text}),
          copy)));
    main.setAttribute('role', 'alert');
    root.replaceChildren(main);
  };
  window.cadpadStartup = {fail, ready: () => {ready = true;}};
  window.addEventListener('error', event => {
    if (event.target instanceof HTMLScriptElement) fail(new Error('Could not load ' + event.target.src));
    else if (event.error) fail(event.error);
  }, true);
  window.addEventListener('unhandledrejection', event => fail(event.reason));
})();
