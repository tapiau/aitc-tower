import { esc } from './util.js';
import { highlight } from './highlight.js';

// Safe GFM subset: all text is HTML-escaped before any markup is added.

const FENCE = /^ {0,3}(`{3,}|~{3,})\s*([^\s`]*)/;
const HEADING = /^ {0,3}(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
const HR = /^ {0,3}([-*_])( *\1){2,} *$/;
const QUOTE = /^ {0,3}>/;
const LIST = /^( *)([-*+]|\d{1,9}[.)])\s+(.*)$/;
const TABLE_SEP = /^\s*\|?\s*:?-{1,}:?\s*(\|\s*:?-{1,}:?\s*)*\|?\s*$/;
const SAFE_URL = /^(https?:\/\/|mailto:)/i;

const IMAGE_PATH = /^[\w./@+-][^\s$`'"]*\.(png|jpe?g|svg)$/i;

// Set for one render: maps a local image path to its URL; null shows no images.
let imageUrl = null;
let shown = null;

// opts.imageUrl(path) turns local image paths (![](path) or `path.png`) into inline images.
export function renderMarkdown(src, opts = {}) {
  imageUrl = opts.imageUrl ?? null;
  shown = new Set();
  try {
    return blocks(String(src ?? '').replace(/\r\n?/g, '\n').replace(/\u0000/g, ''));
  } finally {
    imageUrl = shown = null;
  }
}

// An <img> linking to the full image; each path once per render.
function image(path, alt) {
  const url = SAFE_URL.test(path) ? path : IMAGE_PATH.test(path) && imageUrl ? imageUrl(path) : null;
  if (!url || shown.has(url)) return '';
  shown.add(url);
  return `<a class="md-img" href="${esc(url)}" target="_blank" rel="noopener noreferrer"><img src="${esc(url)}" alt="${esc(alt)}" loading="lazy"></a>`;
}

const startsBlock = (l) => FENCE.test(l) || HEADING.test(l) || HR.test(l) || QUOTE.test(l) || LIST.test(l);

function codeBlock(code, lang) {
  const cls = /^[\w#+-]+$/.test(lang) ? ` class="language-${esc(lang.toLowerCase())}"` : '';
  return `<pre><code${cls}>${highlight(code, lang)}</code></pre>`;
}

function splitRow(line) {
  let s = line.trim();
  if (s.startsWith('|')) s = s.slice(1);
  if (s.endsWith('|') && !s.endsWith('\\|')) s = s.slice(0, -1);
  return s.split(/(?<!\\)\|/).map((c) => c.trim().replace(/\\\|/g, '|'));
}

function table(lines, i) {
  const head = splitRow(lines[i]);
  const align = splitRow(lines[i + 1]).map((c) => (c.startsWith(':') && c.endsWith(':') ? 'center' : c.endsWith(':') ? 'right' : c.startsWith(':') ? 'left' : ''));
  const cell = (tag, c, n) => `<${tag}${align[n] ? ` style="text-align:${align[n]}"` : ''}>${inline(c)}</${tag}>`;
  let html = `<table><thead><tr>${head.map((c, n) => cell('th', c, n)).join('')}</tr></thead><tbody>`;
  let j = i + 2;
  while (j < lines.length && lines[j].trim() && lines[j].includes('|')) {
    const row = splitRow(lines[j]);
    html += `<tr>${head.map((_, n) => cell('td', row[n] ?? '', n)).join('')}</tr>`;
    j++;
  }
  return { html: `${html}</tbody></table>`, next: j };
}

function list(lines, i) {
  const first = LIST.exec(lines[i]);
  const base = first[1].length;
  const ordered = /\d/.test(first[2]);
  const sameKind = (marker) => /\d/.test(marker) === ordered;
  const start = ordered ? parseInt(first[2], 10) : 1;
  const items = [];
  let cur = null;
  let j = i;
  while (j < lines.length) {
    const line = lines[j];
    if (!line.trim()) {
      let k = j + 1;
      while (k < lines.length && !lines[k].trim()) k++;
      const next = lines[k];
      if (next === undefined) break;
      const nm = LIST.exec(next);
      const indent = next.length - next.trimStart().length;
      if (!(indent > base || (nm && nm[1].length === base && sameKind(nm[2])))) break;
      cur.lines.push('');
      j++;
      continue;
    }
    const m = LIST.exec(line);
    const indent = line.length - line.trimStart().length;
    if (m && m[1].length <= base && !HR.test(line)) {
      if (m[1].length < base || !sameKind(m[2])) break;
      cur = { lines: [m[3]], width: m[1].length + m[2].length + 1 };
      items.push(cur);
    } else if (indent > base) {
      cur.lines.push(line.slice(Math.min(indent, cur.width)));
    } else if (!startsBlock(line) && cur.lines[cur.lines.length - 1] !== '') {
      cur.lines.push(line.trim());
    } else break;
    j++;
  }
  const lis = items.map((it) => {
    let body = it.lines.join('\n').replace(/\n+$/, '');
    let box = '';
    const t = /^\[([ xX])\]\s+/.exec(body);
    if (t) {
      box = `<input type="checkbox" disabled${t[1] === ' ' ? '' : ' checked'}> `;
      body = body.slice(t[0].length);
    }
    const html = blocks(body).replace(/^<p>([\s\S]*?)<\/p>/, '$1');
    return `<li>${box}${html}</li>`;
  });
  const tag = ordered ? 'ol' : 'ul';
  return { html: `<${tag}${ordered && start !== 1 ? ` start="${start}"` : ''}>${lis.join('')}</${tag}>`, next: j };
}

function blocks(text) {
  const lines = text.split('\n');
  const out = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) {
      i++;
      continue;
    }
    let m = FENCE.exec(line);
    if (m) {
      const fence = m[1];
      const body = [];
      i++;
      while (i < lines.length && !new RegExp(`^ {0,3}${fence[0]}{${fence.length},}\\s*$`).test(lines[i])) body.push(lines[i++]);
      i++;
      out.push(codeBlock(body.join('\n'), m[2]));
      continue;
    }
    m = HEADING.exec(line);
    if (m) {
      out.push(`<h${m[1].length}>${inline(m[2])}</h${m[1].length}>`);
      i++;
      continue;
    }
    if (HR.test(line)) {
      out.push('<hr>');
      i++;
      continue;
    }
    if (QUOTE.test(line)) {
      const q = [];
      while (i < lines.length && QUOTE.test(lines[i])) q.push(lines[i++].replace(/^ {0,3}> ?/, ''));
      out.push(`<blockquote>${blocks(q.join('\n'))}</blockquote>`);
      continue;
    }
    if (line.includes('|') && i + 1 < lines.length && lines[i + 1].includes('-') && TABLE_SEP.test(lines[i + 1])) {
      const t = table(lines, i);
      out.push(t.html);
      i = t.next;
      continue;
    }
    if (LIST.test(line)) {
      const l = list(lines, i);
      out.push(l.html);
      i = l.next;
      continue;
    }
    const para = [line];
    i++;
    while (i < lines.length && lines[i].trim() && !startsBlock(lines[i])) para.push(lines[i++]);
    out.push(`<p>${inline(para.map((l) => l.trim()).join('\n')).replace(/\n/g, '<br>')}</p>`);
  }
  return out.join('\n');
}

function emphasis(s) {
  return s
    .replace(/(\*\*|__)(?=\S)(.+?)(?<=\S)\1/gs, '<strong>$2</strong>')
    .replace(/(^|[^*\w])\*(?=[^\s*])(.+?)(?<=[^\s*])\*(?!\*)/gs, '$1<em>$2</em>')
    .replace(/(^|[^_\w])_(?=[^\s_])(.+?)(?<=[^\s_])_(?!\w)/gs, '$1<em>$2</em>')
    .replace(/~~(?=\S)(.+?)(?<=\S)~~/gs, '<del>$1</del>');
}

function inline(src) {
  const toks = [];
  const keep = (html) => `\u0000${toks.push(html) - 1}\u0000`;
  let s = src.replace(/(`+)(.+?)\1(?!`)/gs, (_, __, c) => {
    const code = c.replace(/^ (.*) $/s, '$1');
    return keep(`<code>${esc(code)}</code>${IMAGE_PATH.test(code) ? image(code, code) : ''}`);
  });
  s = esc(s);
  s = s.replace(/\\([\\`*_{}[\]()#+.!|~-])/g, (_, c) => keep(c));
  s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)(?:\s+&quot;.*?&quot;)?\)/g, (_, alt, url) => {
    const raw = url.replace(/&amp;/g, '&');
    return keep(image(raw, alt.replace(/&amp;/g, '&')) || esc(alt || raw));
  });
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)(?:\s+&quot;.*?&quot;)?\)/g, (_, text, url) =>
    SAFE_URL.test(url) ? keep(`<a href="${url}" target="_blank" rel="noopener noreferrer">${emphasis(text)}</a>`) : text);
  s = s.replace(
    /(^|[\s(])(https?:\/\/(?:(?!&lt;|&gt;|&quot;)[^\s\u0000])+?)(?=[.,;:!?)]*(?:\s|$|&lt;|&gt;|&quot;))/g,
    (_, pre, url) => `${pre}${keep(`<a href="${url}" target="_blank" rel="noopener noreferrer">${url}</a>`)}`,
  );
  s = emphasis(s);
  while (/\u0000\d+\u0000/.test(s)) s = s.replace(/\u0000(\d+)\u0000/g, (_, n) => toks[n]);
  return s;
}
