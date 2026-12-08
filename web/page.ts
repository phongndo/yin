//! The server stamps each document with the ID of its pending load. A standalone page names itself.

export const page =
  globalThis.document?.querySelector<HTMLMetaElement>('meta[name="yin-page"]')?.content ??
  Math.random().toString(36).slice(2);
