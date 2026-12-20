import { esc } from './util.js';

const MAX_LEN = 100000;

const words = (s) => new RegExp(`\\b(?:${s.trim().split(/\s+/).join('|')})\\b`);

const DQ = /"(?:\\.|[^"\\\n])*"/;
const SQ = /'(?:\\.|[^'\\\n])*'/;
const NUM = /\b(?:0[xX][\da-fA-F_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)\b/;
const CSTYLE_COMMENT = /\/\/.*|\/\*[\s\S]*?\*\//;
const FN = /\b[A-Za-z_$][\w$]*(?=\()/;

const JS = [
  ['comment', CSTYLE_COMMENT],
  ['string', /"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|`(?:\\[\s\S]|[^`\\])*`/],
  ['number', NUM],
  ['keyword', words(`const let var function return if else for while do switch case break continue new class extends
    import export from default async await try catch finally throw typeof instanceof in of delete void yield static
    this super null undefined true false interface type enum implements public private protected readonly abstract
    as namespace declare`)],
  ['fn', FN],
];

const BASH = [
  ['comment', /(?<![$\w])#.*/],
  ['string', /"(?:\\[\s\S]|[^"\\])*"|'[^']*'/],
  ['variable', /\$\{[^}]*\}|\$\w+|\$[@#?*!$]/],
  ['keyword', words(`if then else elif fi for while until do done case esac in function return exit local export echo cd
    set unset source sudo`)],
  ['attr', /(?<=\s)--?[\w-]+/],
  ['number', NUM],
];

const C_LIKE = (kw, extra = []) => [
  ['comment', CSTYLE_COMMENT],
  ['string', /"""[\s\S]*?"""|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'/],
  ...extra,
  ['number', NUM],
  ['keyword', words(kw)],
  ['fn', FN],
];

const LANGS = {
  js: { rules: JS },
  python: {
    rules: [
      ['comment', /#.*/],
      ['string', /"""[\s\S]*?"""|'''[\s\S]*?'''|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'/],
      ['attr', /@\w[\w.]*/],
      ['number', NUM],
      ['keyword', words(`def class return if elif else for while in not and or is import from as with try except
        finally raise lambda pass break continue yield None True False self async await global nonlocal del assert`)],
      ['fn', /\b[A-Za-z_]\w*(?=\()/],
    ],
  },
  bash: { rules: BASH },
  'shell-session': { rules: [['prompt', /^[$#>] /], ...BASH] },
  powershell: {
    ci: true,
    rules: [
      ['comment', /#.*|<#[\s\S]*?#>/],
      ['string', /"(?:`[\s\S]|[^"`])*"|'[^']*'/],
      ['variable', /\$[\w:]+/],
      ['keyword', words(`function param if else elseif foreach for while return try catch finally throw switch break
        continue in begin process end`)],
      ['fn', /\b[a-z]+-[a-z]+\b/],
      ['attr', /(?<=\s)-[a-z]+/],
      ['number', NUM],
    ],
  },
  json: {
    rules: [
      ['attr', /"(?:\\.|[^"\\\n])*"(?=\s*:)/],
      ['string', DQ],
      ['number', /-?\b\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b/],
      ['keyword', words('true false null')],
    ],
  },
  yaml: {
    rules: [
      ['comment', /#.*/],
      ['attr', /^[ \t-]*[\w./-]+(?=\s*:(?:\s|$))/],
      ['string', /"(?:\\.|[^"\\\n])*"|'[^'\n]*'/],
      ['variable', /[&*]\w+/],
      ['number', NUM],
      ['keyword', words('true false null yes no')],
    ],
  },
  markdown: {
    rules: [
      ['keyword', /^#{1,6} .*$/],
      ['string', /`[^`\n]+`/],
      ['fn', /\*\*[^*\n]+\*\*/],
      ['attr', /\[[^\]\n]*\]\([^)\n]*\)/],
      ['comment', /^>.*$/],
      ['number', /^\s*(?:[-*+]|\d+\.)\s/],
    ],
  },
  css: {
    rules: [
      ['comment', /\/\*[\s\S]*?\*\//],
      ['string', /"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'/],
      ['keyword', /@[\w-]+/],
      ['attr', /[\w-]+(?=\s*:)/],
      ['number', /#[\da-fA-F]{3,8}\b|-?\d*\.?\d+(?:px|em|rem|%|vh|vw|s|ms|deg)?/],
    ],
  },
  markup: {
    rules: [
      ['comment', /<!--[\s\S]*?-->/],
      ['keyword', /<\/?[A-Za-z][\w:-]*|\/?>/],
      ['attr', /[\w:-]+(?==)/],
      ['string', /"[^"]*"|'[^']*'/],
      ['variable', /&\w+;/],
    ],
  },
  sql: {
    ci: true,
    rules: [
      ['comment', /--.*|\/\*[\s\S]*?\*\//],
      ['string', /'(?:''|[^'])*'/],
      ['number', NUM],
      ['keyword', words(`select from where and or not insert into values update set delete create table alter drop
        index join left right inner outer on group by order having limit offset as distinct union all null is in like
        between exists case when then else end primary key foreign references default count sum avg min max`)],
    ],
  },
  go: {
    rules: [
      ['comment', CSTYLE_COMMENT],
      ['string', /`[^`]*`|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'/],
      ['number', NUM],
      ['keyword', words(`break case chan const continue default defer else fallthrough for func go goto if import
        interface map package range return select struct switch type var nil true false iota`)],
      ['type', words('string int int8 int16 int32 int64 uint uint8 uint16 uint32 uint64 float32 float64 bool byte rune error any')],
      ['fn', FN],
    ],
  },
  rust: {
    rules: [
      ['comment', CSTYLE_COMMENT],
      ['string', /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])'/],
      ['variable', /'\w+\b/],
      ['number', NUM],
      ['keyword', words(`fn let mut const static struct enum impl trait pub use mod crate self Self super match if else
        loop while for in return break continue as ref move async await where type dyn unsafe true false`)],
      ['attr', /\b\w+!/],
      ['fn', FN],
    ],
  },
  csharp: {
    rules: C_LIKE(
      `abstract as async await base bool break case catch char class const continue decimal default delegate do double
       else enum event false finally float for foreach if in int interface internal is lock long namespace new null
       object out override private protected public readonly ref return sealed short static string struct switch this
       throw true try typeof uint ulong using var virtual void while`,
      [['string', /@"(?:""|[^"])*"/]],
    ),
  },
  java: {
    rules: C_LIKE(
      `abstract boolean break byte case catch char class const continue default do double else enum extends false final
       finally float for if implements import instanceof int interface long native new null package private protected
       public return short static super switch synchronized this throw throws true try var void volatile while record`,
      [['attr', /@\w+/]],
    ),
  },
  diff: {
    rules: [
      ['meta', /^(?:diff|index|---|\+\+\+) .*$/],
      ['keyword', /^@@.*$/],
      ['ins', /^\+.*$/],
      ['del', /^-.*$/],
    ],
  },
};

const ALIAS = {
  js: 'js', javascript: 'js', jsx: 'js', ts: 'js', typescript: 'js', tsx: 'js', mjs: 'js',
  python: 'python', py: 'python',
  bash: 'bash', sh: 'bash', shell: 'bash', zsh: 'bash',
  'shell-session': 'shell-session', console: 'shell-session',
  powershell: 'powershell', ps1: 'powershell', pwsh: 'powershell',
  json: 'json', yaml: 'yaml', yml: 'yaml',
  markdown: 'markdown', md: 'markdown',
  css: 'css', markup: 'markup', html: 'markup', xml: 'markup', svg: 'markup',
  sql: 'sql', go: 'go', golang: 'go', rust: 'rust', rs: 'rust',
  csharp: 'csharp', cs: 'csharp', 'c#': 'csharp', java: 'java', diff: 'diff', patch: 'diff',
};

const compiled = new Map();

function compile(name) {
  if (!compiled.has(name)) {
    const { rules, ci } = LANGS[name];
    compiled.set(name, {
      re: new RegExp(rules.map((r) => `(${r[1].source})`).join('|'), ci ? 'gmi' : 'gm'),
      classes: rules.map((r) => r[0]),
    });
  }
  return compiled.get(name);
}

export function highlight(code, lang) {
  const name = ALIAS[String(lang ?? '').toLowerCase()];
  if (!name || code.length > MAX_LEN) return esc(code);
  const { re, classes } = compile(name);
  re.lastIndex = 0;
  let out = '';
  let last = 0;
  let m;
  while ((m = re.exec(code))) {
    if (m[0] === '') {
      re.lastIndex++;
      continue;
    }
    const group = m.findIndex((v, i) => i > 0 && v !== undefined) - 1;
    out += `${esc(code.slice(last, m.index))}<span class="tok-${classes[group]}">${esc(m[0])}</span>`;
    last = m.index + m[0].length;
  }
  return out + esc(code.slice(last));
}
