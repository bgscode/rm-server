/** Least-recently-used response cache with a time limit and a memory limit. */
class ResponseCache {
  constructor(maxBytes) {
    this.maxBytes = maxBytes;
    this.bytes = 0;
    this.map = new Map();
    this.hits = 0;
    this.misses = 0;
  }

  get(key) {
    const row = this.map.get(key);
    if (row && row.expiresAt > Date.now()) {
      this.map.delete(key);
      this.map.set(key, row);
      this.hits += 1;
      return row.value;
    }
    if (row) this.delete(key);
    this.misses += 1;
    return null;
  }

  set(key, value, ttlMs, size) {
    this.delete(key);
    if (size > this.maxBytes / 4) return;
    this.map.set(key, { value, size, expiresAt: Date.now() + ttlMs });
    this.bytes += size;
    for (const oldest of this.map.keys()) {
      if (this.bytes <= this.maxBytes) break;
      this.delete(oldest);
    }
  }

  delete(key) {
    const row = this.map.get(key);
    if (!row) return;
    this.bytes -= row.size;
    this.map.delete(key);
  }

  clear() {
    this.map.clear();
    this.bytes = 0;
  }

  stats() {
    return {
      entries: this.map.size,
      bytes: this.bytes,
      maxBytes: this.maxBytes,
      hits: this.hits,
      misses: this.misses,
    };
  }
}

module.exports = { ResponseCache };
