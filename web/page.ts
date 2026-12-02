//! Names this load of the page, so Yin knows which one left, which went quiet, and whose saves
//! are newest. Not crypto.randomUUID: a remote review's page is plain HTTP, which lacks it.

export const page = Math.random().toString(36).slice(2);
