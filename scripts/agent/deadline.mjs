// Owners must close their resources on abort. Await their finally blocks rather
// than returning from a race while the old work still owns the session.
export async function withDeadline(ms, parent, work) {
  const controller = new AbortController();
  const cancel = () => controller.abort(parent.reason);
  parent?.throwIfAborted();
  parent?.addEventListener('abort', cancel, { once: true });
  const timer = setTimeout(() => controller.abort(new DOMException('Resource deadline reached', 'TimeoutError')), ms);
  try {
    const result = await work(controller.signal);
    controller.signal.throwIfAborted();
    return result;
  } catch (error) {
    controller.signal.throwIfAborted();
    throw error;
  } finally {
    clearTimeout(timer);
    parent?.removeEventListener('abort', cancel);
  }
}

// Playwright timeouts apply to individual actions, not an entire step or evaluate().
export async function bounded(promise, ms) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new DOMException('Step deadline reached', 'TimeoutError')), ms);
    })]);
  } finally {
    clearTimeout(timer);
  }
}
