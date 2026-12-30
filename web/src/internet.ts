// Browser policy for guest WinINet. The allowlist comes from a user-edited
// control, never the PE, URL parameters, mounted files or persisted settings.
const limit = 8 * 1024 * 1024;
const timeout = 15_000;

export function allowedOrigin(value: string): string {
  if (!value.trim()) return '';
  const u = new URL(value.trim());
  if (
    u.protocol !== 'https:' || u.port || u.username || u.password ||
    u.pathname !== '/' || u.search || u.hash ||
    !/^[a-z0-9.-]+\.[a-z]{2,}$/.test(u.hostname) ||
    /\.(localhost|local|internal|home|lan)$/.test(u.hostname)
  ) throw Error('Enter a public HTTPS origin without a path, port or credentials.');
  return u.origin;
}

export async function getInternet(
  raw: string, allowed: string, full: boolean, cancel: AbortController,
  method: string, rawHeaders: string, upload: Uint8Array,
) {
  const fail = (error: number) => ({ status: 0, type: '', body: new Uint8Array(), error });
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return fail(12005);
  }
  if (url.username || url.password || !['http:', 'https:'].includes(url.protocol)) return fail(5);
  if (!full && (!allowed || url.protocol !== 'https:' || url.origin !== allowed ||
    method !== 'GET' || rawHeaders || upload.length)) return fail(5);
  if (upload.length > limit) return fail(8);
  const timer = window.setTimeout(() => cancel.abort(), timeout);
  try {
    const headers = new Headers();
    for (const line of rawHeaders.split('\r\n')) {
      if (!line) continue;
      const colon = line.indexOf(':');
      if (colon < 1) return fail(87);
      headers.append(line.slice(0, colon), line.slice(colon + 1).trim());
    }
    const response = await fetch(url, {
      method, headers, body: upload.length ? upload.slice() : undefined, mode: 'cors', credentials: 'omit', referrerPolicy: 'no-referrer',
      redirect: full ? 'follow' : 'error', cache: 'no-store', signal: cancel.signal,
    });
    const reader = response.body?.getReader();
    const chunks: Uint8Array[] = [];
    let size = 0;
    if (reader) {
      for (;;) {
        const chunk = await reader.read();
        if (chunk.done) break;
        size += chunk.value.length;
        if (size > limit) {
          cancel.abort();
          return fail(8);
        }
        chunks.push(chunk.value);
      }
    }
    const body = new Uint8Array(size);
    let offset = 0;
    for (const chunk of chunks) {
      body.set(chunk, offset);
      offset += chunk.byteLength;
    }
    return { status: response.status, type: response.headers.get('content-type') || '', body, error: 0 };
  } catch {
    return fail(cancel.signal.aborted ? 12002 : 12029);
  } finally {
    window.clearTimeout(timer);
  }
}
