/**
 * Async semaphore: limits concurrent work, extras wait in arrival order.
 * A freed slot is handed straight to the next waiter, so `active` can never
 * exceed `max`.
 */
class Semaphore {
  constructor(max) {
    this.max = Math.max(1, max);
    this.active = 0;
    this.queue = new Set();
  }

  acquire({ timeoutMs = 0, signal } = {}) {
    if (signal?.aborted) return Promise.reject(signal.reason);
    if (this.active < this.max) {
      this.active += 1;
      return Promise.resolve();
    }
    return new Promise((resolve, reject) => {
      const waiter = {};
      const cleanup = () => {
        this.queue.delete(waiter);
        clearTimeout(waiter.timer);
        signal?.removeEventListener('abort', waiter.onAbort);
      };
      waiter.grant = () => {
        cleanup();
        resolve();
      };
      waiter.onAbort = () => {
        cleanup();
        reject(signal.reason);
      };
      if (timeoutMs > 0) {
        waiter.timer = setTimeout(() => {
          cleanup();
          const err = new Error(`No free query slot after ${timeoutMs}ms`);
          err.code = 'QUEUE_TIMEOUT';
          reject(err);
        }, timeoutMs);
      }
      signal?.addEventListener('abort', waiter.onAbort);
      this.queue.add(waiter);
    });
  }

  release() {
    const next = this.queue.values().next().value;
    if (next) next.grant();
    else this.active = Math.max(0, this.active - 1);
  }

  async run(fn, options) {
    await this.acquire(options);
    try {
      return await fn();
    } finally {
      this.release();
    }
  }

  stats() {
    return { max: this.max, active: this.active, waiting: this.queue.size };
  }
}

module.exports = { Semaphore };
