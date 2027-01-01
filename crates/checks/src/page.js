const flat = (s) => (s || '').replace(/\s+/g, ' ').trim();
const low = (s) => flat(s).toLowerCase();
const FIELDS = 'input:not([type=hidden]),textarea,select,[contenteditable=""],[contenteditable=true]';
const ACTIVE = FIELDS + ',a,button,summary,label,option,[role=button],[role=link],[role=tab],[role=menuitem],[role=checkbox],[role=option],[onclick],[tabindex]';
const visible = (e) => {
  const box = e.getBoundingClientRect();
  const style = getComputedStyle(e);
  return box.width > 0 && box.height > 0 && style.visibility !== 'hidden' && style.opacity !== '0';
};
const names = (e) => {
  const all = [e.getAttribute('aria-label'), e.getAttribute('placeholder'), e.title, e.alt];
  for (const id of (e.getAttribute('aria-labelledby') || '').split(' ')) all.push(document.getElementById(id)?.innerText);
  for (const label of e.labels || []) all.push(label.innerText);
  if (e.matches('input[type=button],input[type=submit],input[type=reset]')) all.push(e.value);
  if (!e.matches('input,textarea,select')) all.push(e.innerText);
  else all.push(e.name);
  return all.map(low).filter(Boolean);
};
const find = (want, only) => {
  const css = want.startsWith('css:');
  const found = [...document.querySelectorAll(css ? want.slice(4) : only || 'body *')].filter(visible);
  if (css) return found[0];
  const text = low(want);
  let best = null;
  let bestRank = null;
  for (const e of found) {
    const own = names(e);
    const exact = own.includes(text);
    if (!exact && !own.some((n) => n.includes(text))) continue;
    const box = e.getBoundingClientRect();
    const rank = [exact ? 0 : 1, e.matches(ACTIVE) ? 0 : 1, box.width * box.height];
    const wins = !best || rank.map((v, i) => v - bestRank[i]).find((d) => d !== 0) < 0;
    if (wins) [best, bestRank] = [e, rank];
  }
  return best;
};
const describe = (e) => e.tagName.toLowerCase() + (e.id ? '#' + e.id : '') + (flat(e.innerText) ? ` "${flat(e.innerText).slice(0, 40)}"` : '');
const point = (want, only) => {
  const e = find(want, only);
  if (!e) return null;
  if (e.disabled || e.getAttribute('aria-disabled') === 'true') return { error: `${describe(e)} is disabled` };
  e.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const box = e.getBoundingClientRect();
  const [x, y] = [box.x + box.width / 2, box.y + box.height / 2];
  const top = document.elementFromPoint(x, y);
  if (!top) return { error: `${describe(e)} is outside the window` };
  const same = top === e || e.contains(top) || top.contains(e) || [...(e.labels || [])].some((l) => l.contains(top));
  if (!same) return { error: `${describe(e)} is covered by ${describe(top)}` };
  return { x, y };
};
const PICKERS = ['date', 'time', 'month', 'week', 'datetime-local', 'color', 'range'];
const prepare = (want, value) => {
  const e = find(want, FIELDS);
  if (!e) return false;
  if (PICKERS.includes(e.type)) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(e, value);
    e.dispatchEvent(new Event('input', { bubbles: true }));
    e.dispatchEvent(new Event('change', { bubbles: true }));
    return 'done';
  }
  e.focus();
  if (e.select) e.select();
  else getSelection().selectAllChildren(e);
  return 'type';
};
const choose = (want, value) => {
  const e = find(want, 'select');
  if (!e) return null;
  const option = [...e.options].find((o) => low(o.text) === low(value) || o.value === value);
  if (!option) return { error: `its options are ${[...e.options].map((o) => flat(o.text)).join(', ')}` };
  if (option.disabled || e.disabled) return { error: 'it is disabled' };
  Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, 'value').set.call(e, option.value);
  e.dispatchEvent(new Event('input', { bubbles: true }));
  e.dispatchEvent(new Event('change', { bubbles: true }));
  return {};
};
const content = (e) => flat(e.matches('input,textarea,select') ? (e.matches('select') ? e.selectedOptions[0]?.text : e.value) : e.innerText);
const read = (want) => {
  const e = find(want, want.startsWith('css:') ? '' : FIELDS) || find(want);
  if (e) return content(e);
  return want.startsWith('css:') && document.querySelector(want.slice(4)) ? '' : null;
};
const shown = () => {
  const fields = [...document.querySelectorAll('input:not([type=hidden]):not([type=password]),textarea,select')].filter(visible).map(content);
  return [flat(document.body?.innerText), ...fields].filter(Boolean).join(' | ');
};
const controls = () => [...new Set([...document.querySelectorAll(ACTIVE)].filter(visible).map((e) => flat(names(e)[0]).slice(0, 40)).filter(Boolean))].slice(0, 25);
