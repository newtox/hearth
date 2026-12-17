import { serverError, t } from './i18n.svelte';

export const isTauri = '__TAURI_INTERNALS__' in window;
export const isElectron = 'hearthDesktop' in window;
export const isApp = isTauri || isElectron;
const client = !isApp ? 'web' : /android/i.test(navigator.userAgent) ? 'android' : 'desktop';

/** The server's address without a trailing slash. Empty when the web app runs on the server itself. */
export function base(): string {
  return (localStorage.getItem('hearth_server') ?? import.meta.env.VITE_SERVER_URL ?? '').replace(/\/+$/, '');
}

/** The shareable link for an invite code. */
export function inviteUrl(code: string) {
  return `${base() || location.origin}/#/invite/${code}`;
}

/** Sets the server the app talks to, adding https:// if no scheme is given. Empty resets it. */
export function setServer(url: string) {
  const clean = url.trim().replace(/\/+$/, '');
  if (clean) localStorage.setItem('hearth_server', /^https?:\/\//.test(clean) ? clean : `https://${clean}`);
  else localStorage.removeItem('hearth_server');
}

let token: string | null = localStorage.getItem('hearth_token');

export function getToken() {
  return token;
}

/** Stores the session token, or removes it when signing out. */
export function setToken(t: string | null) {
  token = t;
  if (t) localStorage.setItem('hearth_token', t);
  else localStorage.removeItem('hearth_token');
}

/**
 * The URL of an upload's thumbnail in the given size. Local blob URLs, e.g. of a preview,
 * and files in subfolders are returned as they are.
 */
export function thumb(name: string | null | undefined, size: number) {
  if (name?.startsWith('blob:')) return name;
  return name ? (name.includes('/') ? asset(name) : `${base()}/thumbs/${size}/${name}`) : null;
}

/** The full URL of an upload. Local blob URLs are returned as they are. */
export function asset(name: string | null | undefined) {
  if (name?.startsWith('blob:')) return name;
  return name ? `${base()}/uploads/${name}` : null;
}

/** The WebSocket URL of the gateway, on the configured server or this page's host. */
export function gatewayUrl() {
  if (base()) return base().replace(/^http/, 'ws') + '/gateway';
  return `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/gateway`;
}

export class ApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/**
 * Sends an API request with the token and client type. Errors come back as `ApiError` with
 * the server's message translated, or status 0 if the server can't be reached.
 */
async function send(method: string, path: string, init: RequestInit) {
  const headers = new Headers(init.headers);
  if (token) headers.set('Authorization', `Bearer ${token}`);
  headers.set('X-Hearth-Client', client);
  let res: Response;
  try {
    res = await fetch(`${base()}/api${path}`, { ...init, method, headers });
  } catch {
    throw new ApiError(0, t('api_server_unreachable'));
  }
  const data = await res.json().catch(() => null);
  if (!res.ok) throw new ApiError(res.status, data?.error ? serverError(data.error) : `${t('common_error')} ${res.status}`);
  return data;
}

/** Calls the API with an optional JSON body and returns the JSON answer. */
export function api<T = any>(method: string, path: string, body?: unknown): Promise<T> {
  return send(method, path, body === undefined ? {} : { body: JSON.stringify(body), headers: { 'Content-Type': 'application/json' } });
}

export const cropOf = new WeakMap<File, { rect: string; size: string }>();

/**
 * Uploads a file. If it was cropped in `cropImage`, the crop goes along,
 * so the server can crop animated GIFs itself.
 */
export function upload<T = any>(path: string, file: File): Promise<T> {
  const form = new FormData();
  const crop = cropOf.get(file);
  if (crop) {
    form.append('crop', crop.rect);
    form.append('size', crop.size);
  }
  form.append('file', file);
  return send('POST', path, { body: form });
}
