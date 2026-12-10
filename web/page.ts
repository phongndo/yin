//! Names this load of the page, so Yin knows which one left, which went quiet, and whose saves
//! are newest: the document Yin served, then this page of it, as a duplicated tab shows the same
//! document from the browser's cache. A standalone page has no document.
//! Not crypto.randomUUID: a remote review's page is plain HTTP, which lacks it.

const served = globalThis.document?.querySelector<HTMLMetaElement>('meta[name="yin-page"]')?.content;
const own = Math.random().toString(36).slice(2);

export const page = served ? `${served}.${own}` : own;
