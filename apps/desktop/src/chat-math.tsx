import React, { useMemo } from 'react';
import temml from 'temml';

type MathSource = { tex: string; source: string; display: boolean };

const DELIMITERS = [['\\[', '\\]', true], ['$$', '$$', true], ['\\(', '\\)', false], ['$', '$', false]] as const;

/** The TeX inside a complete delimited token, or undefined when it is not math. */
export function unwrapMath(token: string): MathSource | undefined {
  for (const [open, close, display] of DELIMITERS) {
    if (token.length > open.length + close.length && token.startsWith(open) && token.endsWith(close)) {
      return { tex: token.slice(open.length, -close.length), source: token, display };
    }
  }
  return undefined;
}

/**
 * Read a display block (`\[ … \]` or `$$ … $$`) that starts at `index` and ends its line.
 * A block that is not closed yet, as while a reply streams, is not math.
 */
export function readMath(lines: string[], index: number): { tex: string; source: string; next: number } | null {
  const first = lines[index].trim();
  const close = first.startsWith('\\[') ? '\\]' : first.startsWith('$$') ? '$$' : null;
  if (!close) return null;
  const body: string[] = [];
  for (let i = index; i < lines.length && lines[i].trim(); i++) {
    const line = lines[i].trim();
    const end = line.indexOf(close, i === index ? 2 : 0);
    body.push(line);
    if (end < 0) continue;
    // Trailing punctuation is dropped; other trailing text leaves the line to the inline renderer.
    const rest = line.slice(end + 2);
    if (!/^\s*[.,;:]?$/.test(rest)) return null;
    const source = body.join('\n').slice(0, body.join('\n').length - rest.length);
    const tex = source.slice(2, -2).trim();
    return tex ? { tex, source, next: i + 1 } : null;
  }
  return null;
}

/** TeX as native MathML. Temml escapes text and, untrusted, refuses links and HTML; bad TeX shows as written. */
export function ChatMath({ tex, source, display }: MathSource) {
  const html = useMemo(() => {
    try { return temml.renderToString(tex, { displayMode: display, throwOnError: true, trust: false, maxExpand: 200, maxSize: [20, 20] }); }
    catch { return null; }
  }, [tex, display]);
  if (html === null) return <>{source}</>;
  return <span className={`md-math${display ? ' is-display' : ''}`} dangerouslySetInnerHTML={{ __html: html }} />;
}
