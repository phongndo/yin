/** A word as it starts a label: "modified" reads "Modified". */
export const capitalize = (word: string) => (word ? word[0]!.toUpperCase() + word.slice(1) : word);

/**
 * A tool's failure as a person reads it: a sign-in it needs says what to run, and anything else
 * reads as sentences, each line one, capitalized and ended (a tool's lines often are neither).
 */
export function readableError(raw: string): string {
  const signIn = /\b(gh|glab) auth login\b/.exec(raw);
  if (signIn)
    return `Sign in to ${signIn[1] === "gh" ? "GitHub" : "GitLab"} first: run ${signIn[0]}, then look again.`;
  return raw
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => capitalize(/[.!?:]$/.test(line) ? line : `${line}.`))
    .join(" ");
}
