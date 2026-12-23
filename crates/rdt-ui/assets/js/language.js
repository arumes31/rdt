'use strict';

// Language of the console. English is in the pages; the other languages are files, lang/<language>.json, with
// the English text as the key. The texts are exchanged in the finished page, so a page needs nothing for it, and
// a text that is not in the file stays English.
// Classic scripts loaded in order by index.html: they share one global scope.

const languages = { en: 'English', de: 'Deutsch' };
const language = [localStorage.getItem('rdt-language'), ...navigator.languages.map((name) => name.slice(0, 2).toLowerCase()), 'en'].find((name) => name in languages);
// Dates and numbers follow the browser, unless somebody chose another language than its own.
const dateLocale = navigator.language.toLowerCase().startsWith(language) ? undefined : language;

const translated = { texts: new Map(), patterns: [], cache: new Map() };

const oneLine = (text) => text.replace(/\s+/g, ' ').trim();

// A text in the language of the console. {0} in a key is any value, {n0} a number.
function t(text) {
  const { texts, patterns, cache } = translated;
  if (!texts.size) return text;
  const key = oneLine(text);
  // "1 sequence, 2 machines"
  if (/^\d+ [^,]+(, \d+ [^,]+)+$/.test(key)) return key.split(', ').map(t).join(', ');
  let found = texts.get(key) ?? cache.get(key);
  if (found === undefined) {
    found = key;
    for (const { match, names, result } of patterns) {
      const hit = key.match(match);
      if (!hit) continue;
      const values = Object.fromEntries(names.map((name, i) => [name, hit[i + 1]]));
      // A count in a sentence, such as "2 files", is a text of its own.
      found = result.replace(/\{(n?\d)\}/g, (_, name) => (/^\d+ /.test(values[name]) ? t(values[name]) : values[name]));
      break;
    }
    if (cache.size > 5000) cache.clear();
    cache.set(key, found);
  }
  return found === key ? text : found;
}

// What people wrote or a PC reported is no text of the console: it stays, whatever it says.
const ownText = 'code, pre, textarea, script, style, .code, .event-log, .step .name, .node .name, [translate="no"]';
const ownCell = '.st, .badge, .muted, .hint, .empty, .none, .link';

function isOwnText({ data, parentElement: element }) {
  if (!element || element.closest(ownText)) return true;
  // Without a value, the text of an option is what the form sends.
  if (element.localName === 'option' && !element.hasAttribute('value')) return true;
  // A cell holds what somebody entered, unless it is marked up or counts something: "2 machines".
  return Boolean(element.closest('.grid tbody td')) && !element.closest(ownCell) && !/^\s*\d+ \p{Ll}/u.test(data);
}

const shownTexts = new WeakMap(); // The last translation of a node, which must not be translated again.

function translateNode(node) {
  if (shownTexts.get(node) === node.data || !/\p{L}{2}/u.test(node.data) || isOwnText(node)) return;
  const text = t(node.data);
  if (text === node.data) return;
  const [, before, after] = node.data.match(/^(\s*)[^]*?(\s*)$/);
  node.data = before + text + after;
  shownTexts.set(node, node.data);
}

const textAttributes = ['title', 'placeholder', 'aria-label', 'alt', 'data-tip'];

function translateAttribute(element, name) {
  const value = element.getAttribute(name);
  if (!value || element.closest('[translate="no"]')) return;
  const text = t(value);
  if (text !== value) element.setAttribute(name, text);
}

function translateTree(root) {
  if (root.nodeType === Node.TEXT_NODE) return translateNode(root);
  if (root.nodeType !== Node.ELEMENT_NODE) return;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) translateNode(walker.currentNode);
  const selector = textAttributes.map((name) => `[${name}]`).join(',');
  for (const element of [root, ...root.querySelectorAll(selector)]) for (const name of textAttributes) translateAttribute(element, name);
}

async function loadLanguage() {
  if (language === 'en') return;
  let list;
  try {
    const response = await fetch(`${base}lang/${language}.json`);
    if (!response.ok) return;
    list = await response.json();
  } catch {
    return; // English works without anything.
  }
  translated.texts = new Map(Object.entries(list));
  // The longest first, so that a text goes to the pattern that says most about it.
  translated.patterns = Object.entries(list).filter(([key]) => /\{n?\d\}/.test(key)).sort(([a], [b]) => b.length - a.length).map(([key, result]) => {
    const names = [];
    const source = key.split(/\{(n?\d)\}/).map((part, i) => {
      if (i % 2 === 0) return part.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
      names.push(part);
      return part.startsWith('n') ? '([\\d.,]+)' : '(.+?)';
    }).join('');
    return { match: new RegExp(`^${source}$`), names, result };
  });
  document.documentElement.lang = language;
  translateTree(document.body);
  new MutationObserver((changes) => {
    for (const change of changes) {
      if (change.type === 'childList') change.addedNodes.forEach(translateTree);
      else if (change.type === 'characterData') translateNode(change.target);
      else translateAttribute(change.target, change.attributeName);
    }
  }).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: textAttributes });
}

const languageItems = () => ['-', { heading: 'Language' }, ...Object.entries(languages).map(([id, label]) => ({
  label,
  checked: id === language,
  run: () => {
    if (id === language || !leaveRecord()) return;
    localStorage.setItem('rdt-language', id);
    location.reload();
  },
}))];
