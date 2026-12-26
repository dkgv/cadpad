import React, { createContext, useContext, useEffect, useRef, useState } from 'react';
import { ChatMath, readMath, unwrapMath } from './chat-math';

/** Mirrors `runner::Step` in crates/agent. */
export type AgentStep =
  | { kind: 'thinking'; text: string; done: boolean }
  | { kind: 'text'; text: string }
  | { kind: 'tool'; id?: string; name: string; label: string; detail?: string; state: 'running' | 'done' | 'failed'; error?: string; started_at?: number; finished_at?: number };

type ToolStep = Extract<AgentStep, { kind: 'tool' }>;

/* ---------- Markdown: a small, safe subset rendered as React elements ---------- */

type ModelLinkProps = {
  resolveModel?: (path: string) => { entry: string; builder: string } | undefined;
  onOpenModel?: (entry: string, builder: string) => void;
};

/** Host actions behind `cadpad:` links in replies; provided by the chat pane. */
export type ChatLinkActions = { onSaveExport?: (revision: string, handle: string) => void };
export const ChatLinks = createContext<ChatLinkActions>({});

export type ChatLinkTarget =
  | { kind: 'export'; revision: string; handle: string }
  | { kind: 'model'; entry: string; builder?: string };

/**
 * The in-app link targets the agent is told to use (see SYSTEM in
 * crates/agent/src/runner.rs). Anything else is not a target and stays inert.
 *   cadpad:export/<revision>/<handle>   an export handle, saved via the Save dialog
 *   cadpad:model/<entry>[#<builder>]    a project model, opened in the canvas
 */
