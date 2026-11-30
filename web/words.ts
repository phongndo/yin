/** A word as it starts a label: "modified" reads "Modified". */
export const capitalize = (word: string) => (word ? word[0]!.toUpperCase() + word.slice(1) : word);
