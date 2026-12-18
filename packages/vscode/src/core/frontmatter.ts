/**
 * The small part of YAML frontmatter the extension needs: where the block is, and the value
 * of a top-level key that is a scalar or a list. Mirrors `src-tauri/src/vault/frontmatter.rs`
 * closely enough for `title`, `tags`, `hide-tasks` and `entries`.
 */

export interface Fences {
  /** Offset of the first YAML character (after the opening `---` line). */
  yamlStart: number;
  /** Offset of the closing `---` line. */
  yamlEnd: number;
  /** Offset of the first body character. */
  bodyStart: number;
}

/** The frontmatter block of a note, or null when it has none. A BOM is skipped. */
export function frontmatterFences(raw: string): Fences | null {
  const bom = raw.startsWith('\uFEFF') ? 1 : 0;
  let yamlStart: number;
  if (raw.startsWith('---\n', bom)) yamlStart = bom + 4;
  else if (raw.startsWith('---\r\n', bom)) yamlStart = bom + 5;
  else return null;
  let offset = yamlStart;
  while (offset < raw.length) {
    const newline = raw.indexOf('\n', offset);
    const end = newline === -1 ? raw.length : newline + 1;
    if (raw.slice(offset, end).replace(/[\r\n]+$/, '') === '---') return { yamlStart, yamlEnd: offset, bodyStart: end };
    offset = end;
  }
  return null;
}

export interface KeyBlock {
  /** Offsets in the YAML text of the lines that hold the key and its value. */
  from: number;
  to: number;
  value: string | string[];
}

function unquote(value: string): string {
  const text = value.trim();
  if (text.length >= 2 && ((text.startsWith('"') && text.endsWith('"')) || (text.startsWith("'") && text.endsWith("'")))) {
    return text.slice(1, -1);
  }
  return text;
}

function flowItems(text: string): string[] {
  return text.replace(/^\[/, '').replace(/\][^\]]*$/, '').split(',').map(unquote).filter(Boolean);
}

/** A top-level key of a YAML mapping: a scalar, a flow list (`[a, b]`) or a block list. */
export function readKey(yaml: string, key: string): KeyBlock | null {
  const lines = yaml.split('\n');
  let offset = 0;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].replace(/\r$/, '');
    const from = offset;
    offset += lines[i].length + 1;
    if (!line.startsWith(`${key}:`)) continue;
    const rest = line.slice(key.length + 1).trim();
    if (rest.startsWith('[')) {
      // A flow list may run over several lines.
      let text = rest;
      let last = i;
      while (!text.includes(']') && last + 1 < lines.length) {
        last += 1;
        text += ` ${lines[last].trim()}`;
        offset += lines[last].length + 1;
      }
      return { from, to: Math.min(offset, yaml.length), value: flowItems(text) };
    }
    if (rest && !rest.startsWith('#')) return { from, to: Math.min(offset, yaml.length), value: unquote(rest) };
    const items: string[] = [];
    let last = i;
    while (last + 1 < lines.length) {
      const item = /^\s*-\s+(.*)$/.exec(lines[last + 1].replace(/\r$/, ''));
      if (!item) break;
      items.push(unquote(item[1]));
      last += 1;
      offset += lines[last].length + 1;
    }
    return { from, to: Math.min(offset, yaml.length), value: items };
  }
  return null;
}

export interface NoteHead {
  title: string | null;
  tags: string[];
  hideTasks: boolean;
  /** Offset of the first body character (0 without frontmatter). */
  bodyStart: number;
}

const TRUE_WORDS = new Set(['true', 'yes', 'on', '1']);

export function readNoteHead(raw: string): NoteHead {
  const fences = frontmatterFences(raw);
  if (!fences) return { title: null, tags: [], hideTasks: false, bodyStart: 0 };
  const yaml = raw.slice(fences.yamlStart, fences.yamlEnd);
  const title = readKey(yaml, 'title')?.value;
  const tags = readKey(yaml, 'tags')?.value;
  const hide = readKey(yaml, 'hide-tasks')?.value;
  return {
    title: typeof title === 'string' && title ? title : null,
    tags: Array.isArray(tags) ? tags : tags ? tags.split(',').map((tag) => tag.trim()).filter(Boolean) : [],
    hideTasks: typeof hide === 'string' && TRUE_WORDS.has(hide.toLowerCase()),
    bodyStart: fences.bodyStart,
  };
}

/** `my-note_name.md` -> `my note name`, as HelixNotes titles a note without a `title` key. */
export function filenameToTitle(filename: string): string {
  const stem = filename.replace(/\.md$/i, '');
  return stem.replace(/(?<=[^ ])[-_](?=[^ ])/g, ' ');
}
