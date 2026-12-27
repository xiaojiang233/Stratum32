import type { MountedFolder } from './game';

export type ExplorerItem = {
  key: string; // normalized lowercase relative path, e.g. "pinball/pinball.exe"
  label: string; // display relative path with original casing
  size: number;
  readBytes: (maxBytes?: number) => Promise<Uint8Array>;
  mime: string;
};

type DirEntry =
  | { kind: 'dir'; name: string; rel: string; count: number }
  | { kind: 'file'; name: string; item: ExplorerItem };

const TEXT_EXT = new Set([
  'txt',
  'ini',
  'inf',
  'cfg',
  'log',
  'md',
  'json',
  'xml',
  'csv',
  'bat',
  'cmd',
  'asm',
  'c',
  'h',
  'cpp',
  'hpp',
  'rs',
  'ts',
  'js',
  'mjs',
  'css',
  'html',
  'htm',
  'svg',
  'reg',
]);
const IMG_EXT = new Set(['bmp', 'png', 'jpg', 'jpeg', 'gif', 'webp', 'ico']);
const AUDIO_EXT = new Set(['wav', 'mp3', 'ogg']);

const MAX_TEXT_BYTES = 256 * 1024;
const MAX_HEX_BYTES = 1024;
const MAX_EXE_HEX_BYTES = 512;

function extOf(name: string) {
  const dot = name.lastIndexOf('.');
  return dot >= 0 ? name.slice(dot + 1).toLowerCase() : '';
}