export function parseChatLink(href: string): ChatLinkTarget | undefined {
  const exported = href.match(/^cadpad:(?:\/\/)?export\/([\w.-]+)\/([0-9a-fA-F]{32}\.(?:step|stl))$/);
  if (exported) return { kind: 'export', revision: exported[1], handle: exported[2] };
  const model = href.match(/^cadpad:(?:\/\/)?model\/([^#]+)(?:#(.+))?$/);
  if (model) {
    try {
      const entry = decodeURIComponent(model[1]).replace(/^\.\//, '');
      if (entry && !entry.split('/').includes('..')) return { kind: 'model', entry, builder: model[2] && decodeURIComponent(model[2]) };
    } catch { /* malformed escapes stay inert */ }
  }
  return undefined;
}

function ChatLink({ label, href, link }: { label: string; href: string; link?: ModelLinkProps }) {
  const actions = useContext(ChatLinks);
  const target = parseChatLink(href);
  if (target?.kind === 'export' && actions.onSaveExport) {
    const format = target.handle.toLowerCase().endsWith('.step') ? 'STEP' : 'STL';
    return <button type="button" className="md-link is-action" title={`Save the ${format} file…`} onClick={() => actions.onSaveExport!(target.revision, target.handle)}>{label}</button>;
  }
  if (target?.kind === 'model' && link?.resolveModel && link.onOpenModel) {
    const model = link.resolveModel(target.entry);
    if (model) return <button type="button" className="md-link is-action" title={`Open ${model.entry}`} onClick={() => link.onOpenModel!(model.entry, target.builder ?? model.builder)}>{label}</button>;
  }
  return <span className="md-link">{label}</span>;
}

function inline(text: string, key: string, link?: ModelLinkProps): React.ReactNode[] {
  // `code`, math, **bold**, *em* / _em_, [label](url). Only `cadpad:` targets act; other links render as their label.
  // Single-dollar math must hug its content and not run into a digit, so "$5 and $10" stays text.
  const pattern = /(`[^`\n]+`|\\\(.+?\\\)|\\\[.+?\\\]|\$\$[^$\n]+\$\$|(?<![\\$\w])\$(?![\s$])(?:\\.|[^$\\\n])*(?<!\s)\$(?![\d$])|\*\*[^*\n]+\*\*|\*[^*\s][^*\n]*\*|_[^_\s][^_\n]*_(?!\w)|\[[^\]\n]+\]\([^)\s]+\))/g;
  const out: React.ReactNode[] = [];
  let last = 0, match: RegExpExecArray | null, index = 0;
  while ((match = pattern.exec(text))) {
    // An underscore inside a name (toe_low_neg) is not emphasis.
    if (match[0][0] === '_' && match.index > 0 && /\w/.test(text[match.index - 1])) { pattern.lastIndex = match.index + 1; continue; }
    if (match.index > last) out.push(text.slice(last, match.index));
    const token = match[0], k = `${key}-${index++}`;
    if (token.startsWith('`')) {
      const code = token.slice(1, -1);
      const target = link?.onOpenModel && link.resolveModel ? link.resolveModel(code) : undefined;
      if (target && link?.onOpenModel) {
        out.push(<button type="button" key={k} className="md-model-link" title={`Open ${target.entry}`} onClick={() => link.onOpenModel!(target.entry, target.builder)}><code>{code}</code></button>);
      } else {
        out.push(<code key={k}>{code}</code>);
      }
    }
    else if (unwrapMath(token)) out.push(<ChatMath key={k} {...unwrapMath(token)!} />);
    else if (token.startsWith('**')) out.push(<strong key={k}>{inline(token.slice(2, -2), k, link)}</strong>);
    else if (token.startsWith('[')) { const end = token.indexOf(']'); out.push(<ChatLink key={k} label={token.slice(1, end)} href={token.slice(end + 2, -1)} link={link} />); }
    else out.push(<em key={k}>{inline(token.slice(1, -1), k, link)}</em>);
    last = match.index + token.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

/** Split a GFM row on unescaped pipes that sit outside inline code and \(math\). */
function splitTableRow(line: string): string[] | null {
  const trimmed = line.trim();
  if (!trimmed.includes('|')) return null;
  let body = trimmed.startsWith('|') ? trimmed.slice(1) : trimmed;
  if (body.endsWith('|') && !body.endsWith('\\|')) body = body.slice(0, -1);
  const cells: string[] = [];
  let current = '', code = false;
  for (let i = 0; i < body.length; i++) {
    const ch = body[i];
    if (ch === '`') { code = !code; current += ch; continue; }
    if (!code && ch === '\\' && body[i + 1] === '(') {
      const close = body.indexOf('\\)', i + 2);
      if (close > 0) { current += body.slice(i, close + 2); i = close + 1; continue; }
    }
    if (!code && ch === '\\' && body[i + 1] === '|') { current += '|'; i++; continue; }
    if (!code && ch === '|') { cells.push(current.trim()); current = ''; continue; }
    current += ch;
  }
  cells.push(current.trim());
  return cells;
}

type ColumnAlign = 'left' | 'center' | 'right';
type ColumnSpec = { align: ColumnAlign; explicit: boolean };

const TABLE_RULE = /^:?-+:?$/;
const NUMERIC_CELL = /^-?\d[\d,]*(?:\.\d+)?(?:\s*[A-Za-z%°µ/]+)?$/;

function tableSeparator(line: string): ColumnSpec[] | null {
  const cells = splitTableRow(line);
  if (!cells?.length || !line.trim().startsWith('|')) return null;
  const spec: ColumnSpec[] = [];
  for (const cell of cells) {
    if (!TABLE_RULE.test(cell)) return null;
    const left = cell.startsWith(':'), right = cell.endsWith(':');
    spec.push({ align: left && right ? 'center' : right ? 'right' : 'left', explicit: left || right });
  }
  return spec;
}

function startsTable(lines: string[], index: number) {
  const header = lines[index]?.trim().startsWith('|') ? splitTableRow(lines[index]) : null;
  const spec = tableSeparator(lines[index + 1] ?? '');
  return !!header && !!spec && header.length >= 2 && header.length === spec.length;
}

function readTable(lines: string[], index: number) {
  if (!startsTable(lines, index)) return null;
  const header = splitTableRow(lines[index])!;
  const spec = tableSeparator(lines[index + 1])!;
  const rows: string[][] = [];
  let next = index + 2;
  while (next < lines.length && lines[next].trim() && !/^\s*```/.test(lines[next]) && !/^#{1,4}\s/.test(lines[next]) && !startsTable(lines, next)) {
    const cells = splitTableRow(lines[next]);
    if (!cells) break;
    rows.push(cells);
    next++;
  }
  return { header, spec, rows, next };
}

function MarkdownTable({ header, spec, rows, link, id }: { header: string[]; spec: ColumnSpec[]; rows: string[][]; link?: ModelLinkProps; id: string }) {
  const width = Math.max(header.length, spec.length, ...rows.map(row => row.length));
  const cells = (row: string[]) => Array.from({ length: width }, (_, col) => row[col] ?? '');
  const align: ColumnAlign[] = Array.from({ length: width }, (_, col) => {
    const column = spec[col];
    if (column && (column.explicit || column.align !== 'left')) return column.align;
    const values = rows.map(row => (row[col] ?? '').trim()).filter(Boolean);
    return values.length > 0 && values.every(value => NUMERIC_CELL.test(value)) ? 'right' : 'left';
  });
  return <div className="md-table-wrap"><table className="md-table">
    <thead><tr>{cells(header).map((cell, col) => <th key={col} scope="col" data-align={align[col]}>{inline(cell, `${id}-h${col}`, link)}</th>)}</tr></thead>
    {rows.length > 0 && <tbody>{rows.map((row, r) => <tr key={r}>{cells(row).map((cell, col) => <td key={col} data-align={align[col]}>{inline(cell, `${id}-${r}-${col}`, link)}</td>)}</tr>)}</tbody>}
  </table></div>;
}

export function Markdown({ text, resolveModel, onOpenModel }: { text: string } & ModelLinkProps) {
  const link = resolveModel && onOpenModel ? { resolveModel, onOpenModel } : undefined;
  // Older replies may contain internal record notes the model copied; never show them.
  const lines = text.replace(/\r\n?/g, '\n').replace(/\[Cadpad record:.*/g, '').split('\n');
  const blocks: React.ReactNode[] = [];
  let i = 0, key = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    const fence = line.match(/^\s*```(\w*)/);
    if (fence) {
      const body: string[] = [];
      for (i++; i < lines.length && !/^\s*```/.test(lines[i]); i++) body.push(lines[i]);
      i++;
      blocks.push(<pre key={key++} className="md-code"><code>{body.join('\n')}</code></pre>);
      continue;
    }
    const math = readMath(lines, i);
    if (math) {
      blocks.push(<ChatMath key={key++} tex={math.tex} source={math.source} display />);
      i = math.next;
      continue;
    }
    const heading = line.match(/^(#{1,4})\s+(.*)$/);
    if (heading) {
      blocks.push(<p key={key++} className={`md-heading md-h${heading[1].length}`}>{inline(heading[2], `h${key}`, link)}</p>);
      i++; continue;
    }
    if (/^\s*([-*•]|\d+[.)])\s+/.test(line)) {
      const ordered = /^\s*\d+[.)]\s+/.test(line), items: string[] = [];
      while (i < lines.length && /^\s*([-*•]|\d+[.)])\s+/.test(lines[i])) {
        items.push(lines[i].replace(/^\s*([-*•]|\d+[.)])\s+/, ''));
        i++;
        // Indented continuation lines belong to the item.
        while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !/^\s*([-*•]|\d+[.)])\s+/.test(lines[i])) items[items.length - 1] += ' ' + lines[i++].trim();
      }
      const children = items.map((item, n) => <li key={n}>{inline(item, `l${key}-${n}`, link)}</li>);
      blocks.push(ordered ? <ol key={key++}>{children}</ol> : <ul key={key++}>{children}</ul>);
      continue;
    }
    const table = readTable(lines, i);
    if (table) {
      blocks.push(<MarkdownTable key={key++} header={table.header} spec={table.spec} rows={table.rows} link={link} id={`t${key}`} />);
      i = table.next;
      continue;
    }
    const paragraph: string[] = [];
    while (i < lines.length && lines[i].trim() && !/^\s*```/.test(lines[i]) && !/^#{1,4}\s/.test(lines[i]) && !/^\s*([-*•]|\d+[.)])\s+/.test(lines[i]) && !startsTable(lines, i) && !readMath(lines, i)) paragraph.push(lines[i++]);
    blocks.push(<p key={key++}>{paragraph.flatMap((part, n) => n ? [<br key={`br${n}`} />, ...inline(part, `p${key}-${n}`, link)] : inline(part, `p${key}-${n}`, link))}</p>);
  }
  return <div className="markdown">{blocks}</div>;
}

/* ---------- Steps ---------- */

const tail = (text: string, size: number) => {
  const clean = text.replace(/\s+/g, ' ').trim();
  return clean.length > size ? `…${clean.slice(clean.length - size)}` : clean;
};

/** How long a call ran: 420ms, 3.4s, 1m 12s. */
function duration(ms: number) {
  const safe = Math.max(0, ms);
  if (safe < 1000) return `${Math.round(safe)}ms`;
  const seconds = safe / 1000;
  if (seconds < 60) return `${seconds < 10 ? seconds.toFixed(1) : Math.round(seconds)}s`;
  return `${Math.floor(seconds / 60)}m ${Math.round(seconds % 60)}s`;
}

/** Ticks while a tool is running so its elapsed time stays current. */
function useNow(active: boolean) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

function ToolRow({ step, now }: { step: ToolStep; now: number }) {
  const started = step.started_at ?? 0;
  const finished = step.finished_at ?? (step.state === 'running' ? now : started);
  const took = started ? duration(finished - started) : '';
  const reason = step.state === 'failed' && step.error?.trim() ? step.error.trim() : step.detail;
  return <li className={`step-tool is-${step.state}`} title={step.error?.trim() || step.name}>
    <span className="step-icon" aria-hidden="true">{step.state === 'done' ? '✓' : step.state === 'failed' ? '!' : ''}</span>
    <span className="step-label">{step.label}{step.state === 'running' ? '…' : ''}</span>
    {took && <span className="step-time">{took}</span>}
    {reason && <span className={`step-detail${step.state === 'failed' && step.error?.trim() ? ' is-error' : ''}`}>{reason}</span>}
    <span className="visually-hidden">{step.state === 'running' ? ' (in progress)' : step.state === 'failed' ? ' (needs attention)' : ' (done)'}</span>
  </li>;
}

function Thinking({ step, live }: { step: Extract<AgentStep, { kind: 'thinking' }>; live: boolean }) {
  if (live && !step.done) return <div className="step-thinking is-active" role="status">
    <span className="thinking-label">Thinking</span>
    {step.text.trim() && <p className="thinking-hint">{tail(step.text, 180)}</p>}
  </div>;
  if (!step.text.trim()) return null;
  return <details className="step-thinking"><summary>Thought</summary><p>{step.text.trim()}</p></details>;
}

function ToolGroup({ group, live, now, idKey }: { group: ToolStep[]; live: boolean; now: number; idKey: number }) {
  const list = <ul className="step-tools">{group.map((tool, n) => <ToolRow key={tool.id ?? `${idKey}-${n}`} step={tool} now={now} />)}</ul>;
  // A finished reply is already behind the steps summary, so its calls are listed directly.
  if (!live || group.length <= 1 || group.some(tool => tool.state === 'running')) return list;
  const hasTiming = group.some(tool => (tool.started_at ?? 0) > 0);
  const totalMs = group.reduce((sum, tool) => sum + (tool.started_at && tool.finished_at ? Math.max(0, tool.finished_at - tool.started_at) : 0), 0);
  const failed = group.filter(tool => tool.state === 'failed').length;
  return <details className="step-thinking step-tool-group">
    <summary>{group.length} tool calls{hasTiming && <span className="step-time">{duration(totalMs)}</span>}{failed ? ` · ${failed} needed another try` : ''}</summary>
    {list}
  </details>;
}

/** Thinking, narration and tool calls in the order they happened. */
export function StepList({ steps, live, resolveModel, onOpenModel }: { steps: AgentStep[]; live: boolean } & ModelLinkProps) {
  const now = useNow(live && steps.some(step => step.kind === 'tool' && step.state === 'running'));
  const out: React.ReactNode[] = [];
  for (let i = 0; i < steps.length; i++) {
    const step = steps[i];
    if (step.kind === 'tool') {
      const group: ToolStep[] = [];
      while (i < steps.length && steps[i].kind === 'tool') group.push(steps[i++] as ToolStep);
      i--;
      out.push(<ToolGroup key={`tools${i}`} group={group} live={live} now={now} idKey={i} />);
    } else if (step.kind === 'thinking') out.push(<Thinking key={`think${i}`} step={step} live={live} />);
    else if (step.text.trim()) out.push(<Markdown key={`text${i}`} text={step.text} resolveModel={resolveModel} onOpenModel={onOpenModel} />);
  }
  return <div className="agent-steps">{out}</div>;
}

/** Thought blocks nest as details inside the steps bundle. */
function hasNestedDisclosures(steps: AgentStep[]) {
  return steps.some(step => step.kind === 'thinking' && !!step.text.trim());
}

/** A finished reply: the answer up front, with what the agent did tucked away. */
export function FinishedReply({ text, steps, resolveModel, onOpenModel }: { text: string; steps?: AgentStep[] } & ModelLinkProps) {
  const all = steps ?? [];
  const tools = all.filter((step): step is ToolStep => step.kind === 'tool');
  const failed = tools.filter(step => step.state === 'failed').length;
  // The agent's last text segment is the answer. Everything before it keeps its
  // place in the timeline, so narration between tool calls stays in order.
  let answerAt = -1;
  if (tools.length) answerAt = all.reduce((found, step, i) => (step.kind === 'text' && !!step.text.trim() ? i : found), -1);
  const answerStep = answerAt >= 0 ? all[answerAt] : undefined;
  const timeline = answerAt < 0 ? all.filter(step => step.kind !== 'text') : [...all.slice(0, answerAt), ...all.slice(answerAt + 1)];
  const answer = answerStep?.kind === 'text' ? answerStep.text : text;
  const nested = hasNestedDisclosures(timeline);
  const summaryRef = useRef<HTMLDetailsElement>(null);
  const [allOpen, setAllOpen] = useState(false);
  useEffect(() => { setAllOpen(false); }, [steps]);
  function toggleNested(event: React.MouseEvent<HTMLButtonElement>) {
    event.preventDefault();
    event.stopPropagation();
    const root = summaryRef.current;
    if (!root) return;
    const items = root.querySelectorAll<HTMLDetailsElement>('.agent-steps details');
    if (!items.length) return;
    const open = [...items].some(item => !item.open);
    items.forEach(item => { item.open = open; });
    setAllOpen(open);
  }
  return <>
    {!!timeline.length && <details ref={summaryRef} className="step-summary">
      <summary>
        <span className="step-summary-label">{tools.length ? `${tools.length} ${tools.length === 1 ? 'step' : 'steps'}` : 'Thought process'}{failed ? ` · ${failed} needed another try` : ''}</span>
        {nested && <button type="button" className="step-toggle-nested" onClick={toggleNested}>{allOpen ? 'Collapse all' : 'Expand all'}</button>}
      </summary>
      <StepList steps={timeline} live={false} resolveModel={resolveModel} onOpenModel={onOpenModel} />
    </details>}
    <Markdown text={answer} resolveModel={resolveModel} onOpenModel={onOpenModel} />
  </>;
}

function useElapsed(since?: number) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => { const timer = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(timer); }, []);
  if (!since) return '';
  const seconds = Math.max(0, Math.round((now - since) / 1000));
  return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
}

/**
 * The in-progress reply: live steps plus, at the bottom, a "Thinking" line when
 * nothing above shows progress. A running tool row or an open thinking step
 * already says what is happening, so the line never repeats it.
 */
export function LiveReply({ steps, activity, startedAt, stopping, resolveModel, onOpenModel }: { steps: AgentStep[]; activity: string; startedAt?: number; stopping?: boolean } & ModelLinkProps) {
  const elapsed = useElapsed(startedAt);
  const shown = steps.some(step => (step.kind === 'tool' && step.state === 'running') || (step.kind === 'thinking' && !step.done));
  // Before the first step the activity (e.g. "Starting") is the only progress shown.
  const hint = stopping ? 'Stopping' : shown ? '' : steps.length ? 'Thinking' : activity || 'Thinking';
  return <>
    <StepList steps={steps} live resolveModel={resolveModel} onOpenModel={onOpenModel} />
    {hint && <p className="agent-status" role="status"><i aria-hidden="true" />{hint.replace(/…$/, '')}…{elapsed && <span>{elapsed}</span>}</p>}
  </>;
}
