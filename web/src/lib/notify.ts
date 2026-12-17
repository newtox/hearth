import { isApp, isTauri } from './api';

type Invoke = (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
const invoke: Invoke | null = isTauri ? (window as any).__TAURI_INTERNALS__.invoke : null;

export const notifications = {
  supported: isApp || 'Notification' in window,
  enabled: () => localStorage.getItem('hearth_notify') === 'on',
  async enable() {
    let granted = false;
    if (invoke) {
      granted = (await invoke('plugin:notification|is_permission_granted').catch(() => false)) === true;
      if (!granted) granted = (await invoke('plugin:notification|request_permission').catch(() => 'denied')) === 'granted';
    } else if ('Notification' in window) {
      granted = (Notification.permission === 'granted' ? 'granted' : await Notification.requestPermission()) === 'granted';
    }
    localStorage.setItem('hearth_notify', granted ? 'on' : 'off');
    return granted;
  },
  disable() {
    localStorage.setItem('hearth_notify', 'off');
  },
};

/**
 * Shows a desktop notification, if they're turned on. Clicking it focuses the app and runs `onclick`.
 * The same `tag` replaces an older notification instead of stacking.
 */
export function notify(title: string, body: string, tag: string, onclick: () => void) {
  if (!notifications.enabled()) return;
  if (invoke) {
    invoke('plugin:notification|notify', { options: { title, body } }).catch(() => {});
    return;
  }
  if (!('Notification' in window) || Notification.permission !== 'granted') return;
  const n = new Notification(title, { body, tag });
  n.onclick = () => {
    window.focus();
    onclick();
    n.close();
  };
}