function formatSize(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1048576).toFixed(2)} MB`;
}

function hexDump(bytes: Uint8Array, totalSize: number) {
  const lines: string[] = [];
  for (let off = 0; off < bytes.length; off += 16) {
    const slice = bytes.subarray(off, Math.min(off + 16, bytes.length));
    const addr = off.toString(16).toUpperCase().padStart(8, '0');
    const hex: string[] = [];
    let ascii = '';
    for (let i = 0; i < 16; i++) {
      if (i < slice.length) {
        const b = slice[i];
        hex.push(b.toString(16).toUpperCase().padStart(2, '0'));
        ascii += b >= 32 && b <= 126 ? String.fromCharCode(b) : '.';
      } else {
        hex.push('  ');
      }
    }
    lines.push(`${addr}  ${hex.slice(0, 8).join(' ')}  ${hex.slice(8).join(' ')}  |${ascii}|`);
  }
  if (totalSize > bytes.length) {
    lines.push(`... showing first ${bytes.length} of ${formatSize(totalSize)} (read-only)`);
  }
  return lines.join('\n');
}

function mimeFor(ext: string, fallback: string) {
  if (fallback) return fallback;
  if (ext === 'bmp') return 'image/bmp';
  if (ext === 'png') return 'image/png';
  if (ext === 'jpg' || ext === 'jpeg') return 'image/jpeg';
  if (ext === 'gif') return 'image/gif';
  if (ext === 'webp') return 'image/webp';
  if (ext === 'ico') return 'image/x-icon';
  if (ext === 'wav') return 'audio/wav';
  if (ext === 'mp3') return 'audio/mpeg';
  if (ext === 'ogg') return 'audio/ogg';
  return 'application/octet-stream';
}

export function folderItems(folder: MountedFolder): ExplorerItem[] {
  const out: ExplorerItem[] = [];
  for (const [key, file] of folder.files) {
    const rel = key.startsWith('c:/') ? key.slice(3) : key;
    const label = folder.labels.get(key) ?? rel;
    out.push({
      key: rel,
      label,
      size: file.size,
      mime: mimeFor(extOf(label), file.type),
      readBytes: async (maxBytes) => {
        const blob = maxBytes !== undefined ? file.slice(0, maxBytes) : file;
        return new Uint8Array(await blob.arrayBuffer());
      },
    });
  }
  return out;
}

export class FileExplorer {
  private dialog: HTMLDialogElement;
  private crumbs: HTMLElement;
  private list: HTMLElement;
  private preview: HTMLElement;
  private summary: HTMLElement;
  private upBtn: HTMLButtonElement;
  private cwd = ''; // normalized lowercase relative dir, "" for C:\, otherwise ends with "/"
  private selected?: string;
  private previewUrl?: string;
  private token = 0;
  private items: ExplorerItem[] = [];
  private folderLabel = 'C:\\';
  private onRun: (item: ExplorerItem) => void;

  constructor(onRun: (item: ExplorerItem) => void) {
    this.onRun = onRun;
    this.dialog = document.getElementById('explorer') as HTMLDialogElement;
    this.crumbs = document.getElementById('explorer-crumbs')!;
    this.list = document.getElementById('explorer-list')!;
    this.preview = document.getElementById('explorer-preview')!;
    this.summary = document.getElementById('explorer-summary')!;
    this.upBtn = document.getElementById('explorer-up') as HTMLButtonElement;

    document.getElementById('explorer-close')!.onclick = () => this.close();
    this.upBtn.onclick = () => {
      if (!this.cwd) return;
      const trimmed = this.cwd.slice(0, -1);
      const slash = trimmed.lastIndexOf('/');
      this.cwd = slash >= 0 ? trimmed.slice(0, slash + 1) : '';
      this.selected = undefined;
      this.render();
    };
    this.dialog.addEventListener('close', () => this.revoke());
  }

  private revoke() {
    if (this.previewUrl) {
      URL.revokeObjectURL(this.previewUrl);
      this.previewUrl = undefined;
    }
  }

  open(items: ExplorerItem[], folderLabel: string, resetDir = false) {
    this.items = items;
    this.folderLabel = folderLabel;
    if (resetDir || !items.some((it) => it.key.startsWith(this.cwd))) {
      this.cwd = '';
      this.selected = undefined;
    }
    this.render();
    if (!this.dialog.open) this.dialog.showModal();
  }

  update(items: ExplorerItem[], folderLabel: string) {
    this.items = items;
    this.folderLabel = folderLabel;
    if (this.dialog.open) this.render();
  }

  close() {
    this.revoke();
    if (this.dialog.open) this.dialog.close();
  }

  get isOpen() {
    return this.dialog.open;
  }

  private entries(): DirEntry[] {
    const dirs = new Map<string, { name: string; count: number }>();
    const files: Array<{ name: string; item: ExplorerItem }> = [];
    for (const item of this.items) {
      if (!item.key.startsWith(this.cwd)) continue;
      const restKey = item.key.slice(this.cwd.length);
      const restLabel = item.label.slice(this.cwd.length);
      const slash = restKey.indexOf('/');
      if (slash >= 0) {
        const dirKey = restKey.slice(0, slash);
        const dirLabel = restLabel.slice(0, slash);
        const cur = dirs.get(dirKey);
        if (cur) cur.count++;
        else dirs.set(dirKey, { name: dirLabel, count: 1 });
      } else if (restKey) {
        files.push({ name: restLabel, item });
      }
    }
    const dirEntries: DirEntry[] = [...dirs.entries()]
      .sort((a, b) => a[0].localeCompare(b[0]))
      .map(([k, v]) => ({ kind: 'dir', name: v.name, rel: this.cwd + k + '/', count: v.count }));
    const fileEntries: DirEntry[] = files
      .sort((a, b) => a.item.key.localeCompare(b.item.key))
      .map((f) => ({ kind: 'file', name: f.name, item: f.item }));
    return [...dirEntries, ...fileEntries];
  }

  private renderCrumbs() {
    this.crumbs.replaceChildren();
    this.upBtn.disabled = !this.cwd;

    const addCrumb = (text: string, target: string, last: boolean) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'crumb' + (last ? ' active' : '');
      btn.textContent = text;
      btn.disabled = last;
      btn.onclick = () => {
        this.cwd = target;
        this.selected = undefined;
        this.render();
      };
      this.crumbs.append(btn);
    };

    const parts = this.cwd ? this.cwd.slice(0, -1).split('/') : [];
    addCrumb('C:\\', '', parts.length === 0);
    // Recover original casing for breadcrumb segments from the first matching item.
    const sample = this.items.find((it) => it.key.startsWith(this.cwd))?.label.split('/') ?? [];
    let acc = '';
    parts.forEach((seg, idx) => {
      if (idx > 0) {
        const sep = document.createElement('span');
        sep.className = 'crumb-sep';
        sep.textContent = '\\';
        this.crumbs.append(sep);
      }
      acc += seg + '/';
      addCrumb(sample[idx] ?? seg, acc, idx === parts.length - 1);
    });
  }

  private badgeFor(ext: string) {
    if (ext === 'exe') return 'EXE';
    if (ext === 'dll') return 'DLL';
    if (IMG_EXT.has(ext)) return 'IMG';
    if (AUDIO_EXT.has(ext)) return 'SND';
    if (TEXT_EXT.has(ext)) return 'TXT';
    return 'BIN';
  }

  private render() {
    this.renderCrumbs();
    const list = this.entries();
    const dirCount = list.filter((e) => e.kind === 'dir').length;
    const fileCount = list.length - dirCount;
    this.summary.textContent = `${this.folderLabel} · ${dirCount} folder(s), ${fileCount} file(s) · ${this.items.length} total`;
    this.list.replaceChildren();

    if (!list.length) {
      const empty = document.createElement('div');
      empty.className = 'explorer-empty';
      empty.textContent = 'No files mounted on C:\\. Use Open folder or Open files.';
      this.list.append(empty);
      this.clearPreview('Select a folder or open files to inspect C:\\.');
      return;
    }

    for (const entry of list) {
      const row = document.createElement('div');
      row.className = 'exp-row';
      if (entry.kind === 'file' && entry.item.key === this.selected) {
        row.classList.add('selected');
      }
      const badge = document.createElement('span');
      const name = document.createElement('span');
      name.className = 'exp-name';
      name.textContent = entry.name;
      const meta = document.createElement('span');
      meta.className = 'exp-meta';

      if (entry.kind === 'dir') {
        badge.className = 'exp-kind dir';
        badge.textContent = 'DIR';
        meta.textContent = `${entry.count} item(s)`;
        row.append(badge, name, meta);
        row.onclick = () => {
          this.cwd = entry.rel;
          this.selected = undefined;
          this.render();
        };
      } else {
        const ext = extOf(entry.name);
        badge.className = 'exp-kind ' + (ext === 'exe' ? 'exe' : ext === 'dll' ? 'dll' : '');
        badge.textContent = this.badgeFor(ext);
        meta.textContent = formatSize(entry.item.size);
        row.append(badge, name, meta);
        if (ext === 'exe') {
          const run = document.createElement('button');
          run.type = 'button';
          run.className = 'run-pill';
          run.textContent = 'Run';
          run.onclick = (e) => {
            e.stopPropagation();
            this.onRun(entry.item);
          };
          row.append(run);
        }
        row.onclick = () => {
          this.selected = entry.item.key;
          this.render();
        };
        row.ondblclick = () => {
          if (ext === 'exe') this.onRun(entry.item);
        };
      }
      this.list.append(row);
    }

    const activeItem = this.items.find((it) => it.key === this.selected);
    if (activeItem) void this.showPreview(activeItem);
    else this.clearPreview('Click a file to inspect (read-only), or click Run on any .exe.');
  }

  private clearPreview(hint: string) {
    this.token++;
    this.revoke();
    this.preview.replaceChildren();
    const p = document.createElement('div');
    p.className = 'explorer-empty';
    p.textContent = hint;
    this.preview.append(p);
  }

  private async showPreview(item: ExplorerItem) {
    const id = ++this.token;
    this.revoke();
    this.preview.replaceChildren();

    const header = document.createElement('div');
    header.className = 'exp-preview-head';
    const pathEl = document.createElement('div');
    pathEl.className = 'exp-preview-path';
    pathEl.textContent = 'C:\\' + item.label.replace(/\//g, '\\');
    const infoEl = document.createElement('div');
    infoEl.className = 'exp-preview-info';
    const ext = extOf(item.label);
    infoEl.textContent = `${formatSize(item.size)} · ${item.mime} · Read-only`;
    header.append(pathEl, infoEl);
    if (ext === 'exe') {
      const runBtn = document.createElement('button');
      runBtn.type = 'button';
      runBtn.className = 'exp-run-btn';
      runBtn.textContent = 'Run executable';
      runBtn.onclick = () => this.onRun(item);
      header.append(runBtn);
    }
    this.preview.append(header);

    const body = document.createElement('div');
    body.className = 'exp-preview-body';
    body.textContent = 'Reading...';
    this.preview.append(body);

    try {
      if (IMG_EXT.has(ext)) {
        const bytes = await item.readBytes();
        if (id !== this.token) return;
        const url = URL.createObjectURL(
          new Blob([bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer], {
            type: item.mime,
          }),
        );
        this.previewUrl = url;
        const img = document.createElement('img');
        img.src = url;
        img.alt = item.label;
        img.className = 'exp-img';
        body.replaceChildren(img);
      } else if (AUDIO_EXT.has(ext)) {
        const bytes = await item.readBytes();
        if (id !== this.token) return;
        const url = URL.createObjectURL(
          new Blob([bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer], {
            type: item.mime,
          }),
        );
        this.previewUrl = url;
        const audio = document.createElement('audio');
        audio.controls = true;
        audio.src = url;
        audio.className = 'exp-audio';
        body.replaceChildren(audio);
      } else if (TEXT_EXT.has(ext)) {
        const bytes = await item.readBytes(MAX_TEXT_BYTES);
        if (id !== this.token) return;
        const pre = document.createElement('pre');
        pre.className = 'exp-pre';
        let text = new TextDecoder('utf-8', { fatal: false }).decode(bytes);
        if (item.size > bytes.length) {
          text += `\n\n... truncated (${formatSize(bytes.length)} of ${formatSize(item.size)} shown)`;
        }
        pre.textContent = text;
        body.replaceChildren(pre);
      } else {
        const cap = ext === 'exe' || ext === 'dll' ? MAX_EXE_HEX_BYTES : MAX_HEX_BYTES;
        const bytes = await item.readBytes(cap);
        if (id !== this.token) return;
        const pre = document.createElement('pre');
        pre.className = 'exp-pre exp-hex';
        pre.textContent = hexDump(bytes, item.size);
        body.replaceChildren(pre);
      }
    } catch (e) {
      if (id !== this.token) return;
      body.textContent = 'Preview failed: ' + String(e);
    }
  }
}
