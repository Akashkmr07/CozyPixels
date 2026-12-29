import { useEffect, useState } from 'react';

function read(key, fallback) {
  const raw = localStorage.getItem(key);
  if (raw === null) return fallback;
  try {
    const parsed = JSON.parse(raw);
    if (parsed === null || parsed === undefined) return fallback;
    if (Array.isArray(fallback)) return Array.isArray(parsed) ? parsed : fallback;
    return typeof parsed === typeof fallback ? parsed : fallback;
  } catch {
    // Earlier versions stored some settings as bare strings.
    return typeof fallback === 'string' ? raw : fallback;
  }
}

/** useState that survives restarts. */
export function useStoredState(key, fallback) {
  const [value, setValue] = useState(() => read(key, fallback));
  useEffect(() => {
    try {
      localStorage.setItem(key, JSON.stringify(value));
    } catch (err) {
      console.error(`Could not save ${key}:`, err);
    }
  }, [key, value]);
  return [value, setValue];
}
