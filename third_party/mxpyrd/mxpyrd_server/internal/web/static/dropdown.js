// Styled drop-downs: each <select> stays in the page (values, events, and
// the existing code keep working) but is hidden behind a button and a list
// drawn in the page's own style. Call refresh(select) after setting .value.

const all = new Set();

export function refresh(sel) {
  if (sel && sel._dd) sel._dd.sync();
}

function closeAll(except) {
  for (const d of all) if (d !== except) d.close();
}

export function enhance(sel) {
  if (sel._dd) return;
  const wrap = document.createElement('div');
  wrap.className = 'dd' + (sel.closest('#bar') ? ' dd-sm' : '');
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'dd-btn';
  if (sel.title) btn.title = sel.title;
  const label = document.createElement('span');
  const arrow = document.createElement('i');
  btn.append(label, arrow);
  const list = document.createElement('div');
  list.className = 'dd-list';
  list.hidden = true;
  sel.parentNode.insertBefore(wrap, sel);
  wrap.append(sel, btn, list);
  sel.classList.add('dd-native');
  sel.tabIndex = -1;

  const d = {
    sync() {
      const o = sel.options[sel.selectedIndex];
      label.textContent = o ? o.textContent : '';
      wrap.hidden = sel.hidden;
    },
    build() {
      list.innerHTML = '';
      [...sel.options].forEach((o, i) => {
        const it = document.createElement('div');
        it.className = 'dd-item' + (i === sel.selectedIndex ? ' on' : '');
        it.textContent = o.textContent;
        it.addEventListener('mousedown', ev => ev.preventDefault());
        it.addEventListener('click', () => {
          d.close();
          if (sel.selectedIndex !== i) {
            sel.selectedIndex = i;
            d.sync();
            sel.dispatchEvent(new Event('change', { bubbles: true }));
          }
        });
        list.appendChild(it);
      });
    },
    open() {
      closeAll(d);
      d.build();
      list.hidden = false;
      wrap.classList.add('open');
      // Open upwards when there is no room below.
      const r = btn.getBoundingClientRect();
      wrap.classList.toggle('up', window.innerHeight - r.bottom < Math.min(240, list.scrollHeight + 8));
    },
    close() {
      list.hidden = true;
      wrap.classList.remove('open');
    },
  };
  btn.addEventListener('click', () => (list.hidden ? d.open() : d.close()));
  btn.addEventListener('keydown', ev => {
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') {
      ev.preventDefault();
      const i = sel.selectedIndex + (ev.key === 'ArrowDown' ? 1 : -1);
      if (i >= 0 && i < sel.options.length) {
        sel.selectedIndex = i;
        d.sync();
        if (!list.hidden) d.build();
        sel.dispatchEvent(new Event('change', { bubbles: true }));
      }
    } else if (ev.key === 'Escape') d.close();
  });
  sel.addEventListener('change', () => d.sync());
  new MutationObserver(() => { d.sync(); if (!list.hidden) d.build(); })
    .observe(sel, { childList: true, subtree: true, attributes: true, attributeFilter: ['hidden'] });
  sel._dd = d;
  all.add(d);
  d.sync();
}

document.addEventListener('mousedown', ev => {
  if (!ev.target.closest('.dd')) closeAll(null);
}, true);
window.addEventListener('blur', () => closeAll(null));
