export class SandboxHttpError extends Error {
  constructor(message, { status = 400, code = null, data = null } = {}) {
    super(message);
    this.name = 'SandboxHttpError';
    this.status = status;
    this.code = code;
    this.data = data;
  }
}

const changeListeners = new Set();

export function subscribeSandboxChanges(listener) {
  if (typeof listener !== 'function') return () => {};
  changeListeners.add(listener);
  return () => {
    changeListeners.delete(listener);
  };
}

export function notifySandboxChange(payload) {
  for (const listener of changeListeners) {
    try {
      listener(payload);
    } catch {
      // Isolate subscriber errors
    }
  }
}
