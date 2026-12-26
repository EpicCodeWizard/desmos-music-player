import { el } from './dom.js';

const GAP = 8;
let open, closing;

function show(button) {
  clearTimeout(closing);
  if (open === button) return;
  hide();
  open = button;
  const tip = button.tip;
  tip.hidden = false;
  button.setAttribute('aria-expanded', true);
  place();
}

function place() {
  if (!open) return;
  const at = open.getBoundingClientRect(), { offsetWidth: w, offsetHeight: h } = open.tip;
  if (at.bottom < 0 || at.top > innerHeight) return hide();
  const wide = document.documentElement.clientWidth;
  const left = Math.max(GAP, Math.min(at.left + at.width / 2 - w / 2, wide - w - GAP));
  const top = at.top - h - GAP >= GAP ? at.top - h - GAP : at.bottom + GAP;
  open.tip.style.transform = `translate(${Math.round(left)}px, ${Math.round(top)}px)`;
}

function hide() {
  clearTimeout(closing);
  if (!open) return;
  open.tip.hidden = true;
  open.setAttribute('aria-expanded', false);
  open = null;
}

// leaves time to move the mouse onto the tip and read it
const hideSoon = button => {
  clearTimeout(closing);
  closing = setTimeout(() => { if (open === button && document.activeElement !== button) hide(); }, 150);
};

function setUp(button, i) {
  const tip = button.tip = el('div', { id: `tip${i}`, className: 'tip', hidden: true, textContent: button.dataset.help });
  tip.setAttribute('role', 'tooltip');
  document.body.append(tip);
  button.setAttribute('aria-describedby', tip.id);
  button.setAttribute('aria-expanded', false);

  let wasOpen;
  button.addEventListener('pointerdown', () => { wasOpen = open === button; });
  button.addEventListener('click', e => {
    const mouse = e.pointerType === 'mouse';
    const before = e.detail ? wasOpen : open === button;
    if (before && !mouse) hide(); else show(button);
  });
  button.addEventListener('focus', () => { if (button.matches(':focus-visible')) show(button); });
  button.addEventListener('blur', () => { if (open === button) hide(); });
  for (const target of [button, tip]) {
    target.addEventListener('pointerenter', e => { if (e.pointerType === 'mouse') show(button); });
    target.addEventListener('pointerleave', e => { if (e.pointerType === 'mouse') hideSoon(button); });
  }
}

export function setUpTooltips() {
  document.querySelectorAll('[data-help]').forEach(setUp);
  addEventListener('keydown', e => { if (e.key === 'Escape') hide(); });
  addEventListener('pointerdown', e => {
    if (open && !open.contains(e.target) && !open.tip.contains(e.target)) hide();
  });
  addEventListener('scroll', place, { capture: true, passive: true });
  addEventListener('resize', place);
}
